//! Reads the items of a GX Works2 project: bodies, labels and the block passwords.
use super::ladder::{self, Ladder};
use super::{Kind, Label, Member};
use std::collections::BTreeMap;

type Result<T> = std::result::Result<T, String>;

/// Bytes between the two names at the head of an item and its contents.
const HEAD: usize = 42;
/// Bytes after the contents. Their meaning is not known.
const AFTER_LABELS: usize = 24;
const AFTER_STRUCTURE: usize = 4;
const AFTER_LADDER: usize = 24;
const AFTER_ST: usize = 28;
/// The ladder begins after this many bytes that its size counts.
const BEFORE_LADDER: usize = 20;

struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }

    fn error(&self, what: &str) -> String {
        format!("{what}（{} バイト目）", self.at)
    }

    fn take(&mut self, size: usize) -> Result<&'a [u8]> {
        let part = self
            .at
            .checked_add(size)
            .and_then(|end| self.bytes.get(self.at..end))
            .ok_or_else(|| self.error("途中で終わっています"))?;
        self.at += size;
        Ok(part)
    }

    fn number(&mut self) -> Result<u32> {
        let part = self.take(4)?;
        Ok(u32::from_le_bytes([part[0], part[1], part[2], part[3]]))
    }

    /// The length counts the end mark.
    fn text(&mut self) -> Result<String> {
        let start = self.at;
        let length = self.number()? as usize;
        let bad = || format!("文字列を読めません（{start} バイト目）");
        let bytes = self.take(length.checked_mul(2).ok_or_else(bad)?)?;
        let units = bytes
            .chunks_exact(2)
            .map(|unit| u16::from_le_bytes([unit[0], unit[1]]))
            .collect::<Vec<_>>();
        match units.split_last() {
            Some((0, text)) if !text.contains(&0) => String::from_utf16(text).map_err(|_| bad()),
            _ => Err(bad()),
        }
    }

    fn head(&mut self) -> Result<()> {
        self.text()?;
        self.text()?;
        self.take(HEAD).map(|_| ())
    }

    /// An item of a new form does not end where a known one does.
    fn end(&self, after: usize) -> Result<()> {
        if self.bytes.len() - self.at == after {
            Ok(())
        } else {
            Err(self.error("終わりの形が違います"))
        }
    }
}

pub(super) enum Body {
    St(String),
    Ladder(Ladder),
}

pub(super) fn body(bytes: &[u8]) -> Result<Body> {
    let mut cursor = Cursor::new(bytes);
    cursor.head()?;
    let language = cursor.take(1)?[0];
    let (size, again) = (cursor.number()?, cursor.number()?);
    // The next number is 1 or 0. What it says is not known.
    if size != again || cursor.number()? > 1 {
        return Err(cursor.error("本文の見出しが違います"));
    }
    match language {
        0xc1 => {
            let text = cursor.text()?;
            cursor.end(AFTER_ST)?;
            Ok(Body::St(text))
        }
        0x01 => {
            let size = (size as usize)
                .checked_sub(BEFORE_LADDER)
                .ok_or_else(|| cursor.error("ラダーの大きさが違います"))?;
            cursor.take(BEFORE_LADDER - 8)?;
            let start = cursor.at;
            let bytes = cursor.take(size)?;
            cursor.end(AFTER_LADDER)?;
            Ok(Body::Ladder(ladder::read(bytes, start)))
        }
        other => Err(cursor.error(&format!("見たことのない本文の種類 {other:02X}"))),
    }
}

/// The labels of a program or an FB, and which of them it is.
pub(super) fn labels(bytes: &[u8]) -> Result<(Option<Kind>, Vec<Label>)> {
    let mut cursor = Cursor::new(bytes);
    cursor.head()?;
    cursor.text()?;
    let kind = match cursor.take(8)? {
        [0, 0, 0, 1, 0, 0, 0, 0] => Some(Kind::Program),
        [2, 0, 0, 1, 1, 0, 0, 0] => Some(Kind::FunctionBlock),
        _ => None,
    };
    cursor.text()?;
    cursor.text()?;
    let labels = list(&mut cursor, label)?;
    cursor.end(AFTER_LABELS)?;
    Ok((kind, labels))
}

pub(super) fn global_labels(bytes: &[u8]) -> Result<Vec<Label>> {
    let mut cursor = Cursor::new(bytes);
    cursor.head()?;
    let labels = list(&mut cursor, label)?;
    cursor.end(0)?;
    Ok(labels)
}

pub(super) fn structure(bytes: &[u8]) -> Result<Vec<Member>> {
    let mut cursor = Cursor::new(bytes);
    cursor.head()?;
    let members = list(&mut cursor, |cursor| {
        let (name, data_type) = (cursor.text()?, cursor.text()?);
        let (initial, _, _, comment) = (
            cursor.text()?,
            cursor.text()?,
            cursor.number()?,
            cursor.text()?,
        );
        kind(cursor)?;
        Ok(Member {
            name,
            data_type,
            initial,
            comment,
        })
    })?;
    cursor.end(AFTER_STRUCTURE)?;
    Ok(members)
}

fn list<'a, T>(
    cursor: &mut Cursor<'a>,
    mut read: impl FnMut(&mut Cursor<'a>) -> Result<T>,
) -> Result<Vec<T>> {
    // A broken count runs into the end of the bytes, so it is not trusted for the memory.
    let count = cursor.number()?;
    let mut found = Vec::new();
    for _ in 0..count {
        found.push(read(cursor)?);
    }
    Ok(found)
}

/// The FB that the type names. An array comes first, then the number of the type.
fn kind(cursor: &mut Cursor) -> Result<Option<String>> {
    const FB: u32 = 15;
    cursor.number()?;
    let number = cursor.number()?;
    let name = cursor.text()?;
    Ok((number == FB).then_some(name))
}

fn label(cursor: &mut Cursor) -> Result<Label> {
    let (name, data_type) = (cursor.text()?, cursor.text()?);
    let class = match cursor.number()? {
        1 => "VAR".into(),
        2 => "VAR_CONSTANT".into(),
        3 => "VAR_INPUT".into(),
        4 => "VAR_OUTPUT".into(),
        5 => "VAR_IN_OUT".into(),
        8 => "VAR_GLOBAL".into(),
        9 => "VAR_GLOBAL_CONSTANT".into(),
        10 => "VAR_RETAIN".into(),
        other => format!("不明（{other}）"),
    };
    let (device, address) = (cursor.text()?, cursor.text()?);
    let mut member_devices = Vec::new();
    match cursor.number()? {
        0 => {}
        // A structure has a device and an address for each member.
        1 => {
            member_devices = list(cursor, |cursor| {
                let device = cursor.text()?;
                cursor.text()?;
                Ok(device)
            })?;
        }
        // An array of structures. Only ones without devices have been seen.
        2 => {
            cursor.text()?;
            cursor.text()?;
            if cursor.number()? != 0 {
                return Err(cursor.error("構造体の配列の割付は読めません"));
            }
            cursor.text()?;
            cursor.text()?;
        }
        other => return Err(cursor.error(&format!("見たことのないラベルの形 {other}"))),
    }
    let (initial, remark) = (cursor.text()?, cursor.text()?);
    cursor.number()?;
    let comment = cursor.text()?;
    Ok(Label {
        name,
        data_type,
        class,
        device,
        address,
        member_devices,
        initial,
        comment,
        remark,
        fb: kind(cursor)?,
    })
}

/// Whether each block has a password. The password itself is stepped over.
pub(super) fn locks(bytes: &[u8]) -> Result<BTreeMap<String, bool>> {
    /// Set on the length of a password.
    const LOCKED: u32 = 0x8000_0000;
    let mut cursor = Cursor::new(bytes);
    if cursor.number()? != u32::MAX || cursor.number()? != 1 {
        return Err(cursor.error("ブロックパスワードの見出しが違います"));
    }
    let blocks = list(&mut cursor, |cursor| {
        let length = cursor.number()?;
        let size = length & !LOCKED;
        // An empty one still has its end mark.
        if size == 0 {
            return Err(cursor.error("ブロックパスワードの欄が違います"));
        }
        cursor.take(size as usize)?;
        cursor.take(16)?;
        // The length of this name is in bytes, and its end mark is one byte.
        let bytes = cursor.number()? as usize;
        let name = match cursor.take(bytes)?.split_last() {
            Some((0, name)) if name.len() % 2 == 0 => name,
            _ => return Err(cursor.error("ブロックの名前を読めません")),
        };
        let units = name
            .chunks_exact(2)
            .map(|unit| u16::from_le_bytes([unit[0], unit[1]]))
            .collect::<Vec<_>>();
        let name =
            String::from_utf16(&units).map_err(|_| cursor.error("ブロックの名前を読めません"))?;
        cursor.take(16)?;
        Ok((name, length != 1))
    })?;
    cursor.end(0)?;
    let mut found = BTreeMap::new();
    for (name, locked) in blocks {
        *found.entry(name).or_default() |= locked;
    }
    Ok(found)
}
