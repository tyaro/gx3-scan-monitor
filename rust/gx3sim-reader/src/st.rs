//! ST conversion for direct and single-operator assignments confirmed by MIL.
mod call_frame;
mod chain;
mod conditional;
mod contacts;
mod expression;
mod inline;
pub(crate) mod path;
#[cfg(all(test, gx3sim_private_regressions))]
pub(crate) use inline::inline_worksheets;
pub(crate) use inline::inline_worksheets_scoped;

use crate::mil::{mil_entries, MilEntry};
use crate::symbols::Symbols;
use crate::Result;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};

pub(crate) const MODELS: [&str; 6] = [
    "st-operators-provisional-1",
    "st-control-provisional-1",
    "st-calls-provisional-1",
    "st-constants-provisional-1",
    "st-empty-provisional-1",
    "st-user-functions-provisional-1",
];

/// `K4M120`: up to 16 bits from a bit device as a word, 4 for each digit.
fn digit_group(name: &str) -> Option<(u8, crate::device::Device<'_>)> {
    let rest = name.strip_prefix('K')?;
    let digits = rest.bytes().next().filter(|digit| (b'1'..=b'4').contains(digit))? - b'0';
    Some((digits, crate::device::parse(&rest[1..]).filter(|device| device.bit)?))
}

/// `TS100`, `TC100` and `TN100` of the timer T100, and `CS0`, `CC0` and `CN0` of the counter C0, as they are saved.
fn timer_device(name: &str) -> Option<(&str, String)> {
    let area = name.get(..2).filter(|area| matches!(*area, "TS" | "TC" | "TN" | "CS" | "CC" | "CN"))?;
    let number = Some(&name[2..]).filter(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))?;
    Some((area, format!("d{{s={area}:a={}:vt=nn}}", number.parse::<u32>().ok()?)))
}

struct Source<'a> {
    rest: &'a str,
    offset: usize,
}

impl<'a> Source<'a> {
    fn skip(&mut self, count: usize) {
        self.offset += self.rest[..count].chars().count();
        self.rest = &self.rest[count..];
    }

    fn spaces(&mut self) -> Result<()> {
        loop {
            let trimmed = self.rest.trim_start();
            self.skip(self.rest.len() - trimmed.len());
            if self.rest.starts_with("//") {
                self.skip(self.rest.find('\n').unwrap_or(self.rest.len()));
            } else if self.rest.starts_with("/*") || self.rest.starts_with("(*") {
                let closing = if self.rest.starts_with("(*") {
                    "*)"
                } else {
                    "*/"
                };
                let end = self.rest[2..]
                    .find(closing)
                    .ok_or("STコメントが閉じていない")?;
                self.skip(end + 4);
            } else {
                return Ok(());
            }
        }
    }

    fn punctuation(&mut self, chars: &str) -> Result<()> {
        self.spaces()?;
        if !self.rest.starts_with(chars) {
            return Err(format!("ST位置{}で {chars} を確認できない", self.offset));
        }
        self.skip(chars.len());
        Ok(())
    }

    /// The length of a `-(5)`, which GX Works3 saves as the constant -5.
    fn negative_in_parentheses(&self) -> Option<usize> {
        let digits = self.rest.strip_prefix("-(")?.split_once(')')?.0;
        (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())).then_some(digits.len() + 3)
    }

    fn operand(&mut self) -> Result<Span<'a>> {
        self.spaces()?;
        let start = self.offset;
        if let Some(length) = self.negative_in_parentheses() {
            let raw = &self.rest[..length];
            self.skip(length);
            return Ok(Span::new(start, raw));
        }
        if let Some(quote @ ('\'' | '"')) = self.rest.chars().next() {
            let content = &self.rest[1..];
            let mut escaped = false;
            for (index, ch) in content.char_indices() {
                if escaped {
                    escaped = false;
                } else if ch == '$' {
                    escaped = true;
                } else if ch == quote {
                    let length = index + 2;
                    let raw = &self.rest[..length];
                    self.skip(length);
                    return Ok(Span::new(start, raw));
                }
            }
            return Err(format!("ST位置{start}の文字列が閉じていない"));
        }
        let literal_sign = |index: usize| {
            let prefix = &self.rest[..index];
            if matches!(prefix, "" | "K" | "k" | "E" | "e")
                || ["INT#", "DINT#", "REAL#", "LREAL#", "T#", "TIME#"]
                    .iter().any(|p| prefix.eq_ignore_ascii_case(p))
            {
                return true;
            }
            let Some(mantissa) = prefix.strip_suffix(['e', 'E']) else {
                return false;
            };
            let mantissa = mantissa.trim_start_matches(['+', '-', 'e', 'E']);
            mantissa.starts_with(|ch: char| ch.is_ascii_digit())
                && mantissa.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                && self
                    .rest
                    .as_bytes()
                    .get(index + 1)
                    .is_some_and(u8::is_ascii_digit)
        };
        let address_len = self
            .rest
            .char_indices()
            .take_while(|&(i, ch)| {
                ch.is_alphanumeric()
                    || !ch.is_ascii() && !ch.is_whitespace()
                    || matches!(ch, '.' | '_' | '#' | '\\')
                    || matches!(ch, '+' | '-') && literal_sign(i)
            })
            .map(|(i, ch)| i + ch.len_utf8())
            .last()
            .unwrap_or_default();
        if address_len == 0 {
            return Err(format!("ST位置{start}のオペランドが未対応"));
        }
        let mut length = address_len;
        if let Some(rest) = self.rest[length..].strip_prefix(':') {
            let suffix = rest.bytes().take_while(u8::is_ascii_alphabetic).count();
            if suffix > 0 {
                length += 1 + suffix;
            }
        }
        while self.rest[length..].starts_with('[') {
            let mut depth = 0;
            let end = self.rest[length..]
                .bytes()
                .position(|c| {
                    match c {
                        b'[' => depth += 1,
                        b']' => depth -= 1,
                        _ => (),
                    };
                    depth == 0
                })
                .ok_or("unterminated ST array index")?;
            length += end + 1;
            // A member or a word bit of the element, which may be an array itself.
            if let Some(member) = self.rest[length..].strip_prefix('.') {
                let name = member
                    .find(|ch: char| {
                        !(ch.is_alphanumeric() || !ch.is_ascii() && !ch.is_whitespace() || matches!(ch, '.' | '_'))
                    })
                    .unwrap_or(member.len());
                length += 1 + name;
            }
        }
        let raw = &self.rest[..length];
        self.skip(length);
        Ok(Span::new(start, raw))
    }

    fn binary_operator(&mut self) -> Result<Option<(&'static str, &'static str)>> {
        self.spaces()?;
        for (source, mil) in [
            ("**", "StPowerOp"),
            ("+", "StAddOp"),
            ("-", "StSubOp"),
            ("*", "StMulOp"),
            ("/", "StDivOp"),
        ] {
            if self.rest.starts_with(source) {
                self.skip(source.len());
                return Ok(Some((source, mil)));
            }
        }
        Ok(None)
    }
}

#[derive(Clone, Copy)]
struct Span<'a> {
    start: usize,
    raw: &'a str,
}

#[derive(Default)]
struct Bindings<'a> {
    monitor: Option<&'a mut Vec<crate::st_layout::Reference>>,
    symbols: Option<&'a Symbols>,
    table: &'a str,
    names: HashMap<String, Vec<&'a crate::symbols::Declaration>>,
    members: BTreeSet<(usize, usize, String)>,
    folded: Vec<Value>,
    shapes: std::collections::BTreeMap<String, Value>,
    string_limits: std::collections::BTreeMap<String, usize>,
    labels: BTreeSet<(usize, usize, String)>,
    devices: BTreeSet<(usize, usize, String)>,
    /// Calculated indexes by the offset after their bracket: the temporary and its source.
    calculated: HashMap<usize, (String, Value)>,
    negations: Negations,
}

/// How to read `NOT (a OR b)`, which GX Works3 may save as `NOT a AND NOT b`.
#[derive(Clone, Copy, Default, PartialEq)]
enum Negations {
    /// Try the ways below, one after the other.
    #[default]
    Try,
    Written,
    /// Each one as written or opened, whatever fits.
    Each,
}

/// What binding an expression records.
#[derive(Clone)]
struct Recorded {
    monitor: usize,
    members: BTreeSet<(usize, usize, String)>,
    folded: usize,
    shapes: std::collections::BTreeMap<String, Value>,
    string_limits: std::collections::BTreeMap<String, usize>,
    labels: BTreeSet<(usize, usize, String)>,
    devices: BTreeSet<(usize, usize, String)>,
    calculated: HashMap<usize, (String, Value)>,
}

impl Bindings<'_> {
    fn recorded(&self) -> Recorded {
        Recorded {
            monitor: self.monitor.as_ref().map_or(0, |monitor| monitor.len()),
            members: self.members.clone(),
            folded: self.folded.len(),
            shapes: self.shapes.clone(),
            string_limits: self.string_limits.clone(),
            labels: self.labels.clone(),
            devices: self.devices.clone(),
            calculated: self.calculated.clone(),
        }
    }

    /// Forget what an expression that did not fit has recorded.
    fn take_back(&mut self, before: Recorded) {
        if let Some(references) = &mut self.monitor {
            references.truncate(before.monitor);
        }
        self.folded.truncate(before.folded);
        self.members = before.members;
        self.shapes = before.shapes;
        self.string_limits = before.string_limits;
        self.labels = before.labels;
        self.devices = before.devices;
        self.calculated = before.calculated;
    }
}

impl Span<'_> {
    fn new(start: usize, raw: &str) -> Span<'_> {
        Span { start, raw }
    }

    fn end(&self) -> usize {
        self.start + self.raw.chars().count()
    }

    fn address(
        &self,
        saved: &str,
        code: &str,
        bindings: &mut Bindings<'_>,
    ) -> Result<(Value, &'static str)> {
        if self.raw.contains('\\') {
            return self.unit_bit(saved, code, bindings);
        }
        if let Some(symbols) = bindings.symbols {
            if path::is_chained(saved) {
                return self.chained(saved, code, bindings);
            }
            if saved.starts_with("A{") {
                return self.array_element(saved, code, bindings);
            }
            if saved.starts_with("M{b=l{id=") {
                return self.word_bit(saved, code, bindings);
            }
            if saved.starts_with("I{") {
                return self.member(saved, code, bindings);
            }
            if let Some(label) = symbols.declaration(saved) {
                if !label.matches_code(code) || !bindings.resolves(self.raw, label) {
                    return Err(format!(
                        "STラベル {} とMIL {saved} ({code}) が不一致",
                        self.raw
                    ));
                }
                let id = format!("_lid/{}/{}", label.table, label.row);
                if code == "Ass" {
                    let capacity = symbols.scalar_string_capacity(&id, label)
                        .ok_or_else(|| format!("ST STRING capacity is unknown: {}", label.name))?;
                    bindings.string_limits.insert(id.clone(), capacity);
                }
                bindings.labels.insert((self.start, self.end(), id));
                return Ok((
                    node("name", self.start, self.end(), self.raw, vec![]),
                    "label",
                ));
            }
        }
        if let Some((word, bit)) = self.raw.rsplit_once('.') {
            return self.device_bit(word, bit, saved, code, bindings);
        }
        Ok((self.device(saved, code, bindings)?, "device"))
    }

    /// `D104.F`: a bit of a word device.
    fn device_bit(
        &self,
        word: &str,
        bit: &str,
        saved: &str,
        code: &str,
        bindings: &mut Bindings<'_>,
    ) -> Result<(Value, &'static str)> {
        let name = word.to_ascii_uppercase();
        let device = crate::device::parse(&name)
            .filter(|device| !device.bit && device.area != "Z")
            .ok_or_else(|| format!("STの直接デバイスが未対応 {}", self.raw))?;
        let bit = Some(bit)
            .filter(|bit| bit.len() == 1)
            .and_then(|bit| u8::from_str_radix(bit, 16).ok())
            .ok_or_else(|| format!("STのビット指定が不正 {}", self.raw))?;
        let expected = format!("M{{b=d{{s={}:a={}:vt=nn}}:m=c{{s=Dots:v={bit}}}}}", device.area, device.address);
        if code != "Abl" || saved != expected {
            return Err(format!("STデバイス {} とMIL {saved} ({code}) が不一致", self.raw));
        }
        bindings.devices.insert((self.start, self.end(), expected));
        Ok((node("name", self.start, self.end(), self.raw, vec![]), "device"))
    }

    fn unit_bit(&self, saved: &str, code: &str, bindings: &mut Bindings<'_>) -> Result<(Value, &'static str)> {
        let text = self.raw.to_ascii_uppercase();
        let (unit, operand) = text.strip_prefix('U').and_then(|text| text.split_once("\\G"))
            .ok_or("invalid ST module buffer operand")?;
        let unit = u32::from_str_radix(unit, 16).map_err(|_| "invalid ST module number")?;
        let (word, bit) = operand.split_once('.').ok_or("missing ST module bit")?;
        let word = word.parse::<u32>().map_err(|_| "invalid ST module buffer word")?;
        let bit = u8::from_str_radix(bit, 16).ok().filter(|bit| *bit < 16).ok_or("invalid ST module bit")?;
        let expected = format!("M{{b=B{{b=d{{s=Us:a={unit}:vt=nn}}:e=d{{s=G:a={word}:vt=nn}}}}:m=c{{s=Dots:v={bit}}}}}");
        if code != "Abl" || saved != expected {
            return Err(format!("ST module bit {} differs from MIL {saved}", self.raw));
        }
        bindings.devices.insert((self.start, self.end(), expected));
        Ok((node("name", self.start, self.end(), self.raw, vec![]), "device"))
    }

    fn device(&self, saved: &str, code: &str, bindings: &mut Bindings<'_>) -> Result<Value> {
        let (base, suffix) = self
            .raw
            .split_once(':')
            .map_or((self.raw, None), |(base, suffix)| (base, Some(suffix)));
        let name = base.to_ascii_uppercase();
        if let Some(register) = name.strip_prefix("LZ").filter(|_| suffix.is_none()) {
            // A long index register is one 32-bit value, which no other device here is.
            if !register.is_empty()
                && register.bytes().all(|digit| digit.is_ascii_digit())
                && matches!(code, "A32" | "A32s")
                && saved == format!("d{{s=LZ:a={register}:vt=nn}}")
            {
                bindings
                    .devices
                    .insert((self.start, self.end(), saved.to_owned()));
                return Ok(node("name", self.start, self.end(), self.raw, vec![]));
            }
        }
        if let Some((digits, device)) = digit_group(&name).filter(|_| suffix.is_none()) {
            let expected = format!("M{{b=d{{s={}:a={}:vt=nn}}:m=c{{s=Ks:v={digits}}}}}", device.area, device.address);
            if !matches!(code, "A16" | "A16s" | "A16u") || saved != expected {
                return Err(format!("STデバイス {} とMIL {saved} ({code}) が不一致", self.raw));
            }
            bindings.devices.insert((self.start, self.end(), expected));
            return Ok(node("name", self.start, self.end(), self.raw, vec![]));
        }
        if let Some((area, expected)) = timer_device(&name).filter(|_| suffix.is_none()) {
            // The coil is only the target of OUT_T and OUT_C, which do not come here.
            let typed = match area {
                "TS" | "CS" => code == "Abl",
                "TN" | "CN" => matches!(code, "A16" | "A16s" | "A16u"),
                _ => return Err(format!("STの直接デバイスが未対応 {}", self.raw)),
            };
            if !typed || saved != expected {
                return Err(format!("STデバイス {} とMIL {saved} ({code}) が不一致", self.raw));
            }
            bindings.devices.insert((self.start, self.end(), expected));
            return Ok(node("name", self.start, self.end(), self.raw, vec![]));
        }
        let (device, index) = if let Some(device) = crate::device::parse(&name) {
            (device, None)
        } else {
            let indexed = name.rsplit_once('Z').and_then(|(base, index)| {
                if index.is_empty() || !index.bytes().all(|digit| digit.is_ascii_digit()) {
                    return None;
                }
                let (base, register) = match base.strip_suffix('L') {
                    Some(base) => (base, "LZs"),
                    None => (base, "Zs"),
                };
                Some((
                    crate::device::parse(base)?,
                    Some((register, index.parse::<u32>().ok()?)),
                ))
            });
            indexed.ok_or_else(|| format!("STの直接デバイスが未対応 {}", self.raw))?
        };
        let area = device.area;
        let bit = device.bit;
        let address = device.address;
        let view = match (suffix.map(str::to_ascii_uppercase).as_deref(), code) {
            (None, "Abl") if bit => "nn",
            (None, "A16" | "A16s" | "A16u") if !bit => "nn",
            (Some("E"), "Ar32") if matches!(area, "D" | "W") => "r",
            (Some("ED"), "Ar64") if index.is_none() && matches!(area, "D" | "W") => "lr",
            (Some("D"), "A32s" | "A32") if matches!(area, "D" | "W" | "ZR") => "d",
            (Some("U"), "A16") if matches!(area, "D" | "W") => "u",
            (Some("UD"), "A32" | "A32u") if matches!(area, "D" | "W") => "ud",
            _ => return Err(format!("STデバイス {} とMIL型 {code} が不一致", self.raw)),
        };
        let canonical = device.name();
        let raw = format!("d{{s={area}:a={address}:vt={view}}}");
        let expected = if let Some((register, index)) = index {
            format!("M{{b={raw}:m=d{{s={register}:a={index}:vt=nn}}}}")
        } else {
            raw
        };
        if saved != expected && !(index.is_none() && view == "nn" && saved == canonical) {
            return Err(format!("STデバイス {} とMIL {saved} が不一致", self.raw));
        }
        let bound_operand = if index.is_some() || suffix.is_some() {
            expected
        } else {
            canonical
        };
        bindings
            .devices
            .insert((self.start, self.start + base.len(), bound_operand.clone()));
        if let Some(refs) = bindings.monitor.as_mut().filter(|_| index.is_none()) {
            let watch = match (view, code) {
                ("nn", "Abl") => Some(("", "bool")),
                ("nn" | "u", "A16" | "A16u") => Some(("", "u16")),
                ("nn", "A16s") => Some((":S", "i16")),
                ("d", "A32s") => Some((":D", "i32")),
                ("r", "Ar32") => Some((":E", "f32")),
                _ => None,
            };
            if let Some((suffix, kind)) = watch {
                refs.push(crate::st_layout::Reference {
                    start: self.start as i64,
                    end: self.end() as i64,
                    device: format!("{}{suffix}", device.name()),
                    kind,
                    operand: bound_operand.clone(),
                });
            }
        }
        let name = node("name", self.start, self.start + base.len(), base, vec![]);
        if let Some(suffix) = suffix {
            bindings
                .devices
                .insert((self.start, self.end(), bound_operand));
            Ok(node(
                "device_type",
                self.start,
                self.end(),
                suffix,
                vec![name],
            ))
        } else {
            Ok(name)
        }
    }

    fn constant(&self, saved: &str, code: &str) -> Result<Value> {
        let ordinary = self.raw;
        if let Some(text) = ordinary.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
            if code != "Ass" || text.contains(['\0', '\'']) || saved != format!("c{{s=String:v={text}}}") {
                return Err(format!("ST文字列とMIL {saved} が不一致または未対応"));
            }
            return Ok(node("string", self.start, self.end(), ordinary, vec![]));
        }
        if let Some(text) = ordinary.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
            if code != "Asd" || text.contains(['\0', '"', '$']) || saved != format!("c{{s=String:v={text}}}") {
                return Err(format!("ST WSTRINGとMIL {saved} が不一致または未対応"));
            }
            return Ok(node("wide_string", self.start, self.end(), text, vec![]));
        }
        let canonical = match ordinary.strip_prefix("-(").and_then(|rest| rest.strip_suffix(')')) {
            Some(digits) => format!("-{digits}"),
            None => ordinary.to_ascii_uppercase(),
        };
        let typed = canonical.split_once('#').filter(|(ty, _)| {
            matches!((*ty, code), ("INT", "A16" | "A16s") | ("DINT", "A32" | "A32s")
                | ("WORD", "A16" | "A16u") | ("DWORD", "A32" | "A32u") | ("REAL", "Ar32") | ("LREAL", "Ar64")
                | ("T" | "TIME", "A32" | "A32s"))
        });
        let digits_or_literal = typed.map_or(canonical.as_str(), |(_, value)| value);
        // H100 is another spelling of 16#100.
        let hexadecimal = digits_or_literal
            .strip_prefix("16#")
            .or_else(|| canonical.strip_prefix('H'));
        if let Some(digits) = hexadecimal.filter(|_| matches!(code, "A16" | "A16u" | "A32" | "A32u")) {
            let value = u32::from_str_radix(digits, 16).map_err(|_| "invalid ST hexadecimal literal")?;
            let word = matches!(code, "A16" | "A16u");
            let tag = if word {
                u16::try_from(value).map_err(|_| "invalid ST 16-bit hexadecimal literal")?;
                "H_1"
            } else {
                "H_2"
            };
            if saved != format!("c{{s={tag}:v={value}:si=s}}")
                && saved != format!("c{{s={tag}:v={value}:si=u}}")
                // 16#FFF0 for an INT is stored as -16.
                && !(word && saved == format!("c{{s={tag}:v={}:si=s}}", value as u16 as i16))
            {
                return Err(format!("ST十六進定数 {ordinary} とMIL {saved} が不一致"));
            }
            let (kind, value) = if word {
                ("hex_word", digits.to_owned())
            } else {
                ("number", value.to_string())
            };
            return Ok(node(kind, self.start, self.end(), &value, vec![]));
        }
        if code == "Abl" && matches!(canonical.as_str(), "TRUE" | "FALSE" | "0" | "1") {
            let (constant, shown) = match canonical.as_str() {
                "1" => ("SM400", "TRUE"),
                "0" => ("SM401", "FALSE"),
                "TRUE" => ("SM400", ordinary),
                _ => ("SM401", ordinary),
            };
            let address = constant.strip_prefix("SM").unwrap_or_default();
            if saved != constant && saved != format!("d{{s=SM:a={address}:vt=nn}}") {
                return Err(format!("ST真偽値 {ordinary} とMIL {saved} が不一致"));
            }
            return Ok(node("bool", self.start, self.end(), shown, vec![]));
        }
        let duration;
        let (kind, value) = if matches!(typed, Some(("T" | "TIME", _))) {
            duration = time_millis(digits_or_literal)?.to_string();
            ("number", duration.as_str())
        } else if typed.is_some() {
            ("number", digits_or_literal)
        } else if matches!(canonical.as_bytes()[0], b'K' | b'E') {
            ("melsec_constant", &canonical[1..])
        } else {
            ("number", canonical.as_str())
        };
        let raw = saved
            .strip_prefix("c{")
            .and_then(|raw| raw.strip_suffix('}'))
            .ok_or("ST定数のMIL形式が未対応")?;
        let member = |key| raw.split(':').find_map(|item| item.strip_prefix(key));
        let saved_kind = member("s=").ok_or("ST定数のMIL種別がない")?;
        let saved_value = member("v=").ok_or("ST定数のMIL値がない")?;
        let agrees = match code {
            "A16" | "A16s" | "A16u" | "A32" | "A32s" | "A32u" if matches!(saved_kind, "K_1" | "K_2") => value
                .parse::<i64>()
                .ok()
                .zip(saved_value.parse::<i64>().ok())
                .is_some_and(|(a, b)| a == b),
            "Ar32" if matches!(saved_kind, "E_2n" | "E_2e") => gx3sim_ir::real_constant(value)
                .zip(u32::from_str_radix(saved_value, 16).ok())
                .is_some_and(|(a, b)| a.to_bits() == b),
            "Ar64" if matches!(saved_kind, "E_4n" | "E_4e") => gx3sim_ir::long_real_constant(value)
                .zip(u64::from_str_radix(saved_value, 16).ok())
                .is_some_and(|(a, b)| a.to_bits() == b),
            _ => false,
        };
        if !agrees {
            return Err(format!("ST定数 {ordinary} とMIL {saved} が不一致"));
        }
        Ok(node(kind, self.start, self.end(), if typed.is_some() || ordinary.starts_with("-(") { value } else { ordinary }, vec![]))
    }

    fn source(
        &self,
        saved: &str,
        code: &str,
        bindings: &mut Bindings<'_>,
    ) -> Result<(Value, &'static str)> {
        let bool_literal = code == "Abl"
            && matches!(
                self.raw.to_ascii_uppercase().as_str(),
                "TRUE" | "FALSE" | "0" | "1"
            );
        if saved.starts_with("c{") || bool_literal {
            if matches!(code, "Ar32" | "Ar64") && self.raw.starts_with('-') {
                self.constant(saved, code)?;
                let value = &self.raw[1..];
                if !value.starts_with(|c: char| c.is_ascii_digit()) {
                    return Err("unsupported negative ST literal".into());
                }
                bindings.folded.push(json!({"start":self.start,"end":self.end(),"operator":"-","arity":1,"status":"constant_folded","reason":"","position":0,"operation":"","operand_kinds":[],"result":"","operand_types":[]}));
                return Ok((
                    node(
                        "unary",
                        self.start,
                        self.end(),
                        "-",
                        vec![node("number", self.start + 1, self.end(), value, vec![])],
                    ),
                    "constant",
                ));
            }
            let kind = if bool_literal {
                "bool_device"
            } else {
                "constant"
            };
            Ok((self.constant(saved, code)?, kind))
        } else {
            self.address(saved, code, bindings)
        }
    }
}

fn time_millis(mut text: &str) -> Result<i32> {
    let sign = if let Some(rest) = text.strip_prefix('-') {
        text = rest;
        -1
    } else {
        text = text.strip_prefix('+').unwrap_or(text);
        1
    };
    let mut total = 0i64;
    let mut previous = i64::MAX;
    while !text.is_empty() {
        let digits = text.bytes().take_while(u8::is_ascii_digit).count();
        let number = text[..digits].parse::<i64>().map_err(|_| "invalid ST TIME literal")?;
        let units = &text[digits..];
        let (rest, factor) = [("MS", 1), ("D", 86_400_000), ("H", 3_600_000), ("M", 60_000), ("S", 1000)]
            .into_iter()
            .find_map(|(name, factor)| units.strip_prefix(name).map(|rest| (rest, factor)))
            .ok_or("unsupported ST TIME unit")?;
        if factor >= previous {
            return Err("invalid ST TIME unit order".into());
        }
        total = number.checked_mul(factor).and_then(|part| total.checked_add(part)).ok_or("ST TIME overflow")?;
        previous = factor;
        text = rest;
    }
    if previous == i64::MAX {
        return Err("empty ST TIME literal".into());
    }
    i32::try_from(total * sign).map_err(|_| "ST TIME overflow".into())
}

fn node(kind: &str, start: usize, end: usize, value: &str, children: Vec<Value>) -> Value {
    json!({ "kind": kind, "start": start, "end": end, "value": value, "children": children })
}

pub(crate) enum CallArgument<'a> {
    Named {
        formal: &'a str,
        output: bool,
        value: &'a str,
    },
    Positional(&'a str),
}

pub(crate) enum CallSheetStatement<'a> {
    Call {
        name: &'a str,
        args: Vec<CallArgument<'a>>,
    },
    Move {
        target: &'a str,
        source: &'a str,
    },
}

/// Whether a reference has an index other than a number or a name. The common call executor would
/// read such an index from its temporary only.
fn calculated_index(raw: &str) -> bool {
    path::indexes(raw).into_iter().any(|(_, index)| {
        !index.trim().chars().all(|c| c.is_alphanumeric() || c == '_')
    })
}

/// Parse the subset in which a worksheet can use the common MIL call executor.
pub(crate) fn call_sheet(source: &str) -> Result<Vec<CallSheetStatement<'_>>> {
    let mut text = Source {
        rest: source,
        offset: 0,
    };
    let mut statements = Vec::new();
    loop {
        text.spaces()?;
        if text.rest.is_empty() {
            break;
        }
        if text.rest.starts_with(';') {
            text.skip(1);
            continue;
        }
        let name = text.operand()?.raw;
        text.spaces()?;
        if text.rest.starts_with('(') {
            text.skip(1);
            let mut args = Vec::new();
            loop {
                let argument = text.operand()?.raw;
                text.spaces()?;
                if text.rest.starts_with(":=") || text.rest.starts_with("=>") {
                    let output = text.rest.starts_with("=>");
                    text.skip(2);
                    let value = text.operand()?.raw;
                    args.push(CallArgument::Named {
                        formal: argument,
                        output,
                        value,
                    });
                } else {
                    args.push(CallArgument::Positional(argument));
                }
                text.spaces()?;
                if !text.rest.starts_with(',') {
                    break;
                }
                text.skip(1);
            }
            text.punctuation(")")?;
            if args.iter().any(|arg| match arg {
                CallArgument::Named { value, .. } | CallArgument::Positional(value) => {
                    calculated_index(value)
                }
            }) {
                return Err("ST call sheet has a calculated index".into());
            }
            statements.push(CallSheetStatement::Call { name, args });
        } else {
            text.punctuation(":=")?;
            let source = text.operand()?.raw;
            if calculated_index(name) || calculated_index(source) {
                return Err("ST call sheet has a calculated index".into());
            }
            statements.push(CallSheetStatement::Move {
                target: name,
                source,
            });
        }
        text.punctuation(";")?;
    }
    Ok(statements)
}

pub(crate) fn worksheet(
    name: &str,
    source: &str,
    raw_mil: &str,
    table: &str,
    symbols: Option<&Symbols>,
) -> Result<Value> {
    worksheet_entries(name, source, mil_entries(raw_mil)?, table, symbols, None)
}

/// Calls with writeback transfers need the ST call-frame model.
pub(crate) fn calls_fb_with_inout(entries: &[MilEntry], symbols: &Symbols) -> bool {
    let tables: BTreeSet<_> = symbols
        .declarations()
        .filter(|(_, row)| row.class == "VAR_IN_OUT")
        .map(|(_, row)| row.table.as_str())
        .collect();
    entries.iter().any(|entry| {
        matches!(entry, MilEntry::Instruction { operation, operands, .. }
            if operation == "FBCALL"
                && operands.first().and_then(|id| symbols.declaration(id))
                    .and_then(|row| row.target_table.as_deref())
                    .is_some_and(|table| tables.contains(table)))
    })
}

pub(crate) fn scheduled_worksheet(
    name: &str,
    source: &str,
    mut entries: Vec<MilEntry>,
    member: &str,
    table: &str,
    symbols: &Symbols,
    monitor: Option<&mut Vec<crate::st_layout::Reference>>,
) -> Result<Value> {
    if matches!(entries.first(),Some(MilEntry::Annotation{key,..}) if key=="@FE/BODYSTART") {
        let source_id = member
            .rsplit(['/', '\\'])
            .next()
            .and_then(|s| s.split_once('_'))
            .and_then(|(id, _)| u64::from_str_radix(id, 16).ok())
            .ok_or("invalid ST body member")?;
        if !matches!(&entries[0],MilEntry::Annotation{parameters,..} if matches!(parameters.as_slice(),[(k,v)] if k=="ID" && v.parse::<u64>()==Ok(source_id)))
        {
            return Err("ST BODYSTART differs from source body ID".into());
        }
        let ends =
            matches!(entries.last(), Some(MilEntry::Instruction{operation,..}) if operation=="END");
        let end = entries
            .len()
            .checked_sub(1 + usize::from(ends))
            .ok_or("missing ST BODYEND")?;
        if !matches!(&entries[end],MilEntry::Annotation{key,parameters,..} if key=="@FE/BODYEND" && parameters.is_empty())
        {
            return Err("missing ST BODYEND".into());
        }
        entries.remove(end);
        entries.remove(0);
    }
    worksheet_entries(name, source, entries, table, Some(symbols), monitor)
}

fn worksheet_entries(
    name: &str,
    source: &str,
    entries: Vec<MilEntry>,
    table: &str,
    symbols: Option<&Symbols>,
    monitor: Option<&mut Vec<crate::st_layout::Reference>>,
) -> Result<Value> {
    let mut text = Source {
        rest: source,
        offset: 0,
    };
    let mut body = worksheet_body(name, &mut text, entries, table, symbols, monitor)
        .map_err(|error| match text.rest {
            // Everything was read, so no line is to blame.
            "" => error,
            rest => format!("{}: {error}", source_line(source, rest)),
        })?;
    body["lines"] = json!(line_starts(source));
    Ok(body)
}

/// The line where `rest` begins, as `12行目「A := B;」`.
fn source_line(source: &str, rest: &str) -> String {
    let read = &source[..source.len() - rest.len()];
    let begin = read.rfind('\n').map_or(0, |at| at + 1);
    let line = source[begin..].lines().next().unwrap_or_default().trim();
    let number = read.matches('\n').count() + 1;
    let shown: String = line.chars().take(80).collect();
    let more = if shown.len() < line.len() { "…" } else { "" };
    format!("{number}行目「{shown}{more}」")
}

/// The character offset of each line, in the units of the node spans.
fn line_starts(source: &str) -> Vec<usize> {
    let breaks = source.chars().enumerate().filter(|(_, c)| *c == '\n');
    std::iter::once(0).chain(breaks.map(|(at, _)| at + 1)).collect()
}

fn worksheet_body(
    name: &str,
    text: &mut Source<'_>,
    entries: Vec<MilEntry>,
    table: &str,
    symbols: Option<&Symbols>,
    monitor: Option<&mut Vec<crate::st_layout::Reference>>,
) -> Result<Value> {
    let has_temporaries = entries.iter().any(|entry| {
        matches!(entry,
        MilEntry::Annotation{key,..} if key=="@BE/DEF_TEMP")
    });
    let complex = has_temporaries
        || entries.iter().any(|entry| {
            matches!(entry,
        MilEntry::Instruction{operation,..} if matches!(operation.as_str(),"StIf"|"StWhile"|"StCase"|"StFor"|"StReturn"|"FBCALL"|"FUNCALL"|"OUT"|"StNotOp"
            |"StEqOp"|"StNeOp"|"StLtOp"|"StLeOp"|"StGtOp"|"StGeOp"))
        });
    let conditional_count=entries.iter().filter(|e|matches!(e,MilEntry::Instruction{kind,condition,operation,..} if kind=="cl" && condition=="a" && operation!="END")).count();
    let ends = entries
        .iter()
        .filter(|e| matches!(e,MilEntry::Instruction{operation,..} if operation=="END"))
        .count();
    let mut mil = entries.into_iter().peekable();
    let mut statements = Vec::new();
    let mut assignments = Vec::new();
    let mut operators = Vec::new();
    let mut bindings = Bindings {
        monitor,
        symbols,
        table,
        names: Bindings::index(symbols),
        ..Bindings::default()
    };
    text.spaces()?;
    let mut control = Value::Null;
    let mut constructs = Vec::new();
    let mut calls = Value::Null;
    if complex {
        let mut structured = conditional::Statements::default();
        statements = structured.parse(text, &mut mil, &mut bindings)?;
        operators = structured.operators();
        assignments = structured.assignments;
        constructs = structured.constructs;
        structured
            .conditions
            .sort_by_key(|condition| condition["marker"].as_u64());
        control = json!({"status":"bound","conditions":structured.conditions,"transfers":structured.transfers,
            "accumulator":{"status":"on","instructions":conditional_count,"end_instructions":ends,"conditional":[]}});
        let temp_flow = if !has_temporaries && structured.calls.is_empty() {
            json!({"status":"traced","reason":"","values":[]})
        } else {
            Value::Null
        };
        calls = json!({"status":"bound","calls":structured.calls,"implicit_frames":[],"temporaries":temp_flow,"implicit_calls":[]});
    }
    let mut enabled = false;
    loop {
        text.spaces()?;
        if text.rest.is_empty() {
            break;
        }
        if text.rest.starts_with(';') {
            text.skip(1);
            continue;
        }
        let target = text.operand()?;
        let start = target.start;
        text.punctuation(":=")?;
        let first = text.operand()?;
        let binary = text
            .binary_operator()?
            .map(|(symbol, operation)| text.operand().map(|second| (symbol, operation, second)))
            .transpose()?;
        let statement_end = binary
            .as_ref()
            .map_or_else(|| first.end(), |(_, _, rhs)| rhs.end());
        text.punctuation(";")?;
        let mut condition_load = false;
        if matches!(mil.peek(), Some(MilEntry::Instruction { operation, logic_type, condition, operands, operand_types, .. })
            if operation == "A" && logic_type == "l" && condition == "a"
                && operand_types == &["Abl"] && (operands == &["SM400"] || operands == &["d{s=SM:a=400:vt=nn}"]))
        {
            mil.next();
            condition_load = true;
            enabled = true;
        }
        let Some(MilEntry::Instruction {
            position,
            kind,
            operation,
            logic_type,
            condition,
            operands,
            operand_types,
        }) = mil.next()
        else {
            return Err(format!("ST位置{start}の代入に対応するMILがない"));
        };
        if !enabled || !logic_type.is_empty() {
            return Err(format!("ST位置{start}のMIL {operation} の実行条件が未対応"));
        }
        let (target, value, status, source_kind) =
            match (binary, operands.as_slice(), operand_types.as_slice()) {
                (None, [saved_source, saved_dest], [code, dest_code])
                    if kind == "cl"
                        && operation == "MOV"
                        && condition == "a"
                        && code == dest_code =>
                {
                    let (target, _) = if path::is_whole(dest_code) {
                        target.whole(saved_dest, dest_code, &mut bindings)?
                    } else {
                        target.address(saved_dest, dest_code, &mut bindings)?
                    };
                    let (value, source_kind) = first.moved(saved_source, code, &mut bindings)?;
                    (target, value, "transfer", source_kind)
                }
                (Some((symbol, expected, second)), [left, right, dest], [a, b, out])
                    if kind == "m"
                        && operation == expected
                        && condition.is_empty()
                        && a == b
                        && a == out
                        && match a.as_str() {
                            "Ar32" => true,
                            "Ar64" => symbol != "**",
                            "A16s" | "A16u" | "A32s" | "A32u" => matches!(symbol, "+" | "-" | "*" | "/"),
                            _ => false,
                        } =>
                {
                    let (target, _) = target.address(dest, out, &mut bindings)?;
                    let (left, left_kind) = first.source(left, a, &mut bindings)?;
                    let (right, right_kind) = second.source(right, b, &mut bindings)?;
                    let begin = first.start;
                    let end = second.end();
                    operators.push(json!({
                        "start": begin, "end": end, "operator": symbol, "arity": 2,
                        "status": "bound", "position": position, "operation": operation,
                        "operand_kinds": [left_kind, right_kind], "result": "assignment_target",
                        "operand_types": operand_types, "reason": "",
                    }));
                    (
                        target,
                        node("binary", begin, end, symbol, vec![left, right]),
                        "fused",
                        "",
                    )
                }
                _ => {
                    return Err(format!(
                        "ST位置{start}の代入とMIL {operation} を照合できない"
                    ))
                }
            };
        statements.push(node(
            "assign",
            start,
            statement_end,
            ":=",
            vec![target, value],
        ));
        assignments.push(
            json!({ "start": start, "end": statement_end, "status": status,
            "position": position, "operation": operation, "operand_types": operand_types,
            "source_kind": source_kind, "condition_load": condition_load, "reason": "" }),
        );
    }
    if let Some(entry) = mil.next() {
        // A function has no END.
        let end = matches!(&entry, MilEntry::Instruction { operation, operands, .. } if operation == "END" && operands.is_empty());
        if !(end || accepted_warning(&entry))
            || !mil.all(|entry| accepted_warning(&entry))
        {
            return Err("STソースに対応しないMILがある".into());
        }
    }
    operators.extend(bindings.folded);
    operators.sort_by_key(|op| (op["start"].as_u64(), std::cmp::Reverse(op["end"].as_u64())));
    let mut body = json!({
        "name": name, "table": table, "version": gx3sim_ir::st::BODY_VERSION,
        "models": { "operator": MODELS[0], "control": MODELS[1], "call": MODELS[2],
            "constant": MODELS[3], "empty": MODELS[4], "function": MODELS[5] },
        "statements": statements, "operators": { "status": "bound", "operators": operators,
            "construct_operations": [], "constructs": constructs, "assignments": assignments, "control": control },
        "calls": calls, "labels": bindings.labels, "members": bindings.members, "devices": bindings.devices, "shapes": bindings.shapes,
    });
    if !bindings.string_limits.is_empty() {
        body["string_limits"] = json!(bindings.string_limits);
    }
    Ok(body)
}

/// The warnings GX Works3 saves after END: it rounded a constant with more digits, seven for REAL and 15 for LREAL, or
/// it put an INT_TO_DINT around an operand, which `expression::converted` binds.
fn accepted_warning(entry: &MilEntry) -> bool {
    let MilEntry::Annotation { key, parameters, .. } = entry else { return false };
    let has = |key: &str, value: &str| parameters.iter().any(|(k, v)| k == key && v == value);
    key == "@BE/ERROR"
        && (has("CODE", "286140681") && has("TOKEN1", "7") && has("TOKEN2", "15")
            || has("CODE", "285487060") && has("TOKEN1", "INT") && has("TOKEN2", "DINT"))
}

#[cfg(test)]
mod tests {
    use super::{call_sheet, worksheet, CallArgument, CallSheetStatement, Source};

    /// `DATERD(EN, d);` with a synthetic frame shaped like GX Works3's: the
    /// whole INT array label is the output, read as seven clock words.
    #[test]
    fn binds_daterd_to_a_whole_int_array_label() {
        use crate::mil::MilEntry;
        use crate::symbols::{Declaration, Symbols};
        let row = |table: &str, row, name: &str, class: &str, type_id, array| Declaration {
            table: table.into(),
            row,
            name: name.into(),
            class: class.into(),
            type_id,
            type_name: String::new(),
            target_table: None,
            array,
            external: false,
        };
        let symbols = |dims: Vec<(i64, i64)>| {
            Symbols::for_test(
                vec![
                    ("_lid/F/-1", row("F", -1, "DATERD", "", 0, false)),
                    ("_lid/F/1", row("F", 1, "d", "VAR_OUTPUT", 231, false)),
                    ("_lid/G/3", row("G", 3, "Now", "VAR_GLOBAL", 4, true)),
                ],
                vec![("_lid/G/3", dims)],
                &["G"],
            )
        };
        let code = |position, kind: &str, operation: &str, operands: &[&str], types: &[&str]| {
            MilEntry::Instruction {
                position,
                kind: kind.into(),
                operation: operation.into(),
                logic_type: if kind == "lct" { "l".into() } else { String::new() },
                condition: "a".into(),
                operands: operands.iter().map(|o| (*o).into()).collect(),
                operand_types: types.iter().map(|t| (*t).into()).collect(),
            }
        };
        let note = |position, key: &str| MilEntry::Annotation {
            position,
            key: key.into(),
            parameters: vec![],
        };
        let entries = || {
            vec![
                code(1, "lct", "A", &["SM400"], &["Abl"]),
                note(2, "@FE/FUN_START"),
                code(3, "cl", "MOV", &["SM400", "_lid/F/-2"], &["Abl", "Abl"]),
                code(4, "cl", "FUNCALL", &["e{id=_pouid/77}"], &["fun"]),
                code(5, "lct", "A", &["SM400"], &["Abl"]),
                code(6, "cl", "MOV", &["_lid/F/1", "_lid/G/3"], &["Awa", "Awa"]),
                note(7, "@FE/FUN_END"),
            ]
        };
        let source = "DATERD(TRUE, Now);";
        let read = |dims| {
            super::worksheet_entries("clock", source, entries(), "P", Some(&symbols(dims)), None)
        };
        let body = read(vec![(0, 7)]).unwrap();
        let call = &body["calls"]["calls"][0];
        assert_eq!(call["callee"], "DATERD");
        assert_eq!(call["arguments"][1]["direction"], "output");
        assert_eq!(call["arguments"][1]["actual_operand"], "_lid/G/3");
        assert_eq!(call["arguments"][1]["move_types"], serde_json::json!(["Awa", "Awa"]));
        // Dimensions are (first index, element count): six cannot hold the clock.
        let error = read(vec![(0, 6)]).unwrap_err();
        assert!(error.contains("array shape"), "{error}");
    }

    /// A local of table 7, by its row, name and type number.
    fn saved_local(row: i64, name: &str, type_id: i64) -> (&'static str, crate::symbols::Declaration) {
        let declaration = crate::symbols::Declaration {
            table: "7".into(),
            row,
            name: name.into(),
            class: "VAR".into(),
            type_id,
            type_name: String::new(),
            target_table: None,
            array: false,
            external: false,
        };
        (["_lid/7/1", "_lid/7/2"][row as usize - 1], declaration)
    }

    fn trial(body: serde_json::Value) -> serde_json::Value {
        use serde_json::json;
        let key = ["P", "ST"];
        json!({
            "format": "gx3reader.trial", "version": 2, "model_versions": [gx3sim_ir::st::BODY_VERSION],
            "source": {"name": "exit", "sha256": "0".repeat(64)},
            "trial": {
                "initial": "zero", "control_system": false, "clock": [2026, 11, 26, 12, 0, 0, 4],
                "indeterminate": "stop", "operation_error": "stop", "scans": 1, "scan_ms": 10,
                "inputs": [], "timed_inputs": []
            },
            "plan": {"sheets": [{"program_position": 1, "program_name": "P", "block_position": 0,
                "block_name": "P", "key": key, "language": "ST"}],
                "not_run": [], "other_languages": {}, "skipped_programs": []},
            "rows": [], "initial_state": {"words": [], "bits": [], "timers": []}, "st": [{"key": key, "body": body}],
            "labels": {"declarations": {}, "fb_tables": [], "member_locations": [], "member_at": []}
        })
    }

    /// Run a body for two scans, and the words from D`first` have the values after each.
    fn expect_words(body: serde_json::Value, first: u32, expected: &[u16]) {
        expect(trial(body), first, expected);
    }

    fn expect(doc: serde_json::Value, first: u32, expected: &[u16]) {
        use gx3sim_engine::scan_boundary::{AccessUnit, DeviceRange, ScanRunner};
        let doc = crate::decode(&doc).unwrap();
        let mut runner = ScanRunner::new(gx3sim_engine::Engine::new(&doc).unwrap());
        let ranges = [DeviceRange { area: "D".into(), start: first, points: expected.len() as _, unit: AccessUnit::Word }];
        for _ in 0..2 {
            let (_, values) = runner.scan_observed(&ranges).unwrap();
            assert_eq!(values[0], Ok(expected.to_vec()));
        }
    }

    fn fb_label(table: &str, row: i64, name: &str, class: &str, type_id: i64, array: bool) -> crate::symbols::Declaration {
        crate::symbols::Declaration {
            table: table.into(), row, name: name.into(), class: class.into(), type_id, type_name: String::new(),
            target_table: None, array, external: false,
        }
    }

    /// Row 1 of table 7: an instance of the FB whose labels are in table 8.
    fn fb_instance(name: &str, fb: &str) -> crate::symbols::Declaration {
        let mut instance = fb_label("7", 1, name, "VAR", 99, false);
        (instance.type_name, instance.target_table) = (fb.into(), Some("8".into()));
        instance
    }

    /// A program that calls one FB with an input, an output and two more outputs. Each text comes with its saved rows.
    fn fb_trial(
        symbols: &crate::symbols::Symbols,
        (caller, called): (&str, &str),
        (fb_name, text, body): (&str, &str, &str),
        aggregates: serde_json::Value,
        macro_type: bool,
    ) -> Result<serde_json::Value, String> {
        use serde_json::json;
        let read = |name: &str, source, saved, table| {
            super::worksheet_entries(name, source, crate::mil::mil_entries(saved).unwrap(), table, Some(symbols), None)
        };
        let mut fb = read(fb_name, text, body, "8")?;
        fb["macro_type"] = json!(macro_type);
        let mut doc = trial(read("P", caller, called, "7")?);
        let mut fbd = crate::fbd::Section::default().finish();
        fbd["fb_instances"] = json!({"_lid/7/1": fb_name});
        fbd["table_classes"] = json!({"8": [[1, "VAR_INPUT"], [2, "VAR_OUTPUT"], [3, "VAR_OUTPUT"], [4, "VAR_OUTPUT"], [5, "VAR"]]});
        fbd["aggregates"] = aggregates;
        fbd["st"]["fb_bodies"] = json!({fb_name: fb});
        let versions = super::MODELS.iter().copied().chain([crate::fbd::VERSION, gx3sim_ir::st::BODY_VERSION]);
        fbd["model_versions"] = json!(versions.collect::<std::collections::BTreeSet<_>>());
        doc["model_versions"] = fbd["model_versions"].clone();
        doc["fbd"] = fbd;
        Ok(doc)
    }

    /// The rows are those GX Works3 saved for the call and for the body of FC_SPOT, of the macro type. tSpotIn is D680 to
    /// D683 and tSpotOut D684 to D687. Its CPU simulator shows 99 and 5: the body works on the arrays themselves.
    #[test]
    fn a_macro_fb_works_on_the_structure_arrays_given_to_it() {
        use crate::symbols::Symbols;
        use serde_json::json;
        let caller = "D680 := 1;\nD681 := 2;\nD682 := 3;\nD683 := 4;\nD684 := 11;\nD685 := 12;\nD686 := 13;\nD687 := 14;\nuCase10(sTbl := tSpotIn, sCopy => tSpotOut, nSee1 => D818, nSee2 => D819);";
        let called = concat!(
            "V1:48:1:2:3:3:1:3:3:1:3:3:1:3:3:1:3:3:1:3:3:1:3:3:1:3:3:1:38:3:8:8:8:6:8:1:2:3:8:8:8:3:8:8:1:3:8:8:1:3:A:SM:MOV:K_1:D:MOV:K_1:D:MOV:K_1:D:MOV:K_1:D:MOV:K_1:D:MOV:K_1:D:MOV:K_1:D:MOV:K_1:D:1:25:_lid/46743817004515773/11:l{id=#}:MOV:_lid/9/1:_lid/7/1:_lid/8/1:FBCALL:_lid/7/1:A:SM:MOV:_lid/7/1:_lid/8/2:_lid/9/2:MOV:_lid/7/1:_lid/8/3:D:MOV:_lid/7/1:_lid/8/4:D:END",
            ":ms{el=[mc{op=lct{op=#:lt=l:ct=a:as=[as{vt=Abl}]}:as=[d{s=#:a=400:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[c{s=#:v=1:si=s}:d{s=#:a=680:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[c{s=#:v=2:si=s}:d{s=#:a=681:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[c{s=#:v=3:si=s}:d{s=#:a=682:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[c{s=#:v=4:si=s}:d{s=#:a=683:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[c{s=#:v=11:si=s}:d{s=#:a=684:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[c{s=#:v=12:si=s}:d{s=#:a=685:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[c{s=#:v=13:si=s}:d{s=#:a=686:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[c{s=#:v=14:si=s}:d{s=#:a=687:vt=nn}]}",
            ":ma{k=@FE/FB_START:ps=[p{k=NAME:v=#}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=Ast}:as{vt=Ast}]}:as=[l{id=#}:I{b=l{id=#}:m=l{id=#}}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=fb}]}:as=[l{id=#}]}",
            ":mc{op=lct{op=#:lt=l:ct=a:as=[as{vt=Abl}]}:as=[d{s=#:a=400:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=Ast}:as{vt=Ast}]}:as=[I{b=l{id=#}:m=l{id=#}}:l{id=#}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[I{b=l{id=#}:m=l{id=#}}:d{s=#:a=818:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[I{b=l{id=#}:m=l{id=#}}:d{s=#:a=819:vt=nn}]}",
            ":ma{k=@FE/FB_END}",
            ":mc{op=cl{op=#:ct=a}}]}"
        );
        let text = "D680 := 99;\nnSee1 := sTbl[0].PX;\nsCopy[1].PY := 5;\nnSee2 := D687;";
        let body = concat!(
            "V1:18:1:2:3:3:1:3:8:3:8:8:3:3:8:3:8:3:1:8:A:SM:MOV:K_1:D:MOV:_lid/8/1:K_1:_lid/3/1:_lid/8/3:MOV:K_1:_lid/8/2:K_1:_lid/3/2:MOV:D:_lid/8/4",
            ":ms{el=[mc{op=lct{op=#:lt=l:ct=a:as=[as{vt=Abl}]}:as=[d{s=#:a=400:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[c{s=#:v=99:si=s}:d{s=#:a=680:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[I{b=A{a=l{id=#}:i=[c{s=#:v=0:si=s}]}:m=pl{id=#}}:l{id=#}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[c{s=#:v=5:si=s}:I{b=A{a=l{id=#}:i=[c{s=#:v=1:si=s}]}:m=pl{id=#}}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[d{s=#:a=687:vt=nn}:l{id=#}]}]}"
        );
        // Not saved by GX Works3: the same with nIdx, which is 0, as the index of the first read.
        let moving = concat!(
            "V1:18:1:2:3:3:1:3:8:8:8:8:3:3:8:3:8:3:1:8:A:SM:MOV:K_1:D:MOV:_lid/8/1:_lid/8/5:_lid/3/1:_lid/8/3:MOV:K_1:_lid/8/2:K_1:_lid/3/2:MOV:D:_lid/8/4",
            ":ms{el=[mc{op=lct{op=#:lt=l:ct=a:as=[as{vt=Abl}]}:as=[d{s=#:a=400:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[c{s=#:v=99:si=s}:d{s=#:a=680:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[I{b=A{a=l{id=#}:i=[l{id=#}]}:m=pl{id=#}}:l{id=#}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[c{s=#:v=5:si=s}:I{b=A{a=l{id=#}:i=[c{s=#:v=1:si=s}]}:m=pl{id=#}}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[d{s=#:a=687:vt=nn}:l{id=#}]}]}"
        );
        let array = |table: &str, row, name: &str, class: &str| {
            let mut label = fb_label(table, row, name, class, 99, true);
            (label.type_name, label.target_table) = ("SPOT".into(), Some("3".into()));
            label
        };
        let labels = vec![
            ("_lid/3/1", fb_label("3", 1, "PX", "", 4, false)),
            ("_lid/3/2", fb_label("3", 2, "PY", "", 4, false)),
            ("_lid/7/1", fb_instance("uCase10", "FC_SPOT")),
            ("_lid/8/1", array("8", 1, "sTbl", "VAR_INPUT")),
            ("_lid/8/2", array("8", 2, "sCopy", "VAR_OUTPUT")),
            ("_lid/8/3", fb_label("8", 3, "nSee1", "VAR_OUTPUT", 4, false)),
            ("_lid/8/4", fb_label("8", 4, "nSee2", "VAR_OUTPUT", 4, false)),
            ("_lid/8/5", fb_label("8", 5, "nIdx", "VAR", 4, false)),
            ("_lid/9/1", array("9", 1, "tSpotIn", "VAR_GLOBAL")),
            ("_lid/9/2", array("9", 2, "tSpotOut", "VAR_GLOBAL")),
        ];
        let arrays = ["_lid/8/1", "_lid/8/2", "_lid/9/1", "_lid/9/2"].map(|key| (key, vec![(0, 2)])).into();
        let symbols = Symbols::for_test(labels, arrays, &["9"]).with_fb("FC_SPOT", "8");
        let run = |text: &str, body, macro_type: bool, expected: &[u16]| {
            let row = json!([4, [], null]);
            let array = json!([99, [[0, 2]], "3"]);
            let aggregates = json!({"structures": {"3": [1, 2]}, "declarations": {
                "_lid/3/1": row, "_lid/3/2": row, "_lid/8/1": array, "_lid/8/2": array, "_lid/8/3": row, "_lid/8/4": row,
                "_lid/8/5": row, "_lid/9/1": array, "_lid/9/2": array}});
            let mut doc = fb_trial(&symbols, (caller, called), ("FC_SPOT", text, body), aggregates, macro_type).unwrap();
            doc["labels"]["declarations"] = json!({
                "_lid/3/1": [4, []], "_lid/3/2": [4, []], "_lid/8/1": [99, [[0, 2]]], "_lid/8/2": [99, [[0, 2]]],
                "_lid/9/1": [99, [[0, 2]]], "_lid/9/2": [99, [[0, 2]]]});
            let cells = [(1, 0, 1), (1, 0, 2), (1, 1, 1), (1, 1, 2), (2, 0, 1), (2, 0, 2), (2, 1, 1), (2, 1, 2)];
            let aliases = cells.into_iter().zip(680..).map(|((label, index, member), address)| {
                let element = format!("A{{a=l{{id=_lid/9/{label}}}:i=[c{{s=K_1:v={index}:t={index}:si=s}}]}}");
                (format!("I{{b={element}:m=pl{{id=_lid/3/{member}}}}}"), json!(["D", address]))
            });
            doc["label_device_aliases"] = aliases.collect::<serde_json::Map<_, _>>().into();
            // D680 to D687, then the two the program gives.
            let (arrays, seen) = expected.split_at(8);
            expect(doc.clone(), 680, arrays);
            expect(doc, 818, seen);
        };
        run(text, body, true, &[99, 2, 3, 4, 11, 12, 13, 5, 99, 5]);
        run(&text.replace("sTbl[0]", "sTbl[nIdx]"), moving, true, &[99, 2, 3, 4, 11, 12, 13, 5, 99, 5]);
        // The subroutine type copies the arrays before and after the body. What it does not write is 0.
        run(text, body, false, &[99, 2, 3, 4, 0, 0, 0, 5, 1, 14]);
    }

    /// The rows are those GX Works3 saved for the call and for the body of FC_BOOL, of the macro type. tBoolIn is M800 to
    /// M802 and tBoolOut M803 to M805. Its CPU simulator shows 1 and 1: the body works on the arrays themselves.
    #[test]
    fn a_macro_fb_works_on_the_bool_arrays_given_to_it() {
        use crate::symbols::Symbols;
        use serde_json::json;
        let caller = "M800 := FALSE;\nM801 := FALSE;\nM802 := FALSE;\nM803 := FALSE;\nM804 := FALSE;\nM805 := FALSE;\nuCase7(bTbl := tBoolIn, bCopy => tBoolOut, nSee1 => D812, nSee2 => D813);";
        let called = concat!(
            "V1:42:1:2:3:2:1:3:2:1:3:2:1:3:2:1:3:2:1:3:2:1:37:3:8:8:8:6:8:1:2:3:8:8:8:3:8:8:1:3:8:8:1:3:A:SM:MOV:SM:M:MOV:SM:M:MOV:SM:M:MOV:SM:M:MOV:SM:M:MOV:SM:M:1:24:_lid/46743817004515773/8:l{id=#}:MOV:_lid/9/1:_lid/7/1:_lid/8/1:FBCALL:_lid/7/1:A:SM:MOV:_lid/7/1:_lid/8/2:_lid/9/2:MOV:_lid/7/1:_lid/8/3:D:MOV:_lid/7/1:_lid/8/4:D:END",
            ":ms{el=[mc{op=lct{op=#:lt=l:ct=a:as=[as{vt=Abl}]}:as=[d{s=#:a=400:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=Abl}:as{vt=Abl}]}:as=[d{s=#:a=401:vt=nn}:d{s=#:a=800:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=Abl}:as{vt=Abl}]}:as=[d{s=#:a=401:vt=nn}:d{s=#:a=801:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=Abl}:as{vt=Abl}]}:as=[d{s=#:a=401:vt=nn}:d{s=#:a=802:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=Abl}:as{vt=Abl}]}:as=[d{s=#:a=401:vt=nn}:d{s=#:a=803:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=Abl}:as{vt=Abl}]}:as=[d{s=#:a=401:vt=nn}:d{s=#:a=804:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=Abl}:as{vt=Abl}]}:as=[d{s=#:a=401:vt=nn}:d{s=#:a=805:vt=nn}]}",
            ":ma{k=@FE/FB_START:ps=[p{k=NAME:v=#}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=Aba}:as{vt=Aba}]}:as=[l{id=#}:I{b=l{id=#}:m=l{id=#}}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=fb}]}:as=[l{id=#}]}",
            ":mc{op=lct{op=#:lt=l:ct=a:as=[as{vt=Abl}]}:as=[d{s=#:a=400:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=Aba}:as{vt=Aba}]}:as=[I{b=l{id=#}:m=l{id=#}}:l{id=#}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[I{b=l{id=#}:m=l{id=#}}:d{s=#:a=812:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[I{b=l{id=#}:m=l{id=#}}:d{s=#:a=813:vt=nn}]}",
            ":ma{k=@FE/FB_END}",
            ":mc{op=cl{op=#:ct=a}}]}"
        );
        let text = "M800 := TRUE;\nIF bTbl[0] THEN nSee1 := 1; ELSE nSee1 := 2; END_IF;\nbCopy[1] := TRUE;\nIF M804 THEN nSee2 := 1; ELSE nSee2 := 2; END_IF;";
        let body = concat!(
            "V1:40:1:2:3:2:1:4:1:8:3:6:3:3:8:6:1:2:3:3:8:7:1:2:3:2:8:3:4:1:1:6:3:3:8:6:1:2:3:3:8:7:A:SM:MOV:SM:M:StIf:A:_lid/8/1:K_1:StThen:MOV:K_1:_lid/8/3:StElse:A:SM:MOV:K_1:_lid/8/3:StEndIf:A:SM:MOV:SM:_lid/8/2:K_1:StIf:A:M:StThen:MOV:K_1:_lid/8/4:StElse:A:SM:MOV:K_1:_lid/8/4:StEndIf",
            ":ms{el=[mc{op=lct{op=#:lt=l:ct=a:as=[as{vt=Abl}]}:as=[d{s=#:a=400:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=Abl}:as{vt=Abl}]}:as=[d{s=#:a=400:vt=nn}:d{s=#:a=800:vt=nn}]}",
            ":mc{op=m{op=#}}",
            ":mc{op=lct{op=#:lt=l:ct=a:as=[as{vt=Abl}]}:as=[A{a=l{id=#}:i=[c{s=#:v=0:si=s}]}]}",
            ":mc{op=m{op=#}}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[c{s=#:v=1:si=s}:l{id=#}]}",
            ":mc{op=m{op=#}}",
            ":mc{op=lct{op=#:lt=l:ct=a:as=[as{vt=Abl}]}:as=[d{s=#:a=400:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[c{s=#:v=2:si=s}:l{id=#}]}",
            ":mc{op=m{op=#}}",
            ":mc{op=lct{op=#:lt=l:ct=a:as=[as{vt=Abl}]}:as=[d{s=#:a=400:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=Abl}:as{vt=Abl}]}:as=[d{s=#:a=400:vt=nn}:A{a=l{id=#}:i=[c{s=#:v=1:si=s}]}]}",
            ":mc{op=m{op=#}}",
            ":mc{op=lct{op=#:lt=l:ct=a:as=[as{vt=Abl}]}:as=[d{s=#:a=804:vt=nn}]}",
            ":mc{op=m{op=#}}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[c{s=#:v=1:si=s}:l{id=#}]}",
            ":mc{op=m{op=#}}",
            ":mc{op=lct{op=#:lt=l:ct=a:as=[as{vt=Abl}]}:as=[d{s=#:a=400:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[c{s=#:v=2:si=s}:l{id=#}]}",
            ":mc{op=m{op=#}}]}"
        );
        let symbols = |given: i64, range: (i64, i64)| {
            let instance = fb_instance("uCase7", "FC_BOOL");
            let labels = vec![
                ("_lid/7/1", instance),
                ("_lid/8/1", fb_label("8", 1, "bTbl", "VAR_INPUT", 1, true)),
                ("_lid/8/2", fb_label("8", 2, "bCopy", "VAR_OUTPUT", 1, true)),
                ("_lid/8/3", fb_label("8", 3, "nSee1", "VAR_OUTPUT", 4, false)),
                ("_lid/8/4", fb_label("8", 4, "nSee2", "VAR_OUTPUT", 4, false)),
                ("_lid/9/1", fb_label("9", 1, "tBoolIn", "VAR_GLOBAL", given, true)),
                ("_lid/9/2", fb_label("9", 2, "tBoolOut", "VAR_GLOBAL", 1, true)),
            ];
            let arrays = [("_lid/8/1", (0, 3)), ("_lid/8/2", (0, 3)), ("_lid/9/1", range), ("_lid/9/2", (0, 3))]
                .map(|(key, range)| (key, vec![range]))
                .into();
            Symbols::for_test(labels, arrays, &["9"]).with_fb("FC_BOOL", "8")
        };
        let run = |macro_type: bool, expected: &[u16]| {
            let row = json!([4, [], null]);
            let array = json!([1, [[0, 3]], null]);
            let aggregates = json!({"structures": {}, "declarations": {
                "_lid/8/1": array, "_lid/8/2": array, "_lid/8/3": row, "_lid/8/4": row, "_lid/9/1": array, "_lid/9/2": array}});
            let mut doc = fb_trial(&symbols(1, (0, 3)), (caller, called), ("FC_BOOL", text, body), aggregates, macro_type).unwrap();
            doc["labels"]["declarations"] = json!({"_lid/9/1": [1, [[0, 3]]], "_lid/9/2": [1, [[0, 3]]]});
            doc["label_device_aliases"] = json!({"_lid/9/1": ["M", 800], "_lid/9/2": ["M", 803]});
            expect(doc, 812, expected);
        };
        run(true, &[1, 1]);
        // The subroutine type copies the arrays before and after the body.
        run(false, &[2, 2]);
        // An INT array, and arrays of BOOL with another first index or another length.
        for (given, range) in [(4, (0, 3)), (1, (1, 3)), (1, (0, 4)), (1, (0, 2))] {
            let error = fb_trial(&symbols(given, range), (caller, called), ("FC_BOOL", text, body), json!(null), true).unwrap_err();
            assert!(error.contains("array shape"), "{given} {range:?}: {error}");
        }
    }

    /// The converted rows are those GX Works3 saved for this text. Its CPU simulator shows 4 and 3.
    #[test]
    fn a_for_left_by_exit_runs_from_the_saved_rows() {
        use crate::symbols::Symbols;
        let source = "nCnt := 0;\nFOR nIx := 0 TO 9 BY 1 DO nCnt := nCnt + 1; IF nIx = 3 THEN EXIT; END_IF; END_FOR;\nD2050 := nCnt; D2051 := nIx;";
        let saved = concat!(
            "V1:50:1:4:2:1:2:3:3:8:5:3:3:8:7:7:8:3:8:7:6:8:3:6:1:6:7:7:8:3:8:4:6:8:3:6:1:6:6:6:7:8:1:2:3:8:1:3",
            ":8:1:1:3:1:BOOL:NO:A:SM:MOV:K_1:_lid/7/2:StFor:MOV:K_1:_lid/7/1:StForBy:StAddOp:_lid/7/1:K_1:_lid/7/1",
            ":StForTo:StLeOp:_lid/7/1:K_1:_iid/1:A:_iid/1:StForDo:StAddOp:_lid/7/2:K_1:_lid/7/2:StIf:StEqOp:_lid/7/1:K_1",
            ":_iid/1:A:_iid/1:StThen:StExit:StEndIf:StEndFor:A:SM:MOV:_lid/7/2:D:MOV:_lid/7/1:D:1:END",
            ":ms{el=[ma{k=@BE/DEF_TEMP:ps=[p{k=ID:v=#}:p{k=TYPE:v=#}:p{k=ALLLOC:v=#}]}",
            ":mc{op=lct{op=#:lt=l:ct=a:as=[as{vt=Abl}]}:as=[d{s=#:a=400:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[c{s=#:v=0:si=s}:l{id=#}]}:mc{op=m{op=#}}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[c{s=#:v=0:si=s}:l{id=#}]}:mc{op=m{op=#}}",
            ":mc{op=m{op=#:as=[as{vt=A16s}:as{vt=A16s}:as{vt=A16s}]}:as=[l{id=#}:c{s=#:v=1:si=s}:l{id=#}]}:mc{op=m{op=#}}",
            ":mc{op=m{op=#:as=[as{vt=A16s}:as{vt=A16s}:as{vt=Abl}]}:as=[l{id=#}:c{s=#:v=9:si=s}:tl{id=#}]}",
            ":mc{op=lct{op=#:lt=l:ct=a:as=[as{vt=Abl}]}:as=[tl{id=#}]}:mc{op=m{op=#}}",
            ":mc{op=m{op=#:as=[as{vt=A16s}:as{vt=A16s}:as{vt=A16s}]}:as=[l{id=#}:c{s=#:v=1:si=s}:l{id=#}]}:mc{op=m{op=#}}",
            ":mc{op=m{op=#:as=[as{vt=A16s}:as{vt=A16s}:as{vt=Abl}]}:as=[l{id=#}:c{s=#:v=3:si=s}:tl{id=#}]}",
            ":mc{op=lct{op=#:lt=l:ct=a:as=[as{vt=Abl}]}:as=[tl{id=#}]}:mc{op=m{op=#}}:mc{op=m{op=#}}:mc{op=m{op=#}}",
            ":mc{op=m{op=#}}:mc{op=lct{op=#:lt=l:ct=a:as=[as{vt=Abl}]}:as=[d{s=#:a=400:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[l{id=#}:d{s=#:a=2050:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[l{id=#}:d{s=#:a=2051:vt=nn}]}:ma{k=@BE/FREE_TEMP:ps=[p{k=ID:v=#}]}",
            ":mc{op=cl{op=#:ct=a}}]}"
        );
        let locals = vec![saved_local(1, "nIx", 4), saved_local(2, "nCnt", 4)];
        let symbols = Symbols::for_test(locals, vec![], &[]);
        let read = |source: &str, saved: &str| {
            let entries = crate::mil::mil_entries(saved).unwrap();
            super::worksheet_entries("P", source, entries, "7", Some(&symbols), None)
        };
        expect_words(read(source, saved).unwrap(), 2050, &[4, 3]);
        // The text and the saved rows must both have the EXIT.
        let error = read(&source.replace("EXIT;", ";"), saved).unwrap_err();
        assert!(error.contains("StEndIf"), "{error}");
        let error = read(source, &saved.replace("StExit", "StElse")).unwrap_err();
        assert!(error.contains("StExit"), "{error}");
    }

    /// The converted rows are those GX Works3 saved for this text. Its CPU simulator shows 1 and 1.
    #[test]
    fn a_return_under_sm400_leaves_the_pou_from_the_saved_rows() {
        let source = "D3600 := 1; D3601 := 1;\nIF SM400 THEN\nRETURN;\nEND_IF;\nD3601 := 2;";
        let saved = concat!(
            "V1:20:1:2:3:3:1:3:3:1:4:1:2:6:8:7:1:2:3:3:1:3:A:SM:MOV:K_1:D:MOV:K_1:D:StIf:A:SM:StThen:StReturn:StEndIf:A:SM:MOV:K_1:D:END",
            ":ms{el=[mc{op=lct{op=#:lt=l:ct=a:as=[as{vt=Abl}]}:as=[d{s=#:a=400:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[c{s=#:v=1:si=s}:d{s=#:a=3600:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[c{s=#:v=1:si=s}:d{s=#:a=3601:vt=nn}]}:mc{op=m{op=#}}",
            ":mc{op=lct{op=#:lt=l:ct=a:as=[as{vt=Abl}]}:as=[d{s=#:a=400:vt=nn}]}:mc{op=m{op=#}}:mc{op=m{op=#}}:mc{op=m{op=#}}",
            ":mc{op=lct{op=#:lt=l:ct=a:as=[as{vt=Abl}]}:as=[d{s=#:a=400:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[c{s=#:v=2:si=s}:d{s=#:a=3601:vt=nn}]}:mc{op=cl{op=#:ct=a}}]}"
        );
        let read = |source: &str, saved: &str| {
            super::worksheet_entries("P", source, crate::mil::mil_entries(saved).unwrap(), "7", None, None)
        };
        let body = read(source, saved).unwrap();
        expect_words(body.clone(), 3600, &[1, 1]);
        // The text and the saved rows must have the same condition and the same RETURN.
        for (from, to) in [("SM400", "SM401"), ("SM400", "M400"), ("RETURN;", "EXIT;"), ("RETURN;", ";")] {
            assert!(read(&source.replace(from, to), saved).is_err(), "{to}");
        }
        assert!(read(source, &saved.replace("StReturn", "StRepeat")).unwrap_err().contains("StReturn"));
        // Whether the other sheets of the block run after a RETURN is not known for ST.
        let mut doc = trial(body);
        let other = serde_json::json!(["P", "ST2"]);
        for list in ["/plan/sheets", "/st"] {
            let list = doc.pointer_mut(list).unwrap().as_array_mut().unwrap();
            let mut sheet = list[0].clone();
            sheet["key"] = other.clone();
            list.push(sheet);
        }
        let error = gx3sim_engine::Engine::new(&crate::decode(&doc).unwrap()).err().unwrap();
        assert!(error.contains("return_destination_unresolved"), "{error}");
    }

    /// The rows are put together from those GX Works3 saves for a RETURN in an IF; this text was not converted by GX Works3.
    #[test]
    fn a_return_without_a_block_leaves_the_pou() {
        let source = "D10 := 1; RETURN; D10 := 2;";
        let saved = concat!(
            "V1:10:1:2:3:3:1:8:3:3:1:3:A:SM:MOV:K_1:D:StReturn:MOV:K_1:D:END:ms{el=[mc{op=lct{op=#:lt=l:ct=a:as=[as{vt=Abl}]}:as=[d{s=#:a=400:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[c{s=#:v=1:si=s}:d{s=#:a=10:vt=nn}]}:mc{op=m{op=#}}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[c{s=#:v=2:si=s}:d{s=#:a=10:vt=nn}]}:mc{op=cl{op=#:ct=a}}]}"
        );
        let entries = crate::mil::mil_entries(saved).unwrap();
        expect_words(super::worksheet_entries("P", source, entries, "7", None, None).unwrap(), 10, &[1]);
    }

    /// The three rows are those GX Works3 saved for this text. Its CPU simulator shows -32768 twice.
    #[test]
    fn a_negated_int_is_written_to_the_target_from_the_saved_rows() {
        use crate::symbols::Symbols;
        let source = "nMin := -32768; D2028 := -nMin; D2029 := -(nMin);";
        let saved = concat!(
            "V1:12:1:2:3:3:8:7:8:1:7:8:1:3:A:SM:MOV:K_1:_lid/7/1:StNotOp:_lid/7/1:D:StNotOp:_lid/7/1:D:END",
            ":ms{el=[mc{op=lct{op=#:lt=l:ct=a:as=[as{vt=Abl}]}:as=[d{s=#:a=400:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[c{s=#:v=-32768:si=s}:l{id=#}]}",
            ":mc{op=m{op=#:as=[as{vt=A16s}:as{vt=A16s}]}:as=[l{id=#}:d{s=#:a=2028:vt=nn}]}",
            ":mc{op=m{op=#:as=[as{vt=A16s}:as{vt=A16s}]}:as=[l{id=#}:d{s=#:a=2029:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a}}]}"
        );
        let symbols = Symbols::for_test(vec![saved_local(1, "nMin", 4)], vec![], &[]);
        let read = |saved: &str| {
            let entries = crate::mil::mil_entries(saved).unwrap();
            super::worksheet_entries("P", source, entries, "7", Some(&symbols), None)
        };
        expect_words(read(saved).unwrap(), 2028, &[0x8000, 0x8000]);
        let five = saved.replace("v=-32768", "v=5");
        assert!(read(&five).is_err());
    }

    /// The row is the one GX Works3 saved for this text. Its CPU simulator shows -5.
    #[test]
    fn a_minus_before_a_constant_in_parentheses_is_saved_as_the_constant() {
        let saved = concat!(
            "V1:6:1:2:3:3:1:3:A:SM:MOV:K_1:D:END:ms{el=[mc{op=lct{op=#:lt=l:ct=a:as=[as{vt=Abl}]}:as=[d{s=#:a=400:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[c{s=#:v=-5:si=s}:d{s=#:a=3808:vt=nn}]}:mc{op=cl{op=#:ct=a}}]}"
        );
        let read = |source: &str| {
            super::worksheet_entries("P", source, crate::mil::mil_entries(saved).unwrap(), "7", None, None)
        };
        expect_words(read("D3808 := -(5);").unwrap(), 3808, &[0xFFFB]);
        for other in ["D3808 := -(6);", "D3808 := (5);", "D3808 := -();", "D3808 := -(5;"] {
            assert!(read(other).is_err(), "{other}");
        }
    }

    /// The rows are put together from those GX Works3 saves for a negated label, with devices for the arrays there.
    /// Its CPU simulator shows -2147483648 for the DINT, and a zero without a sign for the REAL.
    #[test]
    fn a_negated_dint_or_real_is_written_to_the_target() {
        use crate::symbols::Symbols;
        for (type_id, value, constant, code, signed, (text, view), expected) in [
            (5, "5", "K_2:v=5", "A32", "A32s", ("D10:D", "d"), vec![0xFFFB, 0xFFFF]),
            (5, "-2147483648", "K_2:v=-2147483648", "A32", "A32s", ("D10:D", "d"), vec![0, 0x8000]),
            (6, "1.5", "E_2n:v=3FC00000", "Ar32", "Ar32", ("D10:E", "r"), vec![0, 0xBFC0]),
            (6, "0.0", "E_2n:v=0", "Ar32", "Ar32", ("D10:E", "r"), vec![0, 0]),
            (7, "2.5", "E_4n:v=4004000000000000", "Ar64", "Ar64", ("D10:ED", "lr"), vec![0, 0, 0, 0xC004]),
        ] {
            let (kind, number) = constant.split_once(':').unwrap();
            let names = ["A", "SM", "MOV", kind, "_lid/7/1", "StNotOp", "_lid/7/1", "D", "END"];
            let lengths = names.map(|name| name.len().to_string()).join(":");
            let saved = format!(
                "V1:9:{lengths}:{}:ms{{el=[mc{{op=lct{{op=#:lt=l:ct=a:as=[as{{vt=Abl}}]}}:as=[d{{s=#:a=400:vt=nn}}]}}\
                 :mc{{op=cl{{op=#:ct=a:as=[as{{vt={code}}}:as{{vt={code}}}]}}:as=[c{{s=#:{number}:si=s}}:l{{id=#}}]}}\
                 :mc{{op=m{{op=#:as=[as{{vt={signed}}}:as{{vt={signed}}}]}}:as=[l{{id=#}}:d{{s=#:a=10:vt={view}}}]}}:mc{{op=cl{{op=#:ct=a}}}}]}}",
                names.join(":")
            );
            let symbols = Symbols::for_test(vec![saved_local(1, "xA", type_id)], vec![], &[]);
            let source = format!("xA := {value}; {text} := -xA;");
            let entries = crate::mil::mil_entries(&saved).unwrap();
            let body = super::worksheet_entries("P", &source, entries, "7", Some(&symbols), None).unwrap();
            expect_words(body, 10, &expected);
        }
    }

    /// The row is one GX Works3 saves for the current value of a timer, with another target.
    #[test]
    fn the_value_of_a_timer_device_is_read_from_the_saved_row() {
        let read = |source: &str, saved: &str| {
            let saved = format!(
                "V1:4:1:2:3:3:A:SM:MOV:END:ms{{el=[mc{{op=lct{{op=#:lt=l:ct=a:as=[as{{vt=Abl}}]}}:as=[d{{s=#:a=400:vt=nn}}]}}\
                 :mc{{op=cl{{op=#:ct=a:as=[as{{vt=A16}}:as{{vt=A16}}]}}:as=[{saved}:d{{s=D:a=10:vt=nn}}]}}:mc{{op=cl{{op=#:ct=a}}}}]}}"
            );
            super::worksheet_entries("P", source, crate::mil::mil_entries(&saved).unwrap(), "7", None, None)
        };
        expect_words(read("D10 := TN100;", "d{s=TN:a=100:vt=nn}").unwrap(), 10, &[0]);
        expect_words(read("D10 := CN0;", "d{s=CN:a=0:vt=nn}").unwrap(), 10, &[0]);
        for (source, saved) in [
            ("D10 := TN101;", "d{s=TN:a=100:vt=nn}"),
            ("D10 := CN100;", "d{s=TN:a=100:vt=nn}"),
            ("D10 := TS100;", "d{s=TS:a=100:vt=nn}"),
            ("D10 := TC100;", "d{s=TC:a=100:vt=nn}"),
        ] {
            assert!(read(source, saved).is_err(), "{source}");
        }
    }

    /// The rows are put together from those GX Works3 saves for `WHILE` and for a single bit after `UNTIL`; this text was
    /// not converted by GX Works3.
    #[test]
    fn a_while_runs_with_a_single_bit_as_its_condition() {
        use crate::symbols::Symbols;
        let source = "bRun := TRUE; nCnt := 0;\nWHILE bRun DO nCnt := nCnt + 1; IF nCnt = 3 THEN bRun := FALSE; END_IF; END_WHILE;\nD2050 := nCnt;";
        let saved = concat!(
            "V1:41:1:4:2:1:2:3:2:8:3:3:8:7:1:2:1:8:9:7:8:3:8:4:6:8:3:6:1:6:6:3:2:8:7:10:1:2:3:8:1:1:3:1:BOOL:NO:A:SM:MOV:SM:_lid/7/1:MOV:K_1:_lid/7/2",
            ":StWhile:A:SM:A:_lid/7/1:StWhileDo:StAddOp:_lid/7/2:K_1:_lid/7/2:StIf:StEqOp:_lid/7/2:K_1:_iid/1:A:_iid/1",
            ":StThen:MOV:SM:_lid/7/1:StEndIf:StEndWhile:A:SM:MOV:_lid/7/2:D:1:END",
            ":ms{el=[ma{k=@BE/DEF_TEMP:ps=[p{k=ID:v=#}:p{k=TYPE:v=#}:p{k=ALLLOC:v=#}]}",
            ":mc{op=lct{op=#:lt=l:ct=a:as=[as{vt=Abl}]}:as=[d{s=#:a=400:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=Abl}:as{vt=Abl}]}:as=[d{s=#:a=400:vt=nn}:l{id=#}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[c{s=#:v=0:si=s}:l{id=#}]}:mc{op=m{op=#}}",
            ":mc{op=lct{op=#:lt=l:ct=a:as=[as{vt=Abl}]}:as=[d{s=#:a=400:vt=nn}]}",
            ":mc{op=lct{op=#:lt=l:ct=a:as=[as{vt=Abl}]}:as=[l{id=#}]}:mc{op=m{op=#}}",
            ":mc{op=m{op=#:as=[as{vt=A16s}:as{vt=A16s}:as{vt=A16s}]}:as=[l{id=#}:c{s=#:v=1:si=s}:l{id=#}]}",
            ":mc{op=m{op=#}}",
            ":mc{op=m{op=#:as=[as{vt=A16s}:as{vt=A16s}:as{vt=Abl}]}:as=[l{id=#}:c{s=#:v=3:si=s}:tl{id=#}]}",
            ":mc{op=lct{op=#:lt=l:ct=a:as=[as{vt=Abl}]}:as=[tl{id=#}]}:mc{op=m{op=#}}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=Abl}:as{vt=Abl}]}:as=[d{s=#:a=401:vt=nn}:l{id=#}]}:mc{op=m{op=#}}",
            ":mc{op=m{op=#}}:mc{op=lct{op=#:lt=l:ct=a:as=[as{vt=Abl}]}:as=[d{s=#:a=400:vt=nn}]}",
            ":mc{op=cl{op=#:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[l{id=#}:d{s=#:a=2050:vt=nn}]}",
            ":ma{k=@BE/FREE_TEMP:ps=[p{k=ID:v=#}]}:mc{op=cl{op=#:ct=a}}]}"
        );
        let locals = vec![saved_local(1, "bRun", 1), saved_local(2, "nCnt", 4)];
        let symbols = Symbols::for_test(locals, vec![], &[]);
        let entries = crate::mil::mil_entries(saved).unwrap();
        expect_words(super::worksheet_entries("P", source, entries, "7", Some(&symbols), None).unwrap(), 2050, &[3]);
    }

    /// Parentheses around an argument do not change where its value is written. The body read from the source and the
    /// saved MIL runs in the engine.
    #[test]
    fn a_calculated_argument_runs_with_any_parentheses_around_it() {
        use crate::mil::MilEntry;
        use crate::symbols::{Declaration, Symbols};
        use gx3sim_engine::scan_boundary::{AccessUnit, DeviceRange, ScanRunner};
        use serde_json::json;
        let row = |row, name: &str, class: &str, type_id| Declaration {
            table: "F".into(),
            row,
            name: name.into(),
            class: class.into(),
            type_id,
            type_name: String::new(),
            target_table: None,
            array: false,
            external: false,
        };
        let code = |kind: &str, operation: &str, operands: &[&str], types: &[&str]| MilEntry::Instruction {
            position: 0,
            kind: kind.into(),
            operation: operation.into(),
            logic_type: if kind == "lct" { "l".into() } else { String::new() },
            condition: if kind == "m" { String::new() } else { "a".into() },
            operands: operands.iter().map(|o| (*o).into()).collect(),
            operand_types: types.iter().map(|t| (*t).into()).collect(),
        };
        let note = |key: &str| MilEntry::Annotation { position: 0, key: key.into(), parameters: vec![] };
        let temporary_note = |key: &str, rest: &[(&str, &str)]| MilEntry::Annotation {
            position: 0,
            key: key.into(),
            parameters: [("ID", "1")].iter().chain(rest).map(|(k, v)| ((*k).into(), (*v).into())).collect(),
        };
        let define = |kind| temporary_note("@BE/DEF_TEMP", &[("TYPE", kind), ("ALLLOC", "NO")]);
        let free = || temporary_note("@BE/FREE_TEMP", &[]);
        let numbered = |mut entries: Vec<MilEntry>| {
            for (at, entry) in entries.iter_mut().enumerate() {
                match entry {
                    MilEntry::Instruction { position, .. } | MilEntry::Annotation { position, .. } => *position = at + 1,
                }
            }
            entries
        };
        // `saved` replaces the span of the writer of the calculated argument.
        let run = |source: &str,
                   ports: &[(&'static str, i64, &str, &str, i64)],
                   entries: &[MilEntry],
                   words: &[(u32, i64)],
                   saved: Option<(usize, usize)>| {
            let declarations = ports.iter().map(|(id, at, name, class, kind)| (*id, row(*at, name, class, *kind))).collect();
            let symbols = Symbols::for_test(declarations, vec![], &[]);
            let mut body = super::worksheet_entries("p", source, numbered(entries.to_vec()), "P", Some(&symbols), None)?;
            if let Some((start, end)) = saved {
                let arguments = body["calls"]["calls"][0]["arguments"].as_array_mut().unwrap();
                let argument = arguments.iter_mut().find(|a| a["actual_source"] != json!([])).unwrap();
                argument["actual_source"][2] = json!(start);
                argument["actual_source"][3] = json!(end);
            }
            let key = ["P", "ST"];
            let doc = crate::decode(&json!({
                "format": "gx3reader.trial", "version": 2, "model_versions": [gx3sim_ir::st::BODY_VERSION],
                "source": {"name": "parentheses", "sha256": "0".repeat(64)},
                "trial": {
                    "initial": "zero", "control_system": false, "clock": [2026, 11, 26, 12, 0, 0, 4],
                    "indeterminate": "stop", "operation_error": "stop", "scans": 1, "scan_ms": 10,
                    "inputs": words.iter().map(|(at, value)| json!([format!("D{at}"), "A16", value])).collect::<Vec<_>>(),
                    "timed_inputs": []
                },
                "plan": {"sheets": [{"program_position": 1, "program_name": "P", "block_position": 0,
                    "block_name": "P", "key": key, "language": "ST"}],
                    "not_run": [], "other_languages": {}, "skipped_programs": []},
                "rows": [], "initial_state": {"words": [], "bits": [], "timers": []}, "st": [{"key": key, "body": body}],
                "labels": {"declarations": {}, "fb_tables": [], "member_locations": [], "member_at": []}
            }))
            .map_err(|error| error.to_string())?;
            let mut runner = ScanRunner::new(gx3sim_engine::Engine::new(&doc)?);
            let range = |area: &str, start, unit| DeviceRange { area: area.into(), start, points: 1, unit };
            let ranges = [range("D", 10, AccessUnit::Word), range("M", 10, AccessUnit::Bit)];
            let (_, values) = runner.scan_observed(&ranges).map_err(|error| error.to_string())?;
            Ok::<_, String>(values.into_iter().map(|value| value.unwrap()[0]).collect::<Vec<_>>())
        };
        let temporary = "tl{id=_iid/1}";
        for (open, close) in [("", ""), ("(", ")"), ("((", "))")] {
            // 1.5 + 2.5 as an integer.
            let source = format!("FLT2INT(TRUE, {open}D0:E + D2:E{close}, D10);");
            let entries = vec![
                define("REAL"),
                code("lct", "A", &["SM400"], &["Abl"]),
                code("m", "StAddOp", &["d{s=D:a=0:vt=r}", "d{s=D:a=2:vt=r}", temporary], &["Ar32", "Ar32", "Ar32"]),
                note("@FE/FUN_START"),
                code("cl", "MOV", &["SM400", "_lid/F/-2"], &["Abl", "Abl"]),
                code("cl", "MOV", &[temporary, "_lid/F/1"], &["Ar32", "Ar32"]),
                code("cl", "FUNCALL", &["e{id=_pouid/77}"], &["fun"]),
                code("lct", "A", &["SM400"], &["Abl"]),
                code("cl", "MOV", &["_lid/F/2", "D10"], &["A16", "A16"]),
                note("@FE/FUN_END"),
                free(),
            ];
            let ports = vec![
                ("_lid/F/-1", -1, "FLT2INT", "", 0),
                ("_lid/F/1", 1, "s", "VAR_INPUT", 217),
                ("_lid/F/2", 2, "d", "VAR_OUTPUT", 220),
            ];
            let words = [(0, 0), (1, 0x3FC0), (2, 0), (3, 0x4020)];
            assert_eq!(run(&source, &ports, &entries, &words, None).as_deref(), Ok(&[4, 0][..]), "{source}");
            // gx3sim up to v0.3.0 exported the span with its parentheses. No other span is the value.
            let whole = (14, 14 + "D0:E + D2:E".len() + 2 * open.len());
            assert_eq!(run(&source, &ports, &entries, &words, Some(whole)).as_deref(), Ok(&[4, 0][..]), "{source}");
            let error = run(&source, &ports, &entries, &words, Some((whole.0, whole.1 + 1))).unwrap_err();
            assert!(error.contains("ST conversion input binding differs"), "{error}");

            let source = format!("SET({open}D0 > D1{close}, M10);");
            let entries = vec![
                define("BOOL"),
                code("lct", "A", &["SM400"], &["Abl"]),
                code("m", "StGtOp", &["D0", "D1", temporary], &["A16s", "A16s", "Abl"]),
                note("@FE/FUN_START"),
                code("cl", "MOV", &[temporary, "_lid/F/-2"], &["Abl", "Abl"]),
                code("cl", "FUNCALL", &["e{id=_pouid/77}"], &["fun"]),
                code("lct", "A", &["SM400"], &["Abl"]),
                code("cl", "MOV", &["_lid/F/1", "M10"], &["Abl", "Abl"]),
                note("@FE/FUN_END"),
                free(),
            ];
            let ports = vec![
                ("_lid/F/-1", -1, "SET", "", 0),
                ("_lid/F/1", 1, "d", "VAR_OUTPUT", 1),
            ];
            assert_eq!(run(&source, &ports, &entries, &[(0, 3), (1, 2)], None).as_deref(), Ok(&[0, 1][..]), "{source}");
        }
    }

    #[test]
    fn distinguishes_subtraction_from_signed_real_literals() {
        for (text, operand, rest) in [
            ("CalcTime-1", "CalcTime", "-1"),
            ("E-32768,temp", "E-32768", ",temp"),
            ("E1.25E-3;", "E1.25E-3", ";"),
            ("-2.5e+1;", "-2.5e+1", ";"),
            ("DINT#-2147483648)", "DINT#-2147483648", ")"),
        ] {
            let mut source = Source {
                rest: text,
                offset: 0,
            };
            assert_eq!(source.operand().unwrap().raw, operand);
            assert_eq!(source.rest, rest);
        }
    }

    #[test]
    fn validates_typed_st_literals_against_saved_mil() {
        for (source, operand, code, value) in [
            ("DINT#-2147483648", "c{s=K_2:v=-2147483648:si=s}", "A32", "-2147483648"),
            ("DWORD#16#FFFFFFFF", "c{s=H_2:v=4294967295:si=u}", "A32", "4294967295"),
            ("16#FFF0", "c{s=H_1:v=-16:si=s}", "A16", "FFF0"),
            ("H100", "c{s=H_1:v=256:si=u}", "A16", "100"),
            ("h0F", "c{s=H_1:v=15:si=u}", "A16u", "0F"),
            ("H12345", "c{s=H_2:v=74565:si=u}", "A32", "74565"),
            ("16#FFF0", "c{s=H_1:v=65520:si=u}", "A16", "FFF0"),
            ("T#1s500ms", "c{s=K_2:v=1500:si=s}", "A32", "1500"),
            ("\"温度\"", "c{s=String:v=温度}", "Asd", "温度"),
        ] {
            let span = super::Span::new(0, source);
            assert_eq!(span.constant(operand, code).unwrap()["value"], value);
            assert!(span.constant("c{s=K_2:v=1:si=s}", code).is_err());
        }
    }

    #[cfg(gx3sim_private_regressions)]
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../private-regressions/gx3sim-reader/st-1.rs"));

    #[test]
    fn keeps_st_input_and_output_port_directions() {
        let source = "積算器(入力 := D10, 出力 => 計測値); D11 := 計測値;";
        let statements = call_sheet(source).unwrap();
        assert!(matches!(
            statements.as_slice(),
            [CallSheetStatement::Call { name: "積算器", args },
             CallSheetStatement::Move { target: "D11", source: "計測値" }]
            if matches!(args.as_slice(),
                [CallArgument::Named { formal: "入力", output: false, value: "D10" },
                 CallArgument::Named { formal: "出力", output: true, value: "計測値" }])
        ));
    }

    #[test]
    fn compares_bool_contact_chain_and_target_to_source() {
        let source = "M3 := M0 & M1 & M2;";
        let mil = concat!(
            "V1:0:ms{el=[mc{op=lct{op=A:lt=l:ct=a:as=[as{vt=Abl}]}:as=[SM400]}:",
            "mc{op=lct{op=A:lt=l:ct=a:as=[as{vt=Abl}]}:as=[M0]}:",
            "mc{op=lct{op=A:lt=a:ct=a:as=[as{vt=Abl}]}:as=[M1]}:",
            "mc{op=lct{op=A:lt=a:ct=a:as=[as{vt=Abl}]}:as=[M2]}:",
            "mc{op=cl{op=OUT:ct=a:as=[as{vt=Abl}]}:as=[M3]}]}"
        );
        let body = worksheet("contacts", source, mil, "", None).unwrap();
        assert_eq!(body["operators"]["assignments"][0]["operation"], "OUT");
        assert!(worksheet("contacts", &source.replace("M1", "M4"), mil, "", None).is_err());
        assert!(worksheet(
            "contacts",
            source,
            &mil.replace("as=[M3]", "as=[M7]"),
            "",
            None
        )
        .is_err());
    }

    #[test]
    fn an_unmatched_statement_is_reported_with_its_line() {
        let source = "(* 転送 *)\r\nD3 := D0;\r\n\r\n  D4 := D1;\r\nD5 := D2;";
        let mov = |from: &str, to: &str| {
            format!(
                "mc{{op=lct{{op=A:lt=l:ct=a:as=[as{{vt=Abl}}]}}:as=[SM400]}}:\
                 mc{{op=cl{{op=MOV:ct=a:as=[as{{vt=A16}}:as{{vt=A16}}]}}:as=[{from}:{to}]}}"
            )
        };
        let mil = |second: &str| {
            let moves = [mov("D0", "D3"), mov(second, "D4"), mov("D2", "D5")];
            format!("V1:0:ms{{el=[{}]}}", moves.join(":"))
        };
        let body = worksheet("moves", source, &mil("D1"), "", None).unwrap();
        let lines = body["lines"].as_array().unwrap();
        assert_eq!(lines.len(), 5);
        let start = body["statements"][1]["start"].as_i64().unwrap();
        assert!(lines[3].as_i64().unwrap() <= start && start < lines[4].as_i64().unwrap());
        let error = worksheet("moves", source, &mil("D9"), "", None).unwrap_err();
        assert!(error.starts_with("4行目「"), "{error}");
    }

    #[test]
    fn matches_parallel_contacts_before_serial_contacts() {
        let source = "M3 := M0 AND (M1 OR M2);";
        let mil = concat!(
            "V1:0:ms{el=[mc{op=lct{op=A:lt=l:ct=a:as=[as{vt=Abl}]}:as=[SM400]}:",
            "mc{op=lct{op=A:lt=l:ct=a:as=[as{vt=Abl}]}:as=[M1]}:",
            "mc{op=lct{op=A:lt=o:ct=a:as=[as{vt=Abl}]}:as=[M2]}:",
            "mc{op=lct{op=A:lt=a:ct=a:as=[as{vt=Abl}]}:as=[M0]}:",
            "mc{op=cl{op=OUT:ct=a:as=[as{vt=Abl}]}:as=[M3]}]}"
        );
        let body = worksheet("contacts", source, mil, "", None).unwrap();
        assert_eq!(body["operators"]["operators"][0]["operation"], "AND_CONTACTS");
        assert_eq!(body["operators"]["operators"][1]["operation"], "OR_CONTACTS");
        assert!(worksheet("contacts", source, &mil.replace("lt=o", "lt=a"), "", None).is_err());
    }

    #[test]
    fn simple_assignment_accepts_dint_and_int_arithmetic() {
        for (ty, vt, suffix) in [("A32s", "d", ":D"), ("A16s", "nn", "")] {
            for (symbol, operation) in [("+", "StAddOp"), ("-", "StSubOp"), ("*", "StMulOp"), ("/", "StDivOp")] {
                let source = format!("D300{suffix} := D100{suffix} {symbol} D200{suffix};");
                let mil = format!(
                    concat!(
                        "V1:0:ms{{el=[mc{{op=lct{{op=A:lt=l:ct=a:as=[as{{vt=Abl}}]}}:as=[SM400]}}:",
                        "mc{{op=m{{op={op}:as=[as{{vt={ty}}}:as{{vt={ty}}}:as{{vt={ty}}}]}}:",
                        "as=[d{{s=D:a=100:vt={vt}}}:d{{s=D:a=200:vt={vt}}}:d{{s=D:a=300:vt={vt}}}]}}]}}"
                    ),
                    op = operation, ty = ty, vt = vt
                );
                let result = worksheet("calc", &source, &mil, "", None).unwrap();
                assert_eq!(result["operators"]["assignments"][0]["status"], "fused", "{ty} {symbol}");
            }
        }
    }

    #[test]
    fn elsif_contact_condition_enables_its_block() {
        let source = "IF M0 THEN D0 := D1; ELSIF NOT M1 THEN D0 := D2; ELSIF M2 AND M3 THEN D0 := D3; END_IF;";
        let load = |op: &str, device: &str, lt: &str| {
            format!("mc{{op=lct{{op={op}:lt={lt}:ct=a:as=[as{{vt=Abl}}]}}:as=[{device}]}}")
        };
        let mov = |from: &str| {
            format!("mc{{op=cl{{op=MOV:ct=a:as=[as{{vt=A16}}:as{{vt=A16}}]}}:as=[{from}:D0]}}")
        };
        let marker = |name: &str| format!("mc{{op=m{{op={name}}}}}");
        let entries = [
            marker("StIf"),
            load("A", "SM400", "l"),
            load("A", "M0", "l"),
            marker("StThen"),
            mov("D1"),
            marker("StElsIf"),
            load("B", "M1", "l"),
            marker("StThen"),
            mov("D2"),
            marker("StElsIf"),
            load("A", "M2", "l"),
            load("A", "M3", "a"),
            marker("StThen"),
            mov("D3"),
            marker("StEndIf"),
        ]
        .join(":");
        let mil = format!("V1:0:ms{{el=[{entries}]}}");
        worksheet("branches", source, &mil, "", None).unwrap();
    }

    /// Contacts as `A M0 l`, and `ORB` or `ANB`, bound to the condition of `M9 := ...;`.
    fn contacts(condition: &str, saved: &str) -> std::result::Result<serde_json::Value, String> {
        let contact = |text: &str| {
            let parts: Vec<_> = text.split(' ').collect();
            let entry = |kind: &str, op: &str, logic: &str, ty: &str, operands: &str| {
                let types = vec![format!("as{{vt={ty}}}"); operands.split(':').count()].join(":");
                format!("mc{{op={kind}{{op={op}{logic}:ct=a:as=[{types}]}}:as=[{operands}]}}")
            };
            match parts.as_slice() {
                [op, operands, logic] => {
                    let ty = if matches!(*op, "A" | "B") { "Abl" } else { "A16s" };
                    entry("lct", op, &format!(":lt={logic}"), ty, &operands.replace(',', ":"))
                }
                [op, target] => entry("cl", op, "", "Abl", target),
                _ => format!("mc{{op=sct{{op={text}:ct=a}}}}"),
            }
        };
        let entries: Vec<_> = format!("A SM400 l;{saved};OUT M9").split(';').map(contact).collect();
        let mil = format!("V1:0:ms{{el=[{}]}}", entries.join(":"));
        worksheet("level2", &format!("M9 := {condition};"), &mil, "", None)
    }

    #[test]
    fn contacts_bind_in_any_saved_order() {
        for (condition, saved) in [
            ("NOT M0 AND D1 <> D2 AND D3 <> D2", "NE D3,D2 l;NE D1,D2 a;B M0 a"),
            ("D1 < D2 OR (D1 = D2 AND D3 < D4)", "EQ D1,D2 l;LT D3,D4 a;LT D1,D2 o"),
            ("D3 < D4 AND (D1 < D2 OR D5 = D6)", "EQ D5,D6 l;LT D1,D2 o;LT D3,D4 a"),
            ("M0 AND M1 OR M2 AND M3", "A M2 l;A M3 a;A M0 l;A M1 a;ORB"),
            ("(M0 OR M1) AND (M2 OR M3)", "A M0 l;A M1 o;A M2 l;A M3 o;ANB"),
            ("M0 AND (M1 AND M0)", "A M0 l;A M0 a;A M1 a"),
        ] {
            contacts(condition, saved).unwrap_or_else(|error| panic!("{condition}: {error}"));
        }
    }

    #[test]
    fn contacts_of_another_condition_do_not_bind() {
        for (condition, saved) in [
            ("M0 AND M1 AND M2", "A M0 l;A M1 a"),
            ("M0 AND M1", "A M0 l;A M1 a;A M2 a"),
            ("M0 AND M1", "A M0 l;A M1 o"),
            ("M0 AND NOT M1", "A M0 l;A M1 a"),
            ("M0 AND M1 AND M1", "A M0 l;A M0 a;A M1 a"),
            ("D1 < D2 AND M0", "LT D2,D1 l;A M0 a"),
            ("D1 < D2 AND M0", "LE D1,D2 l;A M0 a"),
            // (M0 OR M1) AND M2 is not M0 OR (M1 AND M2).
            ("M0 OR M1 AND M2", "A M0 l;A M1 o;A M2 a"),
            ("M0 OR M1", "A M0 l;A M1 l"),
            ("M0 OR M1", "A M0 l;ORB"),
        ] {
            assert!(contacts(condition, saved).is_err(), "{condition}: {saved}");
        }
    }

    #[test]
    fn terms_of_one_operator_bind_in_any_saved_grouping_but_each_only_once() {
        let source = "IF NOT M0 AND M1 AND (NOT M2 AND M3) THEN D0 := D1; END_IF;";
        let temp = |n: u32| format!("tl{{id=_iid/{n}}}");
        let note = |key: &str, rest: &str, n: u32| format!("ma{{k=@BE/{key}:ps=[p{{k=ID:v={n}}}{rest}]}}");
        let declared = ":p{k=TYPE:v=BOOL}:p{k=ALLLOC:v=NO}";
        let load = |device: &str| format!("mc{{op=lct{{op=A:lt=l:ct=a:as=[as{{vt=Abl}}]}}:as=[{device}]}}");
        let not = |from: &str, to: u32| {
            format!("mc{{op=m{{op=StNotOp:as=[as{{vt=Abl}}:as{{vt=Abl}}]}}:as=[{from}:{}]}}", temp(to))
        };
        let join = |op: &str, left: &str, right: &str, to: u32| {
            format!("mc{{op=cl{{op={op}:ct=a:as=[as{{vt=Abl}}:as{{vt=Abl}}:as{{vt=Abl}}]}}:as=[{left}:{right}:{}]}}", temp(to))
        };
        let marker = |name: &str| format!("mc{{op=m{{op={name}}}}}");
        let bind_source = |source: &str, steps: Vec<String>| {
            let mut entries: Vec<_> = (1..=4).map(|n| note("DEF_TEMP", declared, n)).collect();
            entries.extend([marker("StIf"), load("SM400")]);
            entries.extend(steps);
            entries.extend([
                load(&temp(4)),
                marker("StThen"),
                "mc{op=cl{op=MOV:ct=a:as=[as{vt=A16}:as{vt=A16}]}:as=[D1:D0]}".into(),
                marker("StEndIf"),
            ]);
            entries.extend((1..=4).map(|n| note("FREE_TEMP", "", n)));
            worksheet("chain", source, &format!("V1:0:ms{{el=[{}]}}", entries.join(":")), "", None)
        };
        let bind = |steps| bind_source(source, steps);
        let and = |left: &str, right: &str, to| join("BitAndOp", left, right, to);
        let (t1, t2, t3) = (temp(1), temp(2), temp(3));

        // (NOT M2 AND M1) AND (M3 AND NOT M0)
        let saved = vec![not("M2", 1), and(&t1, "M1", 2), not("M0", 1), and("M3", &t1, 3), and(&t2, &t3, 4)];
        let body = bind(saved.clone()).unwrap();
        let operators = body["operators"]["operators"].as_array().unwrap();
        let joined: Vec<_> = operators.iter().filter(|op| op["operator"] == "AND").collect();
        // The source keeps its own grouping, and its operators end with the last saved one.
        assert_eq!(joined.len(), 3);
        assert!(joined.iter().all(|op| op["position"] == joined[0]["position"]));

        let changed = |at: usize, step: String| {
            let mut steps = saved.clone();
            steps[at] = step;
            bind(steps)
        };
        // M1 twice and M3 never, another operator, a result that was overwritten, and a missing term.
        assert!(changed(3, and("M1", &t1, 3)).is_err());
        assert!(changed(3, join("BitOrOp", "M3", &t1, 3)).is_err());
        assert!(changed(3, and("M3", &t1, 2)).is_err());
        assert!(bind(vec![not("M2", 1), and(&t1, "M1", 2), and(&t2, "M3", 4)]).is_err());

        // A name may be read twice where the source has it twice, but a result never.
        let xor = |left: &str, right: &str, to| join("BitXorOp", left, right, to);
        let twice = "IF M0 XOR M0 XOR M1 THEN D0 := D1; END_IF;";
        bind_source(twice, vec![xor("M0", "M0", 1), xor(&t1, "M1", 4)]).unwrap();
        bind_source(twice, vec![xor("M0", "M1", 1), xor(&t1, "M0", 4)]).unwrap();
        assert!(bind_source(twice, vec![xor("M1", "M1", 1), xor(&t1, "M0", 4)]).is_err());
        assert!(bind_source(twice, vec![xor("M0", "M0", 1), xor(&t1, "M0", 4)]).is_err());
        assert!(bind_source(twice, vec![xor("M0", "M0", 1), xor(&t1, &t1, 4)]).is_err());
    }

    #[test]
    fn comparisons_bind_before_equality_and_a_negated_equality_is_saved_as_the_other_one() {
        let operation = |op: &str, ty: &str, left: &str, right: &str, to: &str| {
            format!("mc{{op=m{{op={op}:as=[as{{vt={ty}}}:as{{vt={ty}}}:as{{vt=Abl}}]}}:as=[{left}:{right}:{to}]}}")
        };
        let bind = |source: &str, steps: &[String]| {
            let mil = format!(
                "V1:0:ms{{el=[ma{{k=@BE/DEF_TEMP:ps=[p{{k=ID:v=1}}:p{{k=TYPE:v=BOOL}}:p{{k=ALLLOC:v=NO}}]}}:\
                 mc{{op=lct{{op=A:lt=l:ct=a:as=[as{{vt=Abl}}]}}:as=[SM400]}}:{}:\
                 ma{{k=@BE/FREE_TEMP:ps=[p{{k=ID:v=1}}]}}]}}",
                steps.join(":")
            );
            worksheet("compare", source, &mil, "", None)
        };
        let (d0, d1, t1) = ("d{s=D:a=0:vt=nn}", "d{s=D:a=1:vt=nn}", "tl{id=_iid/1}");

        // M0 = (D0 < D1), and not (M0 = D0) < D1.
        for (source, equality) in [("M3 := M0 = D0 < D1;", "StEqOp"), ("M3 := M0 <> D0 < D1;", "StNeOp")] {
            let steps = [operation("StLtOp", "A16s", d0, d1, t1), operation(equality, "Abl", "M0", t1, "M3")];
            let body = bind(source, &steps).unwrap();
            assert_eq!(body["operators"]["operators"].as_array().unwrap().len(), 2, "{source}");
        }

        let single = |op: &str| [operation(op, "A16s", d0, d1, "M3")];
        for (written, saved) in [("<>", "StEqOp"), ("=", "StNeOp")] {
            let source = format!("M3 := NOT (D0 {written} D1);");
            bind(&source, &single(saved)).unwrap();
            // The comparison as it is written, without the negation.
            assert!(bind(&source, &single(if saved == "StEqOp" { "StNeOp" } else { "StEqOp" })).is_err());
        }
        // Not seen in a saved project.
        assert!(bind("M3 := NOT (D0 < D1);", &single("StGeOp")).is_err());
    }

    #[test]
    fn a_negated_and_or_binds_as_written_or_opened_but_not_with_another_meaning() {
        let temp = |n: u32| format!("tl{{id=_iid/{n}}}");
        let note = |key: &str, rest: &str, n: u32| format!("ma{{k=@BE/{key}:ps=[p{{k=ID:v={n}}}{rest}]}}");
        let number = |n: u32| format!("d{{s=D:a={n}:vt=nn}}");
        let compare = |op: &str, with: u32, to: &str| {
            format!("mc{{op=m{{op={op}:as=[as{{vt=A16s}}:as{{vt=A16s}}:as{{vt=Abl}}]}}:as=[{}:{}:{to}]}}", number(0), number(with))
        };
        let not = |from: &str, to: &str| {
            format!("mc{{op=m{{op=StNotOp:as=[as{{vt=Abl}}:as{{vt=Abl}}]}}:as=[{from}:{to}]}}")
        };
        let join = |op: &str, left: &str, right: &str, to: &str| {
            format!("mc{{op=cl{{op={op}:ct=a:as=[as{{vt=Abl}}:as{{vt=Abl}}:as{{vt=Abl}}]}}:as=[{left}:{right}:{to}]}}")
        };
        let load = |device: &str| format!("mc{{op=lct{{op=A:lt=l:ct=a:as=[as{{vt=Abl}}]}}:as=[{device}]}}");
        let bind = |source: &str, steps: &[String]| {
            let mut entries: Vec<_> = (1..=3).map(|n| note("DEF_TEMP", ":p{k=TYPE:v=BOOL}:p{k=ALLLOC:v=NO}", n)).collect();
            entries.extend_from_slice(steps);
            let first = entries.iter().skip(3).position(|step| step.contains("op=StIf")).map_or(3, |at| at + 4);
            entries.insert(first, load("SM400"));
            entries.extend((1..=3).map(|n| note("FREE_TEMP", "", n)));
            worksheet("negated", source, &format!("V1:0:ms{{el=[{}]}}", entries.join(":")), "", None)
        };
        let shape = |body: serde_json::Value| -> Vec<String> {
            let operators = body["operators"]["operators"].as_array().unwrap().iter();
            let mut found: Vec<_> = operators.map(|op| op["operator"].as_str().unwrap().to_owned()).collect();
            found.sort();
            found
        };
        let (t1, t2, t3) = (temp(1), temp(2), temp(3));

        // The start of `vbEn := NOT (((n >= 6) AND (n < 8)) OR (n = 32));` as GX Works3 saved it, and as it saved the
        // same shape in an IF.
        let source = "M3 := NOT (((D0 >= D1) AND (D0 < D2)) OR (D0 = D3));";
        let opened = [
            compare("StLtOp", 1, &t1),
            compare("StGeOp", 2, &t2),
            join("BitOrOp", &t1, &t2, &t3),
            compare("StNeOp", 3, &t1),
            join("BitAndOp", &t3, &t1, "M3"),
        ];
        assert_eq!(shape(bind(source, &opened).unwrap()), ["<", "<>", ">=", "AND", "OR"]);
        let written = [
            compare("StGeOp", 1, &t1),
            compare("StLtOp", 2, &t2),
            join("BitAndOp", &t1, &t2, &t3),
            compare("StEqOp", 3, &t1),
            join("BitOrOp", &t3, &t1, &t2),
            not(&t2, "M3"),
        ];
        assert_eq!(shape(bind(source, &written).unwrap()), ["<", "=", ">=", "AND", "NOT", "OR"]);
        // One comparison or one join that was not turned round has another meaning.
        for (at, step) in [
            (0, compare("StGeOp", 1, &t1)),
            (1, compare("StGtOp", 2, &t2)),
            (2, join("BitAndOp", &t1, &t2, &t3)),
            (3, compare("StEqOp", 3, &t1)),
            (4, join("BitOrOp", &t3, &t1, "M3")),
        ] {
            let mut steps = opened.clone();
            steps[at] = step;
            assert!(bind(source, &steps).is_err(), "step {at}");
        }
        assert!(bind(source, &[&opened[..], &[not("M3", "M3")]].concat()).is_err());

        // The terms of an opened negation join those around it, in any order. Both forms start with the same step here.
        let around = "M3 := M0 AND NOT (M1 OR (D0 = D1) OR (D0 <> D1));";
        let steps = [
            compare("StNeOp", 1, &t1),
            compare("StEqOp", 1, &t2),
            join("BitAndOp", &t1, &t2, &t3),
            not("M1", &t1),
            join("BitAndOp", &t3, &t1, &t2),
            join("BitAndOp", "M0", &t2, "M3"),
        ];
        assert_eq!(shape(bind(around, &steps).unwrap()).iter().filter(|op| *op == "AND").count(), 3);

        // The opened left side has the comparison the right side starts with. As it is written, it still binds.
        let both = "M3 := NOT ((D0 < D1) OR M0) AND ((D0 >= D1) XOR M1);";
        let right_first = [
            compare("StGeOp", 1, &t1),
            join("BitXorOp", &t1, "M1", &t2),
            compare("StLtOp", 1, &t1),
            join("BitOrOp", &t1, "M0", &t3),
            not(&t3, &t1),
            join("BitAndOp", &t1, &t2, "M3"),
        ];
        assert_eq!(shape(bind(both, &right_first).unwrap()), ["<", ">=", "AND", "NOT", "OR", "XOR"]);

        // One negation opened and the other as it is written.
        let mixed = "M3 := NOT ((D0 < D1) OR M0) XOR NOT ((D0 < D2) OR M1);";
        let steps = [
            compare("StGeOp", 1, &t1),
            not("M0", &t2),
            join("BitAndOp", &t1, &t2, &t3),
            compare("StLtOp", 2, &t1),
            join("BitOrOp", &t1, "M1", &t2),
            not(&t2, &t1),
            join("BitXorOp", &t3, &t1, "M3"),
        ];
        assert_eq!(shape(bind(mixed, &steps).unwrap()), ["<", ">=", "AND", "NOT", "NOT", "OR", "XOR"]);

        // What a form that fails half-way has recorded is gone: calculated values, operators and references. The first
        // two steps fit both forms, and what is left is the same as for the source written opened.
        let sum = |with: u32, to: &str| {
            format!("mc{{op=m{{op=StAddOp:as=[as{{vt=A16s}}:as{{vt=A16s}}:as{{vt=A16s}}]}}:as=[{}:{}:{to}]}}", number(0), number(with))
        };
        let compared = |op: &str, left: &str, with: u32, to: &str| {
            format!("mc{{op=m{{op={op}:as=[as{{vt=A16s}}:as{{vt=A16s}}:as{{vt=Abl}}]}}:as=[{left}:{}:{to}]}}", number(with))
        };
        let calculated = |source: &str| {
            let (n4, n5) = (temp(4), temp(5));
            let mut entries: Vec<_> = (1..=5)
                .map(|n| note("DEF_TEMP", if n > 3 { ":p{k=TYPE:v=INT}:p{k=ALLLOC:v=NO}" } else { ":p{k=TYPE:v=BOOL}:p{k=ALLLOC:v=NO}" }, n))
                .collect();
            entries.extend([
                load("SM400"),
                sum(1, &n4),
                compared("StGeOp", &n4, 2, &t1),
                sum(2, &n5),
                compared("StGeOp", &n5, 3, &t2),
                join("BitAndOp", &t1, &t2, "M3"),
            ]);
            entries.extend((1..=5).map(|n| note("FREE_TEMP", "", n)));
            let mut references = Vec::new();
            let mil = format!("V1:0:ms{{el=[{}]}}", entries.join(":"));
            let body = super::worksheet_entries("negated", source, super::mil_entries(&mil).unwrap(), "", None, Some(&mut references)).unwrap();
            let operators = body["operators"]["operators"].as_array().unwrap().iter();
            let operators: Vec<_> = operators.map(|op| (op["operator"].clone(), op["position"].clone(), op["operand_types"].clone())).collect();
            (operators, references.len())
        };
        let (mut retried, seen) = calculated("M3 := NOT ((D0 + D1 < D2) OR (D0 + D2 < D3));");
        let (mut direct, wanted) = calculated("M3 := (D0 + D1 >= D2) AND (D0 + D2 >= D3);");
        for found in [&mut retried, &mut direct] {
            found.sort_by_key(|(_, position, _)| position.as_u64());
        }
        assert_eq!(retried, direct);
        assert_eq!(seen, wanted);

        // The same with calculated indexes. The two sources have the same offsets, so all that is recorded is the same.
        // Only the nodes of the negation are not in the opened source.
        let row = |row, name: &str, type_id, array| crate::symbols::Declaration {
            table: "G".into(),
            row,
            name: name.into(),
            class: "VAR_GLOBAL".into(),
            type_id,
            type_name: String::new(),
            target_table: None,
            array,
            external: false,
        };
        let symbols = crate::symbols::Symbols::for_test(
            vec![("_lid/G/3", row(3, "List", 4, true))],
            vec![("_lid/G/3", vec![(0, 10)])],
            &["G"],
        );
        let indexed = |source: &str| {
            let element = |index: &str| format!("A{{a=l{{id=_lid/G/3}}:i=[{index}]}}");
            let (n4, n5) = (temp(4), temp(5));
            let mut entries: Vec<_> = (1..=5)
                .map(|n| note("DEF_TEMP", if n > 3 { ":p{k=TYPE:v=INT}:p{k=ALLLOC:v=NO}" } else { ":p{k=TYPE:v=BOOL}:p{k=ALLLOC:v=NO}" }, n))
                .collect();
            entries.extend([
                load("SM400"),
                sum(1, &n4),
                compared("StGeOp", &element(&n4), 2, &t1),
                sum(2, &n5),
                compared("StGeOp", &element(&n5), 3, &t2),
                join("BitAndOp", &t1, &t2, "M3"),
            ]);
            entries.extend((1..=5).map(|n| note("FREE_TEMP", "", n)));
            let mil = super::mil_entries(&format!("V1:0:ms{{el=[{}]}}", entries.join(":"))).unwrap();
            let mut references = Vec::new();
            let body = super::worksheet_entries("indexed", source, mil, "G", Some(&symbols), Some(&mut references)).unwrap();
            let mut operators = body["operators"]["operators"].as_array().unwrap().clone();
            operators.sort_by_key(|op| op["position"].as_u64());
            let operators: Vec<_> = operators
                .iter()
                .map(|op| ["operator", "position", "operand_types", "operand_kinds"].map(|key| op[key].clone()))
                .collect();
            let recorded = ["labels", "devices", "members"].map(|key| body[key].clone());
            (operators, recorded, serde_json::to_value(&references).unwrap())
        };
        let retried = indexed("M3 := NOT ((List[D0 + D1]< D2) OR (List[D0 + D2]< D3));");
        let direct = indexed("M3 :=     ((List[D0 + D1]>=D2) AND(List[D0 + D2]>=D3));");
        assert_eq!(retried.0.len(), 5);
        assert_eq!(retried, direct);

        // `IF … AND NOT (Pending AND (Kind = 9)) AND …` as contacts.
        let contact = |op: &str, logic: &str, operands: &str, types: &str| {
            format!("mc{{op=lct{{op={op}:lt={logic}:ct=a:as=[{types}]}}:as=[{operands}]}}")
        };
        let (one, two) = ("as{vt=Abl}", "as{vt=A16s}:as{vt=A16s}");
        let marker = |name: &str| format!("mc{{op=m{{op={name}}}}}");
        let branch = |first: &str, second: &str, logic: &str| {
            bind(
                "IF M0 AND NOT (M1 AND (D0 = D1)) THEN D2 := D3; END_IF;",
                &[
                    marker("StIf"),
                    contact(first, "l", "M1", one),
                    contact(second, logic, &format!("{}:{}", number(0), number(1)), two),
                    contact("A", "a", "M0", one),
                    marker("StThen"),
                    format!("mc{{op=cl{{op=MOV:ct=a:as=[as{{vt=A16}}:as{{vt=A16}}]}}:as=[{}:{}]}}", number(3), number(2)),
                    marker("StEndIf"),
                ],
            )
        };
        assert_eq!(shape(branch("B", "NE", "o").unwrap()), ["<>", "AND", "NOT", "OR"]);
        assert!(branch("A", "NE", "o").is_err());
        assert!(branch("B", "EQ", "o").is_err());
        assert!(branch("B", "NE", "a").is_err());
    }

    #[test]
    fn a_real_constant_is_saved_with_seven_digits_and_may_leave_a_warning() {
        let bind = |source: &str, saved: &str, after: &str| {
            let mil = format!(
                "V1:0:ms{{el=[mc{{op=lct{{op=A:lt=l:ct=a:as=[as{{vt=Abl}}]}}:as=[SM400]}}:\
                 mc{{op=cl{{op=MOV:ct=a:as=[as{{vt=Ar32}}:as{{vt=Ar32}}]}}:as=[{saved}:d{{s=D:a=0:vt=r}}]}}:\
                 mc{{op=cl{{op=END:ct=a}}}}{after}]}}"
            );
            worksheet("real", source, &mil, "", None)
        };
        // As GX Works3 saved them (samples/iec-real.gx3 and a project with more digits).
        for (text, saved) in [
            ("16777217.0", "c{s=E_2n:v=4B800002}"),
            ("2.045871607", "c{s=E_2n:v=4002EF8D}"),
            ("1.5E3", "c{s=E_2e:v=44BB8000}"),
        ] {
            bind(&format!("D0:E := {text};"), saved, "").unwrap();
        }
        let source = "D0:E := 2.045871607;";
        assert!(bind(source, "c{s=E_2n:v=4002EF8E}", "").is_err());

        let warning = |code: &str, digits: &str| {
            format!(":ma{{k=@BE/ERROR:ps=[p{{k=CODE:v={code}}}:p{{k=TOKEN1:v={digits}}}:p{{k=TOKEN2:v=15}}]}}")
        };
        let saved = "c{s=E_2n:v=4002EF8D}";
        bind(source, saved, &warning("286140681", "7").repeat(2)).unwrap();
        for other in [warning("286140682", "7"), warning("286140681", "8"), ":mc{op=cl{op=END:ct=a}}".into()] {
            assert!(bind(source, saved, &other).is_err(), "{other}");
        }
    }

    #[test]
    fn validates_fused_real_assignment_against_its_saved_mil() {
        let source = "D21586:E := D21232:E*E60.0;";
        let mil = concat!(
            "V1:0:ms{el=[mc{op=lct{op=A:lt=l:ct=a:as=[as{vt=Abl}]}:as=[SM400]}:",
            "mc{op=m{op=StMulOp:as=[as{vt=Ar32}:as{vt=Ar32}:as{vt=Ar32}]}:",
            "as=[d{s=D:a=21232:vt=r}:c{s=E_2n:v=42700000}:d{s=D:a=21586:vt=r}]}]}"
        );
        let result = worksheet("回転数", source, mil, "", None).unwrap();
        assert_eq!(result["operators"]["assignments"][0]["status"], "fused");
        assert!(worksheet("回転数", &source.replace('*', "+"), mil, "", None).is_err());
        assert!(worksheet("回転数", &source.replace("E60.0", "E6.0"), mil, "", None).is_err());
    }
}
