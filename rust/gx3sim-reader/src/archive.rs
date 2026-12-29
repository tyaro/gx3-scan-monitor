//! Read GX Works3 normal-save ZIP projects from an in-memory snapshot.

use flate2::bufread::DeflateDecoder;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::ffi::{c_char, c_int, c_void, CStr};
use std::fs::{self, File, Metadata};
use std::io::Read;
use std::path::Path;
use std::sync::OnceLock;

#[derive(Debug)]
pub struct Member {
    pub index: usize,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub crc32: u32,
}

struct Entry {
    name_bytes: Vec<u8>,
    flags: u16,
    method: u16,
    compressed_size: usize,
    local_offset: usize,
}

pub struct Archive {
    bytes: Vec<u8>,
    members: Vec<Member>,
    entries: Vec<Entry>,
    by_name: HashMap<String, Vec<usize>>,
    central_offset: usize,
    sha256: String,
    block_bodies: OnceLock<HashMap<String, u64>>,
    pub archive_type: String,
    pub unit: String,
    pub unit_id: String,
}

const UNCONVERTED: &[u8] = b"gx3sim:awaiting_gx_works3_conversion";

impl Archive {
    pub fn open(path: &Path) -> Result<Self, String> {
        Self::from_bytes(read_snapshot(path)?)
    }

    pub(crate) fn from_bytes(bytes: Vec<u8>) -> Result<Self, String> {
        if bytes.starts_with(b"7z\xbc\xaf\x27\x1c") {
            return Err("通常保存形式のプロジェクトを選んでください。".into());
        }
        if !bytes.starts_with(b"PK\x03\x04") && !bytes.starts_with(b"PK\x05\x06") {
            return Err("通常保存形式のZIPを識別できません。".into());
        }
        let (central_offset, central_size, count) = directory(&bytes)?;
        let central = segment(&bytes, central_offset, central_size)?;
        if count > central.len() / 46 {
            return Err(invalid_zip());
        }
        let mut members = Vec::with_capacity(count);
        let mut entries = Vec::with_capacity(count);
        let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
        let mut offset = 0;
        for index in 0..count {
            let header = segment(central, offset, 46)?;
            if !header.starts_with(b"PK\x01\x02") {
                return Err(invalid_zip());
            }
            let flags = word(header, 8)?;
            let name_len = usize::from(word(header, 28)?);
            let extra_len = usize::from(word(header, 30)?);
            let comment_len = usize::from(word(header, 32)?);
            let name_bytes = segment(central, offset + 46, name_len)?.to_vec();
            if name_bytes.contains(&0) {
                return Err(invalid_zip());
            }
            let name = if flags & (1 << 11) != 0 {
                std::str::from_utf8(&name_bytes)
                    .map_err(|_| invalid_zip())?
                    .to_owned()
            } else {
                name_bytes
                    .iter()
                    .map(|&byte| {
                        if byte < 128 {
                            char::from(byte)
                        } else {
                            CP437[usize::from(byte - 128)]
                        }
                    })
                    .collect()
            };
            let extra = segment(central, offset + 46 + name_len, extra_len)?;
            let (size, compressed_size, local_offset) = entry_sizes(header, extra)?;
            let attrs = dword(header, 38)?;
            let key = name.replace('\\', "/");
            let is_dir = key.ends_with('/') || attrs & 0x10 != 0 || attrs >> 28 == 4;
            by_name.entry(key).or_default().push(index);
            members.push(Member {
                index,
                name,
                is_dir,
                size,
                crc32: dword(header, 16)?,
            });
            entries.push(Entry {
                name_bytes,
                flags,
                method: word(header, 10)?,
                compressed_size,
                local_offset,
            });
            offset += 46 + name_len + extra_len + comment_len;
            if offset > central.len() {
                return Err(invalid_zip());
            }
        }
        let sha256 = hex::encode(Sha256::digest(&bytes));
        let mut archive = Self {
            bytes,
            members,
            entries,
            by_name,
            central_offset,
            sha256,
            block_bodies: OnceLock::new(),
            archive_type: String::new(),
            unit: String::new(),
            unit_id: String::new(),
        };
        (archive.archive_type, archive.unit, archive.unit_id) =
            parse_config(&archive.read("Config.xml")?)?;
        Ok(archive)
    }

    /// The body of each block, for the projects whose StepInfo does not tell it.
    pub(crate) fn block_bodies(&self) -> &HashMap<String, u64> {
        self.block_bodies.get_or_init(|| crate::step_info::block_bodies(self))
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.members.iter().map(|member| member.name.as_str())
    }

    pub fn members(&self) -> &[Member] {
        &self.members
    }

    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    fn comment(&self) -> &[u8] {
        directory(&self.bytes).map_or(&[], |(central, size, _)| {
            self.bytes.get(central + size + 22..).unwrap_or_default()
        })
    }

    /// Mark a project whose parameters were written here. GX Works3 builds a new ZIP
    /// when it saves, so the mark is gone once the project was converted and saved.
    pub(crate) fn mark_unconverted(&self) -> Result<Vec<u8>, String> {
        if !self.comment().is_empty() && self.comment() != UNCONVERTED {
            return Err("ZIPコメントのあるGX3への書込みは未対応です".into());
        }
        let mut bytes = self.bytes[..self.bytes.len() - self.comment().len()].to_vec();
        let length = bytes.len() - 2;
        bytes[length..].copy_from_slice(&(UNCONVERTED.len() as u16).to_le_bytes());
        bytes.extend_from_slice(UNCONVERTED);
        Ok(bytes)
    }

    pub(crate) fn is_marked(&self) -> bool {
        self.comment() == UNCONVERTED
    }

    /// Refuse converted programs that belong to other CPU parameters. GX Works3 drops the
    /// mark on any save, but renews CPU.PRM record 3409h then and copies it into the
    /// programs only when it converts them.
    pub fn require_converted(&self) -> Result<(), String> {
        let stale = || {
            Err("CPU設定を変えた後、まだ変換していないGX3です。GX Works3で開いて全変換し、保存してから使ってください".into())
        };
        if self.is_marked() {
            return stale();
        }
        if !self.by_name.contains_key("CPU.PRM") {
            return Ok(());
        }
        let Some(id) = crate::project::parameters::memory_setting_id(&self.read("CPU.PRM")?)? else {
            return Ok(());
        };
        let mut programs = 0;
        for name in self.names().filter(|name| name.to_ascii_lowercase().ends_with(".qpg")) {
            programs += 1;
            if !self.read(name)?.windows(id.len()).any(|bytes| bytes == id) {
                return stale();
            }
        }
        if programs == 0 {
            return Err("変換済みのプログラムが無いGX3です。GX Works3で全変換し、保存してから使ってください".into());
        }
        Ok(())
    }

    pub fn read(&self, name: &str) -> Result<Vec<u8>, String> {
        let index = match self
            .by_name
            .get(&name.replace('\\', "/"))
            .map(Vec::as_slice)
        {
            Some(&[index]) => index,
            Some(_) => return Err(format!("同じ内部パスのメンバーが複数あります: {name}")),
            None => return Err(format!("メンバーが見つかりません: {name}")),
        };
        let member = &self.members[index];
        if member.is_dir {
            return Err(format!("指定のメンバーはディレクトリです: {name}"));
        }
        self.read_entry(&self.entries[index], member)
            .map_err(|err| format!("メンバーを読み取れません: {name} ({err})"))
    }

    /// Replace a deflated member in the small, ordinary ZIP used as a generation template.
    /// Copy all other member bytes and preserve original ZIP metadata.
    pub(crate) fn replace_template_member(
        &self,
        name: &str,
        data: &[u8],
    ) -> Result<Vec<u8>, String> {
        use std::io::Write;
        let [index] = self.by_name.get(name).map(Vec::as_slice).unwrap_or(&[]) else {
            return Err(format!("差し替えるメンバーが一意に定まりません: {name}"));
        };
        let entry = &self.entries[*index];
        self.read_entry(entry, &self.members[*index])?;
        let (central, central_size, _) = directory(&self.bytes)?;
        let end = central + central_size;
        if !self
            .bytes
            .get(end..)
            .is_some_and(|value| value.starts_with(b"PK\x05\x06"))
            || dword(&self.bytes, end + 16)? as usize != central
            || entry.flags & 9 != 0
            || entry.method != 8
        {
            return Err("差し替えに未対応のZIP形式です".into());
        }
        let local = entry.local_offset;
        let data_start = local
            + 30
            + usize::from(word(&self.bytes, local + 26)?)
            + usize::from(word(&self.bytes, local + 28)?);
        let data_end = data_start + entry.compressed_size;
        if data_end > central {
            return Err(invalid_zip());
        }
        let mut encoder =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
        encoder.write_all(data).map_err(|e| e.to_string())?;
        let compressed = encoder.finish().map_err(|e| e.to_string())?;
        let mut out = self.bytes[..data_start].to_vec();
        out.extend_from_slice(&compressed);
        out.extend_from_slice(&self.bytes[data_end..]);
        let shift = |offset: usize| offset - entry.compressed_size + compressed.len();
        if u32::try_from(shift(end)).is_err() || u32::try_from(data.len()).is_err() {
            return Err("差し替え後のZIPは通常形式のサイズ上限を超えました".into());
        }
        let fields = [
            crc32fast::hash(data),
            compressed.len() as u32,
            data.len() as u32,
        ];
        let put = |out: &mut [u8], offset, number: u32| {
            let field: &mut [u8] = &mut out[offset..offset + 4];
            field.copy_from_slice(&number.to_le_bytes());
        };
        for (slot, value) in fields.iter().enumerate() {
            put(&mut out, local + 14 + slot * 4, *value);
        }
        let mut cursor = central;
        for (position, member) in self.entries.iter().enumerate() {
            if dword(&self.bytes, cursor + 42)? as usize != member.local_offset {
                return Err("差し替えに未対応のZIP64メンバーです".into());
            }
            if position == *index {
                for (slot, value) in fields.iter().enumerate() {
                    put(&mut out, shift(cursor) + 16 + slot * 4, *value);
                }
            } else if member.local_offset >= data_end {
                put(
                    &mut out,
                    shift(cursor) + 42,
                    shift(member.local_offset) as u32,
                );
            }
            cursor += 46
                + usize::from(word(&self.bytes, cursor + 28)?)
                + usize::from(word(&self.bytes, cursor + 30)?)
                + usize::from(word(&self.bytes, cursor + 32)?);
        }
        put(&mut out, shift(end) + 16, shift(central) as u32);
        Ok(out)
    }

    pub(crate) fn replace_sheet_members(
        &self, data: &BTreeMap<String, Vec<u8>>,
    ) -> Result<Vec<u8>, String> {
        let mut current = None;
        for (name, body) in data {
            let archive = current.as_ref().unwrap_or(self);
            current = Some(Self::from_bytes(archive.replace_template_member(name, body)?)?);
        }
        current.map(|archive| archive.bytes).ok_or_else(|| "差し替える本文がありません".into())
    }

    fn read_entry(&self, entry: &Entry, member: &Member) -> Result<Vec<u8>, String> {
        let body = &self.bytes[..self.central_offset];
        let local = segment(body, entry.local_offset, 30)?;
        if !local.starts_with(b"PK\x03\x04")
            || word(local, 6)? != entry.flags
            || word(local, 8)? != entry.method
        {
            return Err(invalid_zip());
        }
        if entry.flags & 1 != 0 {
            return Err("暗号化されたZIPメンバーです。".into());
        }
        let name_offset = entry.local_offset + 30;
        let name_len = usize::from(word(local, 26)?);
        let extra_len = usize::from(word(local, 28)?);
        if segment(body, name_offset, name_len)? != entry.name_bytes {
            return Err(invalid_zip());
        }
        let raw = segment(
            body,
            name_offset + name_len + extra_len,
            entry.compressed_size,
        )?;
        let data = match entry.method {
            0 => raw.to_vec(),
            8 => {
                let mut data = Vec::new();
                let mut decoder = DeflateDecoder::new(raw).take(member.size.saturating_add(1));
                decoder
                    .read_to_end(&mut data)
                    .map_err(|err| err.to_string())?;
                if decoder.into_inner().total_in() != raw.len() as u64 {
                    return Err(invalid_zip());
                }
                data
            }
            method => return Err(format!("非対応のZIP圧縮方式: {method}")),
        };
        if data.len() as u64 != member.size || crc32fast::hash(&data) != member.crc32 {
            return Err("ZIPメンバーのサイズまたはCRCが一致しません。".into());
        }
        Ok(data)
    }
}

/// The bytes of a project file, or an error when it changes while it is read.
pub(crate) fn read_snapshot(path: &Path) -> Result<Vec<u8>, String> {
    let error = |err: std::io::Error| format!("プロジェクトを開けません: {err}");
    let mut file = File::open(path).map_err(error)?;
    let before = file.metadata().map_err(error)?;
    if !before.is_file() {
        return Err("通常のファイルを選んでください。".into());
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(error)?;
    let after = file.metadata().map_err(error)?;
    let current = fs::metadata(path).map_err(error)?;
    if bytes.len() as u64 != after.len()
        || !same_snapshot(&before, &after)
        || !same_snapshot(&after, &current)
    {
        return Err("コピー中に原本が変更されました。再度開いてください。".into());
    }
    Ok(bytes)
}

fn same_snapshot(first: &Metadata, second: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (first.dev(), first.ino(), first.ctime(), first.ctime_nsec())
            != (
                second.dev(),
                second.ino(),
                second.ctime(),
                second.ctime_nsec(),
            )
        {
            return false;
        }
    }
    first.len() == second.len() && first.modified().ok() == second.modified().ok()
}

fn directory(bytes: &[u8]) -> Result<(usize, usize, usize), String> {
    let end = (bytes.len().saturating_sub(22 + usize::from(u16::MAX))
        ..=bytes.len().checked_sub(22).ok_or_else(invalid_zip)?)
        .rev()
        .find(|&index| {
            bytes[index..].starts_with(b"PK\x05\x06")
                && word(bytes, index + 20)
                    .is_ok_and(|length| index + 22 + usize::from(length) == bytes.len())
        })
        .ok_or_else(invalid_zip)?;
    let eocd = &bytes[end..];
    if word(eocd, 4)? != 0 || word(eocd, 6)? != 0 || word(eocd, 8)? != word(eocd, 10)? {
        return Err(invalid_zip());
    }
    let size = dword(eocd, 12)?;
    let offset = dword(eocd, 16)?;
    let count = word(eocd, 10)?;
    let (offset, size, count, limit) =
        if end >= 20 && bytes[end - 20..end].starts_with(b"PK\x06\x07") {
            let locator = &bytes[end - 20..end];
            if dword(locator, 4)? != 0 || dword(locator, 16)? != 1 {
                return Err(invalid_zip());
            }
            let zip64_at = to_usize(qword(locator, 8)?)?;
            let zip64 = segment(&bytes[..end - 20], zip64_at, 56)?;
            if !zip64.starts_with(b"PK\x06\x06")
                || qword(zip64, 4)? < 44
                || zip64_at.checked_add(12).and_then(|start| {
                    start.checked_add(usize::try_from(qword(zip64, 4).ok()?).ok()?)
                }) != Some(end - 20)
                || dword(zip64, 16)? != 0
                || dword(zip64, 20)? != 0
                || qword(zip64, 24)? != qword(zip64, 32)?
            {
                return Err(invalid_zip());
            }
            (
                qword(zip64, 48)?,
                qword(zip64, 40)?,
                qword(zip64, 32)?,
                zip64_at,
            )
        } else {
            (u64::from(offset), u64::from(size), u64::from(count), end)
        };
    let offset = to_usize(offset)?;
    let size = to_usize(size)?;
    segment(&bytes[..limit], offset, size)?;
    Ok((offset, size, to_usize(count)?))
}

fn entry_sizes(header: &[u8], mut extra: &[u8]) -> Result<(u64, usize, usize), String> {
    let mut size = u64::from(dword(header, 24)?);
    let mut compressed = u64::from(dword(header, 20)?);
    let mut local_offset = u64::from(dword(header, 42)?);
    let disk = word(header, 34)?;
    let zip64_boundary = u64::from(u32::MAX);
    if size == zip64_boundary
        || compressed == zip64_boundary
        || local_offset == zip64_boundary
        || disk == u16::MAX
    {
        let mut zip64 = loop {
            let field = word(extra, 0)?;
            let length = usize::from(word(extra, 2)?);
            if field == 1 {
                break segment(extra, 4, length)?;
            }
            extra = extra.get(4 + length..).ok_or_else(invalid_zip)?;
        };
        for value in [&mut size, &mut compressed, &mut local_offset] {
            if *value == zip64_boundary {
                *value = qword(zip64, 0)?;
                zip64 = &zip64[8..];
            }
        }
        if disk == u16::MAX && dword(zip64, 0)? != 0 {
            return Err(invalid_zip());
        }
    }
    if disk != 0 && disk != u16::MAX {
        return Err(invalid_zip());
    }
    Ok((size, to_usize(compressed)?, to_usize(local_offset)?))
}

fn invalid_zip() -> String {
    "ZIPの構造を解析できません。".into()
}

fn segment(bytes: &[u8], start: usize, length: usize) -> Result<&[u8], String> {
    bytes
        .get(start..)
        .and_then(|tail| tail.get(..length))
        .ok_or_else(invalid_zip)
}

fn word(bytes: &[u8], start: usize) -> Result<u16, String> {
    Ok(u16::from_le_bytes(
        segment(bytes, start, 2)?.try_into().unwrap(),
    ))
}

fn dword(bytes: &[u8], start: usize) -> Result<u32, String> {
    Ok(u32::from_le_bytes(
        segment(bytes, start, 4)?.try_into().unwrap(),
    ))
}

fn qword(bytes: &[u8], start: usize) -> Result<u64, String> {
    Ok(u64::from_le_bytes(
        segment(bytes, start, 8)?.try_into().unwrap(),
    ))
}

fn to_usize(value: u64) -> Result<usize, String> {
    usize::try_from(value).map_err(|_| invalid_zip())
}

#[link(name = "xml2")]
extern "C" {
    fn xmlFreeTextReader(reader: *mut c_void);
    fn xmlTextReaderRead(reader: *mut c_void) -> c_int;
    fn xmlTextReaderNodeType(reader: *mut c_void) -> c_int;
    fn xmlTextReaderDepth(reader: *mut c_void) -> c_int;
    fn xmlTextReaderConstName(reader: *mut c_void) -> *const c_char;
    fn xmlTextReaderConstNamespaceUri(reader: *mut c_void) -> *const c_char;
    fn xmlTextReaderMoveToAttribute(reader: *mut c_void, name: *const c_char) -> c_int;
    fn xmlTextReaderMoveToElement(reader: *mut c_void) -> c_int;
    fn xmlTextReaderConstValue(reader: *mut c_void) -> *const c_char;
}

struct XmlReader(*mut c_void);

impl Drop for XmlReader {
    fn drop(&mut self) {
        // xmlReaderForMemory created this reader and it is owned here.
        unsafe { xmlFreeTextReader(self.0) };
    }
}

impl XmlReader {
    fn attribute(&self, name: &CStr) -> Option<String> {
        // Borrow the libxml2 value only until returning to the element.
        unsafe {
            if xmlTextReaderMoveToAttribute(self.0, name.as_ptr()) != 1 {
                return None;
            }
            let ptr = xmlTextReaderConstValue(self.0);
            let value =
                (!ptr.is_null()).then(|| CStr::from_ptr(ptr).to_string_lossy().into_owned());
            xmlTextReaderMoveToElement(self.0);
            value
        }
    }
}

fn parse_config(bytes: &[u8]) -> Result<(String, String, String), String> {
    const ELEMENT: c_int = 1;
    const DOCUMENT_TYPE: c_int = 10;
    const XML_PARSE_NOERROR: c_int = 1 << 5;
    const XML_PARSE_NOWARNING: c_int = 1 << 6;
    const XML_PARSE_NONET: c_int = 1 << 11;
    let malformed = || "Config.xml を解析できません。".to_owned();
    let invalid_project = || "Config.xml の Project/Config を一意に特定できません。".to_owned();
    let len = c_int::try_from(bytes.len()).map_err(|_| malformed())?;
    // The input slice remains alive until after the reader is freed. DTD loading and
    // entity substitution are disabled in addition to disallowing network access.
    let ptr = unsafe {
        crate::xml::reader_for_memory(
            bytes.as_ptr().cast(),
            len,
            std::ptr::null(),
            XML_PARSE_NOERROR | XML_PARSE_NOWARNING | XML_PARSE_NONET,
        )
    };
    if ptr.is_null() {
        return Err(malformed());
    }
    let reader = XmlReader(ptr);
    let mut config = None;
    loop {
        // Node names and namespace URIs are borrowed from the current node only.
        unsafe {
            match xmlTextReaderRead(ptr) {
                0 => break,
                1 => {}
                _ => return Err(malformed()),
            }
            let kind = xmlTextReaderNodeType(ptr);
            if kind == DOCUMENT_TYPE {
                return Err(malformed());
            }
            if kind != ELEMENT {
                continue;
            }
            let name_ptr = xmlTextReaderConstName(ptr);
            if name_ptr.is_null() {
                return Err(malformed());
            }
            let name = CStr::from_ptr(name_ptr).to_bytes();
            let uri = xmlTextReaderConstNamespaceUri(ptr);
            let has_namespace = !uri.is_null() && !CStr::from_ptr(uri).to_bytes().is_empty();
            match xmlTextReaderDepth(ptr) {
                0 if name != b"Project" || has_namespace => return Err(invalid_project()),
                1 if name == b"Config" && !has_namespace => {
                    if config.is_some() {
                        return Err(invalid_project());
                    }
                    config = Some((
                        reader.attribute(c"ArchiveType"),
                        reader.attribute(c"Unit").unwrap_or_default(),
                        reader.attribute(c"UnitId").unwrap_or_default(),
                    ));
                }
                _ => {}
            }
        }
    }
    let (archive_type, unit, unit_id) = config.ok_or_else(invalid_project)?;
    let archive_type = archive_type.ok_or("Config.xml に ArchiveType がありません。")?;
    if archive_type != "0" {
        return Err("通常保存形式のプロジェクトを選んでください。".into());
    }
    Ok((archive_type, unit, unit_id))
}

const CP437: [char; 128] = [
    'Ç', 'ü', 'é', 'â', 'ä', 'à', 'å', 'ç', 'ê', 'ë', 'è', 'ï', 'î', 'ì', 'Ä', 'Å', 'É', 'æ', 'Æ',
    'ô', 'ö', 'ò', 'û', 'ù', 'ÿ', 'Ö', 'Ü', '¢', '£', '¥', '₧', 'ƒ', 'á', 'í', 'ó', 'ú', 'ñ', 'Ñ',
    'ª', 'º', '¿', '⌐', '¬', '½', '¼', '¡', '«', '»', '░', '▒', '▓', '│', '┤', '╡', '╢', '╖', '╕',
    '╣', '║', '╗', '╝', '╜', '╛', '┐', '└', '┴', '┬', '├', '─', '┼', '╞', '╟', '╚', '╔', '╩', '╦',
    '╠', '═', '╬', '╧', '╨', '╤', '╥', '╙', '╘', '╒', '╓', '╫', '╪', '┘', '┌', '█', '▄', '▌', '▐',
    '▀', 'α', 'ß', 'Γ', 'π', 'Σ', 'σ', 'µ', 'τ', 'Φ', 'Θ', 'Ω', 'δ', '∞', 'φ', 'ε', '∩', '≡', '±',
    '≥', '≤', '⌠', '⌡', '÷', '≈', '°', '∙', '·', '√', 'ⁿ', '²', '■', '\u{a0}',
];
