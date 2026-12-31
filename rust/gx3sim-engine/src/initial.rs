//! Read-time initial values for scalar labels and instance members.
use crate::memory::{structure_member, Code, Scalar};
use crate::real::Real32;
use gx3sim_ir::{InitialLabels, LabelKey};
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

type LabelTable<T> = HashMap<String, HashMap<i64, T>>;
type KeyRef<'a> = (&'a str, i64);

// Separate the leaf declaration from the owner's assignment to that leaf.
// A recorded None under an owner suppresses fallback to the declaration.
#[derive(Default)]
struct InitialValue {
    declaration: Option<String>,
    owners: LabelTable<Option<String>>,
}

#[derive(Clone, Default)]
pub(crate) struct PreparedLabels {
    tables: Arc<LabelTable<InitialValue>>,
    constants: Arc<LabelTable<String>>,
}

fn entry<'a, T: Default>(tables: &'a mut LabelTable<T>, key: &LabelKey) -> &'a mut T {
    tables
        .entry(key.0.clone())
        .or_default()
        .entry(key.1)
        .or_default()
}

fn lookup<'a, T>(tables: &'a LabelTable<T>, key: KeyRef<'_>) -> Option<&'a T> {
    tables.get(key.0)?.get(&key.1)
}

impl PreparedLabels {
    pub(crate) fn new(labels: &InitialLabels) -> Self {
        let mut tables = LabelTable::<InitialValue>::default();
        for (leaf, text) in &labels.declarations {
            entry(&mut tables, leaf).declaration = Some(text.clone());
        }
        for ((owner, leaf), text) in &labels.individual {
            let value = entry(&mut tables, leaf);
            *entry(&mut value.owners, owner) = Some(text.clone());
        }
        for (owner, leaf) in labels.ambiguous.iter().chain(&labels.device_assigned) {
            let value = entry(&mut tables, leaf);
            *entry(&mut value.owners, owner) = None;
        }
        Self {
            tables: Arc::new(tables),
            constants: Arc::default(),
        }
    }

    /// A constant label has its declared value in every initial mode.
    pub(crate) fn with_constants(mut self, constants: &[(LabelKey, String)]) -> Self {
        let mut tables = LabelTable::default();
        for (leaf, text) in constants {
            *entry(&mut tables, leaf) = text.clone();
        }
        self.constants = Arc::new(tables);
        self
    }

    fn constant(&self, raw: &str, code: Code) -> Option<Scalar> {
        if self.constants.is_empty() {
            return None;
        }
        let leaf = scalar_label(raw)
            .or_else(|| instance_member(raw).map(|(_, leaf)| leaf))?;
        let text = lookup(&self.constants, leaf)?;
        if code == Code::Real32 {
            // GX Works3 rounds a REAL constant to seven digits.
            let value = gx3sim_ir::real_constant(&decimal_text(text.trim())?)?;
            return Some(Scalar::Float(Real32::new(f64::from(value)).ok()?));
        }
        parse_value(text, code)
    }

    pub(crate) fn resolve(&self, raw: &str, code: Code) -> Option<Scalar> {
        if let Some(value) = self.constant(raw, code) {
            return Some(value);
        }
        let (owner, leaf) = if raw.starts_with("I{") {
            if let Some(pair) = instance_member(raw) {
                pair
            } else {
                structure_member(raw)?;
                let mut labels = raw.match_indices("l{id=_lid/").filter_map(|(start, _)| {
                    let label = &raw[start..];
                    label_key(&label[..=label.find('}')?])
                });
                let owner = labels.next()?;
                (owner, labels.last()?)
            }
        } else {
            let key = scalar_label(raw)?;
            (key, key)
        };
        let value = lookup(&self.tables, leaf)?;
        let text = lookup(&value.owners, owner)
            .unwrap_or(&value.declaration)
            .as_deref()?;
        parse_value(text, code)
    }
}

/// The two-level scalar member whose outermost label is its owner.
pub(crate) fn instance_member(raw: &str) -> Option<(KeyRef<'_>, KeyRef<'_>)> {
    let inner = raw.strip_prefix("I{b=")?.strip_suffix('}')?;
    let (owner, leaf) = inner.split_once(":m=")?;
    Some((label_key(owner)?, label_key(leaf)?))
}

/// LD and ST name a scalar label without the `l{id=}` around it.
fn scalar_label(raw: &str) -> Option<KeyRef<'_>> {
    label_path(raw).or_else(|| label_key(raw))
}

fn label_key(raw: &str) -> Option<KeyRef<'_>> {
    label_path(raw.strip_prefix("l{id=")?.strip_suffix('}')?)
}

fn label_path(raw: &str) -> Option<KeyRef<'_>> {
    let path = raw.strip_prefix("_lid/")?;
    let (table, row) = path.split_once('/')?;
    let digits = row.strip_prefix('-').unwrap_or(row);
    if table.is_empty()
        || digits.is_empty()
        || !table
            .bytes()
            .chain(digits.bytes())
            .all(|c| c.is_ascii_digit())
    {
        return None;
    }
    Some((table, row.parse().ok()?))
}

fn parse_value(text: &str, code: Code) -> Option<Scalar> {
    // Python str.strip also treats these four ASCII control codes as whitespace.
    let text = text.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c));
    if code == Code::Bool {
        return match text.to_uppercase().as_str() {
            "TRUE" => Some(Scalar::Bool(true)),
            "FALSE" => Some(Scalar::Bool(false)),
            _ => None,
        };
    }
    let text = decimal_text(text)?;
    if code == Code::Real32 {
        return Some(Scalar::Float(Real32::new(text.parse::<f64>().ok()?).ok()?));
    }
    if code == Code::Real64 {
        let value = text.parse::<f64>().ok()?;
        return value.is_finite().then_some(Scalar::LongReal(value));
    }
    let negative = text.starts_with('-');
    let digits = text.strip_prefix(['-', '+']).unwrap_or(&text);
    if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    // Python int is unbounded before ld_value narrows it to the operand width.
    let mut value = digits.bytes().fold(0u32, |n, c| {
        n.wrapping_mul(10).wrapping_add(u32::from(c - b'0'))
    });
    if negative {
        value = value.wrapping_neg();
    }
    Some(Scalar::Int(match code {
        Code::Word | Code::Unsigned16 => i64::from(value as u16),
        Code::Signed16 => i64::from(value as i16),
        Code::Double | Code::Unsigned32 => i64::from(value),
        Code::Signed32 => i64::from(value as i32),
        Code::Text => return None,
        Code::Bool | Code::Real32 | Code::Real64 => unreachable!(),
    }))
}

/// Python int/float accept Unicode decimal digits and an underscore between digits.
fn decimal_text(text: &str) -> Option<Cow<'_, str>> {
    if text.is_ascii() && !text.contains('_') {
        return Some(Cow::Borrowed(text));
    }
    let mut ascii = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '_' {
            if !ascii.as_bytes().last()?.is_ascii_digit() || decimal_digit(*chars.peek()?).is_none()
            {
                return None;
            }
        } else if c.is_ascii() {
            ascii.push(c);
        } else {
            ascii.push(char::from(b'0' + decimal_digit(c)?));
        }
    }
    Some(Cow::Owned(ascii))
}

fn decimal_digit(c: char) -> Option<u8> {
    // Unicode 13 Decimal_Number blocks (unicodedata.decimal in the Python reference).
    const ZEROES: &[u32] = &[
        0x30, 0x660, 0x6f0, 0x7c0, 0x966, 0x9e6, 0xa66, 0xae6, 0xb66, 0xbe6, 0xc66, 0xce6, 0xd66,
        0xde6, 0xe50, 0xed0, 0xf20, 0x1040, 0x1090, 0x17e0, 0x1810, 0x1946, 0x19d0, 0x1a80, 0x1a90,
        0x1b50, 0x1bb0, 0x1c40, 0x1c50, 0xa620, 0xa8d0, 0xa900, 0xa9d0, 0xa9f0, 0xaa50, 0xabf0,
        0xff10, 0x104a0, 0x10d30, 0x11066, 0x110f0, 0x11136, 0x111d0, 0x112f0, 0x11450, 0x114d0,
        0x11650, 0x116c0, 0x11730, 0x118e0, 0x11950, 0x11c50, 0x11d50, 0x11da0, 0x16a60, 0x16b50,
        0x1d7ce, 0x1d7d8, 0x1d7e2, 0x1d7ec, 0x1d7f6, 0x1e140, 0x1e2f0, 0x1e950, 0x1fbf0,
    ];
    let n = u32::from(c);
    let index = ZEROES.partition_point(|&zero| zero <= n).checked_sub(1)?;
    let digit = n - ZEROES[index];
    (digit < 10).then_some(digit as u8)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key(row: i64) -> LabelKey {
        ("01".into(), row)
    }

    #[test]
    fn member_values_and_fallback_are_scoped_to_the_owner_and_leaf() {
        let leaf = ("22".to_owned(), -3);
        let labels = PreparedLabels::new(&InitialLabels {
            declarations: vec![(leaf.clone(), "15".into()), (key(6), "37".into())],
            individual: vec![
                ((key(1), leaf.clone()), "41".into()),
                ((key(2), leaf.clone()), "invalid".into()),
                ((key(4), leaf.clone()), "50".into()),
                ((leaf.clone(), leaf.clone()), "45".into()),
            ],
            ambiguous: vec![(key(3), leaf.clone())],
            device_assigned: vec![(key(4), leaf)],
        });
        for (owner, expected) in [
            (1, Some(41)),
            (2, None),
            (3, None),
            (4, None),
            (6, Some(15)),
        ] {
            let member = format!("I{{b=l{{id=_lid/01/0{owner}}}:m=l{{id=_lid/22/-03}}}}");
            assert_eq!(
                labels.resolve(&member, Code::Word),
                expected.map(Scalar::Int)
            );
        }
        assert_eq!(
            labels.resolve("l{id=_lid/22/-3}", Code::Word),
            Some(Scalar::Int(45))
        );
        let nested = "I{b=I{b=l{id=_lid/01/1}:m=pl{id=_lid/30/4}}:m=pl{id=_lid/22/-3}}";
        assert_eq!(labels.resolve(nested, Code::Word), Some(Scalar::Int(41)));
        for raw in [
            "I{b=l{id=_lid/01/1}:m=pl{id=-3}}",
            "I{b=_lid/01/1:m=l{id=_lid/22/-3}}",
            "I{b=l{id=_lid/01/1}:m=I{b=l{id=_lid/01/1}:m=l{id=_lid/22/-3}}}",
            "I{b=l{id=_lid/01/1}:m=l{id=_lid/22/-3}:t=member}",
        ] {
            assert!(instance_member(raw).is_none());
            assert_eq!(labels.resolve(raw, Code::Word), None);
        }
    }

    #[test]
    fn direct_scalar_uses_applicable_individual_then_declaration() {
        let labels = PreparedLabels::new(&InitialLabels {
            declarations: (1..=6).map(|row| (key(row), "70".into())).collect(),
            individual: vec![
                ((key(1), key(1)), "42".into()),
                ((key(2), key(2)), "bad".into()),
                ((key(3), key(6)), "23".into()),
            ],
            ambiguous: vec![(key(3), key(3))],
            device_assigned: vec![(key(4), key(4)), (key(3), key(5))],
        });
        for (row, value) in [
            ("01", Some(42)),
            ("2", None),
            ("3", None),
            ("4", None),
            ("5", Some(70)),
            ("6", Some(70)),
            ("7", None),
        ] {
            for raw in [format!("l{{id=_lid/01/{row}}}"), format!("_lid/01/{row}")] {
                assert_eq!(labels.resolve(&raw, Code::Word), value.map(Scalar::Int), "{raw}");
            }
        }
        for raw in [
            "_lid/1/1",
            "_lid/01/+1",
            "l{id=_lid/1/1}",
            "l{id=_lid/01/+1}",
            "A{a=l{id=_lid/01/1}:i=[0]}",
        ] {
            assert_eq!(labels.resolve(raw, Code::Word), None);
        }
    }

    #[test]
    fn constants_apply_to_every_way_of_naming_the_label() {
        let labels = PreparedLabels::new(&InitialLabels {
            declarations: vec![(key(1), "70".into())],
            individual: vec![],
            ambiguous: vec![],
            device_assigned: vec![],
        })
        .with_constants(&[(key(1), "200".into()), (key(2), "16#F0F0".into())]);
        for raw in ["_lid/01/1", "l{id=_lid/01/1}"] {
            assert_eq!(labels.resolve(raw, Code::Word), Some(Scalar::Int(200)));
        }
        assert_eq!(labels.resolve("_lid/01/3", Code::Word), None);
    }

    #[test]
    fn a_real_constant_label_has_seven_digits() {
        // Read from the CPU simulator of GX Works3.
        let texts = ["16777217.0", "0.12345678", "2.045871607", "1.0E-99", "1.0E-999"];
        let constants: Vec<_> = (1..).zip(texts).map(|(row, text)| (("9".to_owned(), row), text.to_owned())).collect();
        let labels = PreparedLabels::new(&InitialLabels {
            declarations: vec![],
            individual: vec![],
            ambiguous: vec![],
            device_assigned: vec![],
        })
        .with_constants(&constants);
        for (row, bits) in [(1, 0x4b80_0002_u32), (2, 0x3dfc_d6eb), (3, 0x4002_ef8d)] {
            let value = Scalar::Float(Real32::from_bits(bits).unwrap());
            assert_eq!(labels.resolve(&format!("_lid/9/{row}"), Code::Real32), Some(value));
        }
        for row in [4, 5] {
            assert_eq!(labels.resolve(&format!("_lid/9/{row}"), Code::Real32), None);
        }
    }

    #[test]
    fn parses_wrapped_decimal_bool_and_finite_real_like_python() {
        for (raw, code, expected) in [
            (
                " +１８_４４６７４４０７３７０９５５１６１５ ",
                Code::Signed32,
                -1,
            ),
            ("-18446744073709551617", Code::Double, 4294967295),
            ("-6_5537", Code::Word, 65535),
            ("65535", Code::Signed16, -1),
        ] {
            assert_eq!(parse_value(raw, code), Some(Scalar::Int(expected)));
        }
        assert_eq!(
            parse_value(" falſe ", Code::Bool),
            Some(Scalar::Bool(false))
        );
        assert_eq!(
            parse_value("０.１_２５e+１", Code::Real32),
            Some(Scalar::Float(Real32::new(1.25).unwrap()))
        );
        assert_eq!(
            parse_value("1.0000000000000002", Code::Real64),
            Some(Scalar::LongReal(1.0000000000000002))
        );
        assert_eq!(parse_value("1e400", Code::Real64), None);
        for text in ["0xff", "_12", "12_", "1__0", "−1", "²", ""] {
            assert_eq!(parse_value(text, Code::Unsigned16), None);
        }
        for text in ["nan", "infinity", "1e400", "1e39", "1._0", "1_e3"] {
            assert_eq!(parse_value(text, Code::Real32), None);
        }
        assert_eq!(parse_value("1", Code::Bool), None);
    }
}
