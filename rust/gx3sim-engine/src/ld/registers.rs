//! Wide strings, index-register stack, and configured QDR byte access.
use super::comparison_contact::{StringSource, MAX_STRING};
use super::text_conversion::write_words;
use super::{Arg, LabelShapes, Memory, Result, Scalar};
use gx3sim_ir::Instruction;

/// The first word of the text that SJIS2WSB writes, as the CPU simulator of GX Works3 has it.
const BYTE_ORDER_MARK: u16 = 0xfffe;

pub(super) enum Register {
    Wide(Arg, Arg, bool),
    Narrow(StringSource, Arg, bool),
    Stack(Arg, bool),
    FileName(Arg),
    Byte(Arg, Arg, bool),
    Watchdog,
}

pub(super) fn wide(mem: &Memory, base: &Arg) -> Result<Vec<u16>> {
    let mut text = Vec::new();
    for i in 0..=MAX_STRING {
        let word = mem.read(&mem.block_word_arg(base, i as u32)?)?.integer()? as u16;
        if word == 0 {
            return Ok(text);
        }
        text.push(word);
    }
    Err("string_too_long".into())
}

// JIS X 0208 and Windows-31J disagree on these six positions.
const JIS_ALIASES: [(u16, char, char); 6] = [
    (0x8160, '〜', '～'),
    (0x8161, '‖', '∥'),
    (0x817c, '−', '－'),
    (0x8191, '¢', '￠'),
    (0x8192, '£', '￡'),
    (0x81ca, '¬', '￢'),
];
fn decode_jis(bytes: &[u8]) -> Result<String> {
    let mut text = String::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        i += 1;
        match b {
            0..=127 => text.push(char::from(b)),
            0xa1..=0xdf => text.push(char::from_u32(0xff61 + u32::from(b - 0xa1)).unwrap()),
            0x81..=0x86 | 0x88..=0x9f | 0xe0..=0xea => {
                let trail = *bytes.get(i).ok_or("string_encoding")?;
                i += 1;
                let pair = [b, trail];
                let value = u16::from_be_bytes(pair);
                if let Some((_, c, _)) = JIS_ALIASES.iter().find(|entry| entry.0 == value) {
                    text.push(*c)
                } else {
                    let parsed = encoding_rs::SHIFT_JIS
                        .decode_without_bom_handling_and_without_replacement(&pair)
                        .ok_or("string_encoding")?;
                    text.push_str(&parsed);
                }
            }
            _ => return Err("string_encoding".into()),
        }
    }
    Ok(text)
}
fn encode_jis(text: &str) -> Result<Vec<u8>> {
    let mut result = Vec::new();
    for c in text.chars() {
        if let Some((pair, _, _)) = JIS_ALIASES.iter().find(|entry| entry.1 == c) {
            result.extend(pair.to_be_bytes());
            continue;
        }
        if c == '¥' || c == '‾' {
            result.push(if c == '¥' { 0x5c } else { 0x7e });
            continue;
        }
        let mut buf = [0; 4];
        let (bytes, _, invalid) = encoding_rs::SHIFT_JIS.encode(c.encode_utf8(&mut buf));
        if invalid || !decode_jis(&bytes)?.starts_with(c) {
            return Err("string_encoding".into());
        }
        result.extend_from_slice(&bytes);
    }
    Ok(result)
}
fn key(name: &str) -> Option<String> {
    let (drive, path) = name.split_once(':')?;
    if !matches!(drive, "1" | "3") || path.is_empty() {
        return None;
    }
    let path = path.to_uppercase();
    Some(format!("3:{}", path.strip_suffix(".QDR").unwrap_or(&path)))
}
fn disjoint(mem: &Memory, source: &Arg, reads: usize, target: &Arg, writes: usize) -> Result<()> {
    let cells = |base, count| {
        (0..count)
            .map(|n| mem.block_word_arg(base, n as u32))
            .collect::<Result<Vec<_>>>()
    };
    mem.validate_disjoint_words(&cells(source, reads)?, &cells(target, writes)?)
        .map_err(|_| "string_overlap".to_owned())
}
impl Register {
    pub(super) fn compile(i: &Instruction, types: &[&str], labels: &LabelShapes) -> Result<Self> {
        let pulse = match i.condition.as_str() {
            "a" => "",
            "p" => "P",
            _ => return Err("register condition".into()),
        };
        let raw = |n: usize| i.operands[n].operand.as_str();
        let block = |n, write| Arg::word_block(raw(n), "A16", write, labels);
        let op = i.operation.as_str();
        let ld = i.ld_operation.as_str();
        if op == "MOV" && ld == format!("$MOV{pulse}_WS") && types == ["Asd", "Asd"] {
            return Ok(Self::Wide(block(0, false)?, block(1, true)?, true));
        }
        if (op == "ZPUSH" || op == "ZPOP" || op == "ZPUSHP" || op == "ZPOPP")
            && ld == op
            && types == ["A16"]
        {
            if ld
                != format!(
                    "{}{pulse}",
                    if op.starts_with("ZPUSH") {
                        "ZPUSH"
                    } else {
                        "ZPOP"
                    }
                )
            {
                return Err("register stack signature".into());
            }
            return Ok(Self::Stack(block(0, true)?, op.starts_with("ZPUSH")));
        }
        if ld != format!("{op}{pulse}") {
            return Err("register signature".into());
        }
        Ok(match (op, types) {
            ("WS2SJIS", ["Asd", "Ass"]) => Self::Wide(block(0, false)?, block(1, true)?, false),
            ("SJIS2WS" | "SJIS2WSB", ["Ass", "Asd"]) => Self::Narrow(
                StringSource::compile(raw(0), labels),
                block(1, true)?,
                op == "SJIS2WSB",
            ),
            ("QDRSET", ["Asd"]) => Self::FileName(block(0, false)?),
            ("ZRRDB" | "ZRWRB", ["A32", "A16"]) => Self::Byte(
                Arg::for_ld(raw(0), "A32", false, labels)?,
                Arg::for_ld(raw(1), "A16", op == "ZRRDB", labels)?,
                op == "ZRRDB",
            ),
            ("WDT", []) => Self::Watchdog,
            _ => return Err("register signature".into()),
        })
    }
    pub(super) fn run(&self, mem: &mut Memory) -> Result<()> {
        match self {
            Self::Wide(source, target, mov) => {
                let words = wide(mem, source)?;
                let mut result = Vec::new();
                if *mov {
                    result.extend(words.iter().map(|&w| i64::from(w)));
                    result.push(0)
                } else {
                    // FFFEH at the head is the mark that SJIS2WSB writes. FEFFH there is an error (3405H).
                    let text = words.strip_prefix(&[BYTE_ORDER_MARK]).unwrap_or(&words);
                    let text = String::from_utf16(text).map_err(|_| "string_encoding")?;
                    let mut bytes = encode_jis(&text)?;
                    if bytes.len() > MAX_STRING {
                        return Err("string_too_long".into());
                    }
                    bytes.push(0);
                    if bytes.len() % 2 != 0 {
                        bytes.push(0)
                    }
                    result.extend(
                        bytes
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .map(|&w| i64::from(u16::from_le_bytes(w))),
                    );
                    disjoint(mem, source, words.len() + 1, target, result.len())?;
                }
                write_words(mem, target, &result)
            }
            Self::Narrow(source, target, bom) => {
                let bytes = source.read(mem, None)?;
                let mut result = Vec::new();
                if *bom {
                    result.push(i64::from(BYTE_ORDER_MARK))
                }
                result.extend(decode_jis(&bytes)?.encode_utf16().map(i64::from));
                result.push(0);
                if let StringSource::Words(Ok(base)) = source {
                    disjoint(mem, base, bytes.len() / 2 + 1, target, result.len())?
                }
                write_words(mem, target, &result)
            }
            Self::Stack(base, push) => {
                let base = mem.resolve_word_address(base)?;
                let depth = mem.read(&mem.block_word_arg(&base, 0)?)?.integer()? as u32;
                if *push && depth == 65535 || !*push && depth == 0 {
                    return Err(format!("index_stack_depth: {depth}"));
                }
                let offset = 1 + 24 * if *push { depth } else { depth - 1 };
                mem.validate_word_block(&base, offset + 24)?;
                let mut writes = Vec::new();
                for i in 0..24 {
                    let z = Arg::parse(&format!("Z{i}"), "A16", true)?;
                    let stack = mem.block_word_arg(&base, offset + i)?;
                    let (src, dst) = if *push { (z, stack) } else { (stack, z) };
                    writes.push((dst, mem.read(&src)?));
                }
                for (dst, v) in writes {
                    mem.write(&dst, v)?
                }
                mem.write(
                    &mem.block_word_arg(&base, 0)?,
                    Scalar::Int(i64::from(if *push { depth + 1 } else { depth - 1 })),
                )
            }
            Self::FileName(source) => {
                let words = wide(mem, source)?;
                if words.is_empty() {
                    return Ok(());
                }
                let name = String::from_utf16(&words).map_err(|_| "string_encoding")?;
                if key(&name).is_some() && key(&name) == mem.qdr.as_ref().and_then(|(s, _)| key(s))
                {
                    Ok(())
                } else {
                    Err(format!("file_register_name_unresolved: {name}"))
                }
            }
            Self::Byte(address, value, read) => {
                let capacity = mem
                    .qdr
                    .as_ref()
                    .map(|(_, size)| *size)
                    .filter(|n| *n > 0)
                    .ok_or("file_register_configuration_unresolved")?;
                let byte = mem.read(address)?.integer()?;
                if byte < 0 || byte >= 2 * i64::from(capacity) {
                    return Err(format!("file_register_byte_range: {byte}"));
                }
                let cell = Arg::parse(&format!("ZR{}", byte / 2), "A16", true)?;
                let word = mem.read(&cell)?.integer()?;
                let shift = 8 * (byte % 2);
                if *read {
                    mem.write(value, Scalar::Int((word >> shift) & 255))
                } else {
                    let v = mem.read(value)?.integer()?;
                    mem.write(
                        &cell,
                        Scalar::Int((word & !(255 << shift)) | ((v & 255) << shift)),
                    )
                }
            }
            Self::Watchdog => {
                mem.watchdog_elapsed_ms = 0;
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_text_with_a_byte_order_mark_goes_both_ways() {
        let arg = |raw: &str, target| Arg::parse(raw, "A16", target).unwrap();
        let mut memory = Memory::default();
        let mut write = |start: u32, words: &[i64]| {
            for (i, word) in (0..).zip(words) {
                memory.write(&arg(&format!("D{}", start + i), true), Scalar::Int(*word)).unwrap();
            }
        };
        write(0, &[0x4241, 0x43]); // "ABC"
        write(50, &[0xfeff, 0x41, 0]);
        let words = |memory: &Memory, start: u32, count: u32| -> Vec<_> {
            (start..start + count).map(|n| memory.read(&arg(&format!("D{n}"), false)).unwrap().integer().unwrap() & 0xffff).collect()
        };
        let source = StringSource::compile("D0", &LabelShapes::default());
        Register::Narrow(source, arg("D20", true), true).run(&mut memory).unwrap();
        // Read from the CPU simulator of GX Works3 1.130.
        assert_eq!(words(&memory, 20, 5), [0xfffe, 0x41, 0x42, 0x43, 0]);
        Register::Wide(arg("D20", false), arg("D40", true), false).run(&mut memory).unwrap();
        assert_eq!(words(&memory, 40, 2), [0x4241, 0x43]);
        // The other byte order is no mark: GX Works3 stops with 3405H.
        assert!(Register::Wide(arg("D50", false), arg("D60", true), false).run(&mut memory).is_err());
    }
}
