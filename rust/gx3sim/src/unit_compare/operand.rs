//! Readable, comparable form of one IR operand.
use gx3sim_reader::{device, SymbolName};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Atom {
    /// Area, number, and a bit suffix such as `.A`.
    Device(String, i64, String),
    /// A label, including the path of structure members.
    Label(String),
    /// A label of one program only. Its name says nothing in another program.
    Local(String),
    Constant(String),
    Temporary,
    Other(String),
}

impl Atom {
    pub fn text(&self) -> String {
        match self {
            Self::Device(area, number, bit) => device_text(area, *number) + bit,
            Self::Constant(value) => format!("#{value}"),
            Self::Temporary => "（一時）".into(),
            Self::Label(text) | Self::Local(text) | Self::Other(text) => text.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Operand {
    pub text: String,
    pub atoms: Vec<Atom>,
}

/// Names of labels (`_lid/table/row`) and of POUs (`_pouid/id`).
pub(crate) type Names = BTreeMap<String, SymbolName>;

fn split(text: &str, separator: char) -> Vec<&str> {
    let (mut depth, mut start, mut parts) = (0_i32, 0, Vec::new());
    for (at, ch) in text.char_indices() {
        match ch {
            '{' | '[' => depth += 1,
            '}' | ']' => depth -= 1,
            _ if ch == separator && depth == 0 => {
                parts.push(&text[start..at]);
                start = at + ch.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
}

fn field<'a>(body: &'a str, name: &str) -> Option<&'a str> {
    split(body, ':')
        .into_iter()
        .find_map(|part| part.strip_prefix(name)?.strip_prefix('='))
}

pub(super) fn device_text(area: &str, number: i64) -> String {
    u32::try_from(number)
        .ok()
        .and_then(|number| Some(device::parse(&format!("{area}0"))?.name_at(number)))
        .unwrap_or_else(|| format!("{area}{number}"))
}

fn single(text: String, atom: Atom) -> Operand {
    Operand {
        text,
        atoms: vec![atom],
    }
}

fn device_operand(area: &str, number: i64) -> Operand {
    single(
        device_text(area, number),
        Atom::Device(area.into(), number, String::new()),
    )
}

fn named(raw: &str, names: &Names) -> Operand {
    match names.get(raw) {
        Some(found) if found.local => single(found.name.clone(), Atom::Local(found.name.clone())),
        Some(found) => single(found.name.clone(), Atom::Label(found.name.clone())),
        None => single(raw.into(), Atom::Label(raw.into())),
    }
}

pub(super) fn parse(raw: &str, names: &Names) -> Operand {
    let raw = raw.trim();
    if let Some((head, rest)) = raw.split_once('{') {
        if let Some(body) = rest.strip_suffix('}') {
            if let Some(found) = compound(head, body, names) {
                return found;
            }
        }
        return single(raw.into(), Atom::Other(raw.into()));
    }
    if raw.starts_with("_lid/") {
        return named(raw, names);
    }
    let upper = raw.to_ascii_uppercase();
    if let Some(found) = device::parse(&upper) {
        return device_operand(found.area, i64::from(found.address));
    }
    // Timers and counters are not in the common device table.
    let digits = upper.trim_start_matches(|ch: char| ch.is_ascii_uppercase());
    let area = &upper[..upper.len() - digits.len()];
    if matches!(area, "T" | "ST" | "LT" | "LST" | "C" | "LC") {
        if let Ok(number) = digits.parse() {
            return device_operand(area, number);
        }
    }
    if matches!(area, "K" | "H" | "E") && !digits.is_empty() {
        return single(upper.clone(), Atom::Constant(upper));
    }
    single(raw.into(), Atom::Other(raw.into()))
}

fn compound(head: &str, body: &str, names: &Names) -> Option<Operand> {
    Some(match head {
        "d" => device_operand(field(body, "s")?, field(body, "a")?.parse().ok()?),
        "l" | "pl" => named(field(body, "id")?, names),
        "tl" => single("（一時）".into(), Atom::Temporary),
        "c" => {
            // `t` is the text as entered; a real keeps only its bit pattern in `v`.
            let value = field(body, "t").or_else(|| field(body, "v"))?;
            single(format!("#{value}"), Atom::Constant(value.into()))
        }
        "e" => {
            let id = field(body, "id")?;
            let name = names.get(id).map_or(id, |found| found.name.as_str());
            single(name.into(), Atom::Other(name.into()))
        }
        "I" => {
            let base = parse(field(body, "b")?, names);
            let member = parse(field(body, "m")?, names);
            let text = format!("{}.{}", base.text, member.text);
            let mut atoms = base.atoms;
            match atoms.first_mut() {
                // The path stays one name; indexes inside it follow.
                Some(Atom::Label(path) | Atom::Local(path)) => *path = text.clone(),
                _ => atoms.extend(member.atoms),
            }
            Operand { text, atoms }
        }
        "M" => {
            let base = parse(field(body, "b")?, names);
            let raw = field(body, "m")?;
            let bit = raw
                .strip_prefix("c{s=Dots:")
                .and_then(|rest| field(rest.strip_suffix('}')?, "v")?.parse::<u32>().ok());
            if let Some(bit) = bit {
                let suffix = format!(".{bit:X}");
                let mut atoms = base.atoms;
                match atoms.first_mut() {
                    Some(Atom::Device(_, _, old)) => old.push_str(&suffix),
                    Some(Atom::Label(name) | Atom::Local(name)) => name.push_str(&suffix),
                    _ => {}
                }
                return Some(Operand {
                    text: base.text + &suffix,
                    atoms,
                });
            }
            let modifier = parse(raw, names);
            let mut atoms = base.atoms;
            atoms.extend(modifier.atoms);
            Operand {
                text: format!("{}[{}]", base.text, modifier.text),
                atoms,
            }
        }
        "A" => {
            let mut base = parse(field(body, "a")?, names);
            let list = field(body, "i")?.strip_prefix('[')?.strip_suffix(']')?;
            let indexes: Vec<_> = split(list, ':')
                .into_iter()
                .map(|item| parse(item, names))
                .collect();
            let texts: Vec<_> = indexes.iter().map(|item| item.text.as_str()).collect();
            base.text = format!("{}[{}]", base.text, texts.join(","));
            base.atoms
                .extend(indexes.into_iter().flat_map(|item| item.atoms));
            base
        }
        _ => return None,
    })
}
