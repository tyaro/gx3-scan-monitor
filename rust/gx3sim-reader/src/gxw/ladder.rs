//! Reads the instructions of a ladder.
//!
//! The body is a row of parts, each with its length before and after it. A part
//! below 80H is an instruction, and the ones after it are its operands. The numbers
//! of the instructions are not published: `instructions.csv` has the ones that GX
//! Works2 saved for a CSV with known names. Anything else is given as its bytes.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Row {
    /// None where the body has labels: the steps are known after the conversion.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<u32>,
    #[serde(flatten)]
    pub content: Content,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Content {
    /// An operand that is not known is `?` and its bytes.
    Instruction {
        name: String,
        operands: Vec<String>,
    },
    Statement {
        text: String,
    },
    Note {
        text: String,
    },
    Unknown {
        /// The place in the item of the project.
        at: usize,
        bytes: String,
        operands: Vec<String>,
    },
}

#[derive(Default)]
pub(super) struct Ladder {
    pub rows: Vec<Row>,
    pub problems: Vec<String>,
}

const NOP: &[u8] = &[];
pub(super) const POINTER_ROW: u8 = 0x3c;
pub(super) const STATEMENT: u8 = 0x80;
pub(super) const NOTE: u8 = 0x82;
pub(super) const LABEL: u8 = 0xdf;
pub(super) const INDEX: u8 = 0xf0;
pub(super) const DIGITS: u8 = 0xf1;
pub(super) const BIT: u8 = 0xf2;
pub(super) const INDIRECT: u8 = 0xf3;
pub(super) const UNIT: u8 = 0xf8;
pub(super) const NETWORK: u8 = 0xf9;
/// The block of an SFC program: `BL1\S0`.
pub(super) const BLOCK: u8 = 0xfc;

/// The name and the number of operands, by the number without the steps.
fn instructions() -> &'static HashMap<Vec<u8>, (&'static str, usize)> {
    static TABLE: OnceLock<HashMap<Vec<u8>, (&str, usize)>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let row = |line: &'static str| {
            let mut cells = line.split(',');
            let number = cells.next()?.split(' ').filter(|byte| *byte != "ss");
            let number = hex::decode(number.collect::<String>()).ok()?;
            Some((number, (cells.next()?, cells.next()?.parse().ok()?)))
        };
        include_str!("instructions.csv")
            .lines()
            .map(|line| row(line).expect("valid instruction table"))
            .collect()
    })
}

/// The name of an instruction and how many operands it has.
fn instruction(part: &[u8]) -> Option<(String, usize)> {
    if part == NOP {
        return Some(("NOP".into(), 0));
    }
    // The second byte is the number of steps. An instruction of one byte has one.
    let number = match part {
        [first] => vec![*first],
        [first, _, rest @ ..] => [&[*first], rest].concat(),
        _ => return None,
    };
    if let &[family @ 0x70..=0x73, count, when, ref name @ ..] = &number[..] {
        // These have their names written out: `S.ADD`, `GP.READ`.
        let family = ["S", "Z", "G", "J"][usize::from(family - 0x70)];
        let pulse = match when {
            0x02 => "P",
            0x0a => "",
            _ => return None,
        };
        let plain = |byte: &u8| byte.is_ascii_uppercase() || byte.is_ascii_digit();
        if name.is_empty() || !name.iter().all(plain) {
            return None;
        }
        let name = std::str::from_utf8(name).ok()?;
        return Some((format!("{family}{pulse}.{name}"), count.into()));
    }
    let &(name, count) = instructions().get(&number)?;
    Some((name.into(), count))
}

/// The upper bytes that are zero are left out, also of a positive number whose
/// highest bit is then set: `K200` is `C8`, and `K-6` keeps both bytes.
fn number(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() || bytes.len() > 4 {
        return None;
    }
    let mut whole = [0; 4];
    whole[..bytes.len()].copy_from_slice(bytes);
    Some(u32::from_le_bytes(whole))
}

fn text(bytes: &[u8]) -> Option<String> {
    if bytes == [0] {
        return Some(String::new());
    }
    let (text, broken) = encoding_rs::SHIFT_JIS.decode_without_bom_handling(bytes);
    (!broken && !text.contains('\0')).then(|| text.into_owned())
}

/// `1.0E10` the way GX Works2 writes it.
fn exponent(value: f32) -> Option<String> {
    let text = format!("{value:e}");
    let (number, power) = text.split_once('e')?;
    let point = if number.contains('.') { "" } else { ".0" };
    let power = power.parse::<i32>().ok()?;
    Some(format!("E{number}{point}{power:+}"))
}

/// An operand without what goes before it, and whether it is a device.
fn plain(part: &[u8]) -> Option<(String, bool)> {
    let (&kind, bytes) = part.split_first()?;
    let constant = match kind {
        0xe8 => {
            let value = u16::try_from(number(bytes)?).ok()?;
            Some(format!("K{}", value as i16))
        }
        0xe9 => Some(format!("K{}", number(bytes)? as i32)),
        0xea => Some(format!("H{:X}", u16::try_from(number(bytes)?).ok()?)),
        0xeb => Some(format!("H{:X}", number(bytes)?)),
        0xec => {
            let value = f32::from_le_bytes(bytes.try_into().ok()?);
            Some(value.is_finite().then(|| format!("E{value}"))?)
        }
        // The same number, but written as `E1.0+10`.
        0xed => {
            let value = f32::from_le_bytes(bytes.try_into().ok()?);
            Some(value.is_finite().then(|| exponent(value))??)
        }
        0xe3 => {
            let value = f64::from_le_bytes(bytes.try_into().ok()?);
            Some(value.is_finite().then(|| format!("E{value}"))?)
        }
        0xee => Some(format!("\"{}\"", text(bytes)?)),
        LABEL => Some(text(bytes).filter(|name| !name.is_empty())?),
        _ => None,
    };
    if let Some(constant) = constant {
        return Some((constant, false));
    }
    let (name, hexadecimal) = match kind {
        0x90 => ("M", false),
        0x91 => ("SM", false),
        0x92 => ("L", false),
        0x93 => ("F", false),
        0x94 => ("V", false),
        0x98 => ("S", false),
        0x9c => ("X", true),
        0x9d => ("Y", true),
        0x9e => ("FX", true),
        0x9f => ("FY", true),
        0xa0 => ("B", true),
        0xa1 => ("SB", true),
        0xa2 => ("DX", true),
        0xa3 => ("DY", true),
        0xa8 => ("D", false),
        0xa9 => ("SD", false),
        0xaa => ("FD", false),
        0xab => ("G", false),
        0xaf => ("R", false),
        0xb0 => ("ZR", false),
        0xb4 => ("W", true),
        0xb5 => ("SW", true),
        0xc2 => ("T", false),
        0xc5 => ("C", false),
        0xcc => ("Z", false),
        0xd0 => ("P", false),
        0xd1 => ("I", false),
        0xd2 => ("N", false),
        0xdc => ("BL", false),
        0xd8 => ("U", true),
        0xd9 => ("J", false),
        _ => return None,
    };
    let number = number(bytes)?;
    let device = if hexadecimal {
        format!("{name}{number:X}")
    } else {
        format!("{name}{number}")
    };
    Some((device, true))
}

/// An operand with the parts before it. Only the ways of putting them together that
/// GX Works2 has saved for a known text are read. An index is of what comes after it:
/// `F0 F8 AB` is `U0Z1\G0` and `F8 F0 AB` is `U0\G0Z1`.
pub(super) fn operand(before: &[&[u8]], part: &[u8]) -> Option<String> {
    let (name, device) = plain(part)?;
    let kinds = before.iter().map(|part| part[0]).collect::<Vec<_>>();
    let values = before
        .iter()
        .map(|part| number(&part[1..]))
        .collect::<Option<Vec<_>>>()?;
    if !before.is_empty() && !device {
        return None;
    }
    Some(match (&kinds[..], &values[..]) {
        ([], []) => name,
        ([INDEX], [index]) => format!("{name}Z{index}"),
        ([DIGITS], [digits]) => format!("K{digits}{name}"),
        ([DIGITS, INDEX], [digits, index]) => format!("K{digits}{name}Z{index}"),
        ([BIT], [bit @ 0..=15]) => format!("{name}.{bit:X}"),
        ([INDIRECT], [_]) => format!("@{name}"),
        ([INDIRECT, INDEX], [_, index]) => format!("@{name}Z{index}"),
        ([INDIRECT, UNIT], [_, unit]) => format!("@U{unit:X}\\{name}"),
        ([UNIT, BIT], [unit, bit @ 0..=15]) => format!("U{unit:X}\\{name}.{bit:X}"),
        ([INDEX, UNIT, BIT], [index, unit, bit @ 0..=15]) => {
            format!("U{unit:X}Z{index}\\{name}.{bit:X}")
        }
        ([NETWORK, BIT], [network, bit @ 0..=15]) => format!("J{network}\\{name}.{bit:X}"),
        ([NETWORK, DIGITS], [network, digits]) => format!("J{network}\\K{digits}{name}"),
        ([NETWORK, DIGITS, INDEX], [network, digits, index]) => {
            format!("J{network}\\K{digits}{name}Z{index}")
        }
        ([BLOCK], [block]) => format!("BL{block}\\{name}"),
        ([BLOCK, DIGITS], [block, digits]) => format!("BL{block}\\K{digits}{name}"),
        _ => {
            let (kind, unit, unit_index, device_index) = match (&kinds[..], &values[..]) {
                (&[kind], &[unit]) => (kind, unit, None, None),
                (&[kind, INDEX], &[unit, index]) => (kind, unit, None, Some(index)),
                (&[INDEX, kind], &[index, unit]) => (kind, unit, Some(index), None),
                (&[INDEX, kind, INDEX], &[first, unit, index]) => {
                    (kind, unit, Some(first), Some(index))
                }
                _ => return None,
            };
            let unit = match kind {
                UNIT => format!("U{unit:X}"),
                NETWORK => format!("J{unit}"),
                _ => return None,
            };
            let index = |index: Option<u32>| index.map_or(String::new(), |z| format!("Z{z}"));
            let (unit_index, device_index) = (index(unit_index), index(device_index));
            format!("{unit}{unit_index}\\{name}{device_index}")
        }
    })
}

/// The part at the place: its length, its contents and its length again.
fn part(bytes: &[u8], at: usize) -> Option<&[u8]> {
    let size = usize::from(*bytes.get(at)?);
    let whole = bytes.get(at..at.checked_add(size)?)?;
    (size >= 2 && usize::from(whole[size - 1]) == size).then(|| &whole[1..size - 1])
}

fn hexadecimal(bytes: &[u8]) -> String {
    hex::encode_upper(bytes)
}

/// How often something was found, and where first.
#[derive(Default)]
struct Found(BTreeMap<&'static str, (usize, usize)>);

impl Found {
    fn add(&mut self, what: &'static str, at: usize) {
        self.0.entry(what).or_insert((0, at)).0 += 1;
    }
}

struct Reader {
    ladder: Ladder,
    found: Found,
    step: u32,
    has_labels: bool,
    /// Where the instruction in the last row is, and its number of operands.
    open: Option<(usize, usize)>,
}

impl Reader {
    fn push(&mut self, part: &[u8], content: Content) {
        let steps = part.get(1).copied().unwrap_or(1);
        let step = Some(self.step);
        self.step = self.step.saturating_add(steps.into());
        self.ladder.rows.push(Row { step, content });
    }

    /// Checks the operands of the instruction that ends here.
    fn close(&mut self) {
        let Some((at, count)) = self.open.take() else {
            return;
        };
        if let Some(Row {
            content: Content::Instruction { name, operands },
            ..
        }) = self.ladder.rows.last_mut()
        {
            if name.is_empty() && operands.len() == 1 {
                // The row of a pointer has the pointer in the place of a name.
                *name = operands.remove(0);
            } else if operands.len() != count {
                self.found.add("引数の数が番号表と違う命令", at);
            }
        }
    }

    fn operand(&mut self, text: String, counted: bool, at: usize) {
        match self.ladder.rows.last_mut().map(|row| &mut row.content) {
            Some(Content::Instruction { operands, .. } | Content::Unknown { operands, .. }) => {
                operands.push(text);
                // `U` and `J` of `GP.READ` are not in the count that it has.
                if let (false, Some((_, count))) = (counted, &mut self.open) {
                    *count += 1;
                }
            }
            _ => {
                self.found.add("命令の無い引数", at);
                let content = Content::Unknown {
                    at,
                    bytes: String::new(),
                    operands: vec![text],
                };
                self.ladder.rows.push(Row {
                    step: None,
                    content,
                });
            }
        }
    }

    /// Parts that go before a device, but none came.
    fn leftover(&mut self, before: &mut Vec<&[u8]>, at: usize) {
        if !before.is_empty() {
            self.found.add("知らない形の引数", at);
            let bytes = before.drain(..).map(hexadecimal).collect::<Vec<_>>();
            self.operand(format!("?{}", bytes.join(" ")), true, at);
        }
    }
}

/// `start` is the place of the bytes in the item, for the messages.
pub(super) fn read(bytes: &[u8], start: usize) -> Ladder {
    let mut reader = Reader {
        ladder: Ladder::default(),
        found: Found::default(),
        step: 0,
        has_labels: false,
        open: None,
    };
    let mut special = false;
    let (mut at, mut before) = (0, Vec::<&[u8]>::new());
    while at < bytes.len() {
        let Some(contents) = part(bytes, at) else {
            let message = format!("ラダーの {} バイト目から先を読めません", start + at);
            reader.ladder.problems.push(message);
            break;
        };
        let place = start + at;
        at += contents.len() + 2;
        let kind = contents.first().copied();
        if let Some(INDEX | DIGITS | BIT | INDIRECT | UNIT | NETWORK | BLOCK) = kind {
            before.push(contents);
            continue;
        }
        if let Some(kind @ 0x90..) = kind {
            reader.has_labels |= kind == LABEL;
            let text = operand(&before, contents).unwrap_or_else(|| {
                reader.found.add("知らない形の引数", place);
                let whole = before.iter().copied().chain([contents]);
                format!("?{}", whole.map(hexadecimal).collect::<Vec<_>>().join(" "))
            });
            before.clear();
            let target = special && matches!(kind, 0xd8 | 0xd9);
            reader.operand(text, !target, place);
            continue;
        }
        reader.leftover(&mut before, place);
        reader.close();
        let known = match (kind, contents) {
            (Some(STATEMENT), [_, _, line @ ..]) => {
                text(line).map(|text| Content::Statement { text })
            }
            (Some(NOTE), [_, _, line @ ..]) => text(line).map(|text| Content::Note { text }),
            (Some(0x80..), _) => None,
            (Some(POINTER_ROW), [_]) => {
                reader.open = Some((place, 1));
                Some(Content::Instruction {
                    name: String::new(),
                    operands: Vec::new(),
                })
            }
            _ => instruction(contents).map(|(name, count)| {
                reader.open = Some((place, count));
                Content::Instruction {
                    name,
                    operands: Vec::new(),
                }
            }),
        };
        special = matches!(kind, Some(0x72 | 0x73));
        let content = known.unwrap_or_else(|| {
            reader.found.add("知らない命令か文", place);
            Content::Unknown {
                at: place,
                bytes: hexadecimal(contents),
                operands: Vec::new(),
            }
        });
        reader.push(contents, content);
    }
    reader.leftover(&mut before, start + at);
    reader.close();

    let Reader {
        mut ladder,
        found,
        has_labels,
        ..
    } = reader;
    // After a part that is not known, its steps are not known either.
    let mut known = !has_labels;
    for row in &mut ladder.rows {
        known &= !matches!(row.content, Content::Unknown { .. });
        if !known {
            row.step = None;
        }
    }
    for (what, (count, first)) in found.0 {
        let message = format!("ラダーの{what}: {count} 件（最初は {first} バイト目）");
        ladder.problems.push(message);
    }
    ladder
}
