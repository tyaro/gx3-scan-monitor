//! Writes the instructions of a ladder: the way back of `ladder`.
//!
//! GX Works2 counts the steps of a row with a label again when it compiles. It takes
//! the ones of other rows as they are, so those have to be right: see `steps`.
use super::ladder::{
    BIT, BLOCK, DIGITS, INDEX, INDIRECT, LABEL, NETWORK, NOTE, POINTER_ROW, STATEMENT, UNIT,
};
use super::{steps, Content, Result};
use std::collections::HashMap;
use std::sync::OnceLock;

type Instructions = HashMap<(&'static str, usize), (Vec<u8>, bool)>;

/// The number of an instruction, without its steps, by its name and its operands.
/// The flag tells that the steps go into the second place.
fn instructions() -> &'static Instructions {
    static TABLE: OnceLock<Instructions> = OnceLock::new();
    TABLE.get_or_init(|| {
        let row = |line: &'static str| {
            let mut cells = line.split(',');
            let cell = cells.next()?;
            let number = cell.split(' ').filter(|byte| *byte != "ss");
            let number = hex::decode(number.collect::<String>()).ok()?;
            let (name, count) = (cells.next()?, cells.next()?.parse().ok()?);
            Some(((name, count), (number, cell.contains("ss"))))
        };
        include_str!("instructions.csv")
            .lines()
            .map(|line| row(line).expect("valid instruction table"))
            .collect()
    })
}

/// How the constants of an instruction are kept.
#[derive(Clone, Copy, PartialEq)]
enum Width {
    Word,
    Double,
    LongReal,
    /// Not seen, so a constant is refused.
    Unknown,
}

fn width(name: &str) -> Width {
    let plain = name.strip_suffix('P').unwrap_or(name);
    let compare = ["LD", "AND", "OR"]
        .iter()
        .find_map(|head| name.strip_prefix(head))
        .and_then(|rest| rest.strip_prefix('D'))
        .is_some_and(|sign| matches!(sign, "=" | "<>" | ">" | ">=" | "<" | "<="));
    match plain {
        "D+" | "D-" | "D*" | "D/" | "DMOV" | "DCML" | "DAND" | "DOR" | "DXOR" | "DXNR" => {
            Width::Double
        }
        _ if compare => Width::Double,
        "EDMOV" => Width::LongReal,
        "DB+" | "DB-" | "DB*" | "DB/" | "DBCD" | "DBIN" | "DINT" | "DFLT" | "DBL" | "DGRY"
        | "DGBIN" | "DSUM" => Width::Unknown,
        _ => Width::Word,
    }
}

fn part(contents: &[u8]) -> Result<Vec<u8>> {
    let length = u8::try_from(contents.len() + 2)
        .map_err(|_| "1 つの命令か引数に書けない長さです".to_owned())?;
    Ok([&[length], contents, &[length]].concat())
}

/// The upper bytes that are zero are left out.
fn short(value: u32) -> Vec<u8> {
    let bytes = value.to_le_bytes();
    let used = bytes.iter().rposition(|&byte| byte != 0).unwrap_or(0);
    bytes[..=used].to_vec()
}

fn tagged(kind: u8, value: u32) -> Vec<u8> {
    [vec![kind], short(value)].concat()
}

/// The text in Shift_JIS. An empty one has an end mark.
fn text(value: &str) -> Result<Vec<u8>> {
    let (bytes, _, broken) = encoding_rs::SHIFT_JIS.encode(value);
    if broken || value.contains('\0') {
        return Err(format!("Shift_JIS に無い文字があります（{value}）"));
    }
    Ok(if bytes.is_empty() {
        vec![0]
    } else {
        bytes.into_owned()
    })
}

fn constant(value: &str, width: Width) -> Result<Option<Vec<u8>>> {
    let bad = || format!("定数 {value} を、この命令に書けません");
    let whole = |word: u8, double: u8, number: i64, lowest: i64, highest: i64| {
        let (kind, number) = match width {
            Width::Word if (lowest..=highest).contains(&number) => (word, u32::from(number as u16)),
            Width::Double => (double, number as u32),
            _ => return Err(bad()),
        };
        Ok(Some(tagged(kind, number)))
    };
    if let Some(inner) = value.strip_prefix('"') {
        let inner = inner.strip_suffix('"').ok_or_else(bad)?;
        if inner.contains('"') {
            return Err(bad());
        }
        return Ok(Some([vec![0xee], text(inner)?].concat()));
    }
    let Some(first) = value.chars().next() else {
        return Err("引数が空です".into());
    };
    let digits = &value[first.len_utf8()..];
    match first {
        'K' if digits
            .trim_start_matches('-')
            .bytes()
            .all(|byte| byte.is_ascii_digit()) =>
        {
            let number = digits.parse::<i32>().map_err(|_| bad())?;
            whole(0xe8, 0xe9, number.into(), i16::MIN.into(), i16::MAX.into())
        }
        'H' if !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_hexdigit()) => {
            let number = u32::from_str_radix(digits, 16).map_err(|_| bad())?;
            whole(0xea, 0xeb, number.into(), 0, u16::MAX.into())
        }
        'E' if digits.starts_with(|first: char| first.is_ascii_digit() || first == '-') => {
            // `E1.0+10` is the same number with a power of ten.
            let place = digits.rfind(['+', '-']).filter(|&place| place > 0);
            let (kind, number) = match place {
                Some(place) => {
                    let (number, power) = digits.split_at(place);
                    let power = power.strip_prefix('+').unwrap_or(power);
                    (0xed, format!("{number}e{power}"))
                }
                None => (0xec, digits.to_owned()),
            };
            if width == Width::LongReal {
                let number = number.parse::<f64>().map_err(|_| bad())?;
                if kind != 0xec || !number.is_finite() {
                    return Err(bad());
                }
                return Ok(Some([vec![0xe3], number.to_le_bytes().to_vec()].concat()));
            }
            let number = number.parse::<f32>().map_err(|_| bad())?;
            if !number.is_finite() {
                return Err(bad());
            }
            Ok(Some([vec![kind], number.to_le_bytes().to_vec()].concat()))
        }
        _ => Ok(None),
    }
}

fn device(value: &str) -> Option<Vec<u8>> {
    // The longer names come first, so that `SM` is not taken as `S`.
    const DEVICES: [(&str, u8, bool); 29] = [
        ("SM", 0x91, false),
        ("SB", 0xa1, true),
        ("SD", 0xa9, false),
        ("SW", 0xb5, true),
        ("FX", 0x9e, true),
        ("FY", 0x9f, true),
        ("FD", 0xaa, false),
        ("DX", 0xa2, true),
        ("DY", 0xa3, true),
        ("BL", 0xdc, false),
        ("ZR", 0xb0, false),
        ("M", 0x90, false),
        ("L", 0x92, false),
        ("F", 0x93, false),
        ("V", 0x94, false),
        ("S", 0x98, false),
        ("X", 0x9c, true),
        ("Y", 0x9d, true),
        ("B", 0xa0, true),
        ("D", 0xa8, false),
        ("G", 0xab, false),
        ("R", 0xaf, false),
        ("W", 0xb4, true),
        ("T", 0xc2, false),
        ("C", 0xc5, false),
        ("Z", 0xcc, false),
        ("P", 0xd0, false),
        ("I", 0xd1, false),
        ("N", 0xd2, false),
    ];
    let (rest, kind, hexadecimal) = DEVICES
        .iter()
        .chain(&[("U", 0xd8, true), ("J", 0xd9, false)])
        .find_map(|&(name, kind, hexadecimal)| {
            let rest = value.strip_prefix(name)?;
            let number =
                |byte: u8| byte.is_ascii_digit() || hexadecimal && matches!(byte, b'A'..=b'F');
            (!rest.is_empty() && rest.bytes().all(number)).then_some((rest, kind, hexadecimal))
        })?;
    let number = u32::from_str_radix(rest, if hexadecimal { 16 } else { 10 }).ok()?;
    Some(tagged(kind, number))
}

fn digits(value: &str) -> Option<u32> {
    (!value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| value.parse().ok())?
}

/// A device and what goes before it, in the ways that the reader knows.
fn device_forms(value: &str) -> Option<Vec<Vec<u8>>> {
    if let Some(rest) = value.strip_prefix('@') {
        return Some([vec![tagged(INDIRECT, 0)], device_forms(rest)?].concat());
    }
    if let Some((unit, rest)) = value.split_once('\\') {
        let (kind, unit, radix) = match unit.split_at_checked(1)? {
            ("U", unit) => (UNIT, unit, 16),
            ("J", unit) => (NETWORK, unit, 10),
            _ => (BLOCK, unit.strip_prefix("BL")?, 10),
        };
        let (unit, index) = match unit.split_once('Z') {
            Some((unit, index)) => (unit, Some(tagged(INDEX, digits(index)?))),
            None => (unit, None),
        };
        let unit = tagged(kind, u32::from_str_radix(unit, radix).ok()?);
        let before = index.into_iter().chain([unit]).collect::<Vec<_>>();
        return Some([before, device_forms(rest)?].concat());
    }
    if let Some(rest) = value.strip_prefix('K') {
        let (count, rest) = rest.split_at(rest.find(|letter: char| !letter.is_ascii_digit())?);
        return Some([vec![tagged(DIGITS, digits(count)?)], device_forms(rest)?].concat());
    }
    if let Some((word, bit)) = value.split_once('.') {
        let bit = u32::from_str_radix(bit, 16).ok().filter(|bit| *bit < 16)?;
        return Some(vec![tagged(BIT, bit), device(word)?]);
    }
    // `Z1` and `ZR10` are devices of their own.
    if let Some((name, index)) = value.rsplit_once('Z').filter(|(name, _)| !name.is_empty()) {
        if let Some(index) = digits(index) {
            return Some(vec![tagged(INDEX, index), device(name)?]);
        }
    }
    Some(vec![device(value)?])
}

/// The parts of a device, if the reader gives the same text for them.
fn known_forms(value: &str) -> Option<Vec<Vec<u8>>> {
    let forms = device_forms(value)?;
    let (last, before) = forms.split_last()?;
    let before = before.iter().map(Vec::as_slice).collect::<Vec<_>>();
    super::ladder::operand(&before, last)
        .and_then(|read| device_forms(&read))
        .filter(|read| *read == forms)?;
    Some(forms)
}

/// The device of a declared label, which is empty when the compiler gives it a place.
pub(super) type Labels<'a> = &'a dyn Fn(&str) -> Option<&'a str>;

/// The label that an operand begins with: `stA.nNo[0]` is of `stA`.
fn label_name(value: &str) -> &str {
    value.split(['.', '[']).next().unwrap_or(value)
}

fn operand(value: &str, width: Width, labels: Labels) -> Result<Vec<u8>> {
    let parts = if labels(label_name(value)).is_some() {
        vec![[vec![LABEL], text(value)?].concat()]
    } else if let Some(constant) = constant(value, width)? {
        vec![constant]
    } else {
        known_forms(value).ok_or_else(|| {
            format!("{value} は、宣言したラベルでも、書けるデバイスの形でもありません")
        })?
    };
    let parts = parts.iter().map(|contents| part(contents));
    Ok(parts.collect::<Result<Vec<_>>>()?.concat())
}

/// The number of an instruction with its steps in the second place.
fn instruction(name: &str, operands: &[String], labels: Labels) -> Result<Vec<u8>> {
    if name == "NOP" && operands.is_empty() {
        return Ok(Vec::new());
    }
    let byte = |value: usize| u8::try_from(value).map_err(|_| format!("{name} の引数が多すぎます"));
    if let Some((number, has_steps)) = instructions().get(&(name, operands.len())) {
        let (first, rest) = number.split_first().ok_or("命令の番号がありません")?;
        let steps = if operands.is_empty() && !has_steps {
            1
        } else {
            let places = operands
                .iter()
                .map(|operand| match labels(label_name(operand)) {
                    Some(device) => device,
                    None => operand,
                });
            steps::count(name, &places.collect::<Vec<_>>())
        };
        // An instruction of one byte has one step when nothing else is said.
        return Ok(if steps == 1 && !has_steps {
            vec![*first]
        } else {
            [&[*first, byte(steps)?], rest].concat()
        });
    }
    let (family, rest) = name.split_once('.').ok_or_else(|| {
        format!(
            "命令 {name}（引数 {} 個）は番号表にありません",
            operands.len()
        )
    })?;
    let (letter, when) = match family.strip_suffix('P') {
        Some(letter) => (letter, 0x02),
        None => (family, 0x0a),
    };
    let family = match letter {
        "S" => 0x70,
        "Z" => 0x71,
        "G" => 0x72,
        "J" => 0x73,
        _ => return Err(format!("命令 {name} は番号表にありません")),
    };
    let plain = |byte: u8| byte.is_ascii_uppercase() || byte.is_ascii_digit();
    if rest.is_empty() || !rest.bytes().all(plain) {
        return Err(format!("命令 {name} の名前を書けません"));
    }
    if operands
        .iter()
        .any(|operand| operand.contains(['\\', '@']) || operand.starts_with("ZR"))
    {
        return Err(format!("{name} に @・ZR・U\\G・J\\ の形の引数は書けません"));
    }
    // The unit or the network in the first place is not in the count.
    let target = family >= 0x72
        && operands
            .first()
            .is_some_and(|first| !first.contains('\\') && first.starts_with(['U', 'J']));
    let count = operands.len() - usize::from(target);
    let steps = count + rest.len().div_ceil(2) + if family == 0x70 { 2 } else { 3 };
    Ok([&[family, byte(steps)?, byte(count)?, when], rest.as_bytes()].concat())
}

fn comment(kind: u8, line: &str) -> Result<Vec<u8>> {
    let line = text(line)?;
    // The rows around an FB have one step. The others have room for their text.
    let of_fb = line.starts_with(b";FB") || line.starts_with(b";INSTANCE_NAME ");
    let steps = if kind == STATEMENT && of_fb {
        1
    } else {
        2 + line.len().div_ceil(2)
    };
    let steps = u8::try_from(steps).map_err(|_| "文が長すぎます".to_owned())?;
    part(&[&[kind, steps], &line[..]].concat())
}

/// Who counts the steps of the rows without a label.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Counting {
    /// The rules of `steps` are the ones of the CPU.
    Known,
    Unknown,
}

fn row(content: &Content, labels: Labels, counting: Counting) -> Result<Vec<u8>> {
    match content {
        Content::Statement { text } => comment(STATEMENT, text),
        Content::Note { text } => comment(NOTE, text),
        Content::Unknown { .. } => Err("読めなかった命令は書けません".into()),
        Content::Instruction { name, operands } => {
            let pointer =
                name.len() > 1 && name.starts_with(['P', 'I']) && digits(&name[1..]).is_some()
                    || labels(name).is_some();
            if pointer && operands.is_empty() {
                let pointer = operand(name, Width::Word, labels)?;
                return Ok([part(&[POINTER_ROW])?, pointer].concat());
            }
            let counted = operands
                .iter()
                .any(|operand| labels(label_name(operand)).is_some());
            if counting == Counting::Unknown && !counted && !operands.is_empty() {
                return Err(
                    "ラベルの無い行のステップ数が、この CPU では分かりません。デバイスをラベルに割り付けて書いてください"
                        .into(),
                );
            }
            let mut bytes = part(&instruction(name, operands, labels)?)?;
            for value in operands {
                bytes.extend(operand(value, width(name), labels)?);
            }
            Ok(bytes)
        }
    }
}

/// `labels` tells the names that are declared. The last row has to be `END` in a
/// program, and an FB has none.
pub(super) fn write(rows: &[Content], labels: Labels, counting: Counting) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    for (index, content) in rows.iter().enumerate() {
        let written = row(content, labels, counting);
        bytes.extend(written.map_err(|error| format!("{} 行目: {error}", index + 1))?);
    }
    Ok(bytes)
}
