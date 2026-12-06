use std::collections::HashMap;
use std::fmt::Write;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Address {
    pub base: String,
    pub offset: i64,
}

pub(crate) type AddressRef = Arc<Address>;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) enum WordCell {
    Number(u16),
    Piece {
        #[serde(with = "crate::checkpoint::addresses")]
        origin: AddressRef,
        index: u8,
    },
    Partial {
        #[serde(with = "crate::checkpoint::addresses")]
        origin: AddressRef,
        mask: u16,
        bits: u16,
    },
    UnknownPiece {
        #[serde(with = "crate::checkpoint::sources")]
        source: Arc<str>,
        index: u8,
        count: u8,
    },
    /// Known bits of an FC output word copied to a device by FBD MOV.
    PartialOutput {
        #[serde(with = "crate::checkpoint::sources")]
        source: Arc<str>,
        mask: u16,
        bits: u16,
    },
}

pub(crate) enum WordValue {
    Number(u32),
    Address(AddressRef),
}

impl WordValue {
    pub fn number(self) -> Result<u32, String> {
        match self {
            Self::Number(value) => Ok(value),
            Self::Address(_) => Err("type_mismatch: address used as number".into()),
        }
    }
}

impl From<u16> for WordCell {
    fn from(value: u16) -> Self {
        Self::Number(value)
    }
}

impl Default for WordCell {
    fn default() -> Self {
        Self::Number(0)
    }
}

impl WordCell {
    pub fn address_words(origin: &AddressRef) -> [Self; 2] {
        [0, 1].map(|index| Self::Piece {
            origin: Arc::clone(origin),
            index,
        })
    }

    pub fn read(&self, high: Option<&Self>, area: &str, number: u32) -> Result<WordValue, String> {
        match (self, high) {
            // Among mixed opaque cells the reference reports the first partial
            // word, even when the other word came from an unwritten output.
            (Self::Partial { .. }, _) => Err(format!("opaque_value_split: {area}{number}")),
            (Self::PartialOutput { source, .. }, _)
            | (_, Some(Self::PartialOutput { source, .. })) => {
                Err(format!("indeterminate_value_used: {source}"))
            }
            (Self::UnknownPiece { source, .. }, _)
            | (_, Some(Self::UnknownPiece { source, .. })) => {
                Err(format!("indeterminate_value_used: {source}"))
            }
            (Self::Number(low), None) => Ok(WordValue::Number(u32::from(*low))),
            (Self::Number(low), Some(Self::Number(high))) => Ok(WordValue::Number(
                u32::from(*low) | (u32::from(*high) << 16),
            )),
            (
                Self::Piece { origin, index: 0 },
                Some(Self::Piece {
                    origin: other,
                    index: 1,
                }),
            ) if Arc::ptr_eq(origin, other) => Ok(WordValue::Address(Arc::clone(origin))),
            // Python reports the first partial word before checking piece alignment.
            (_, Some(Self::Partial { .. })) => Err(format!(
                "opaque_value_split: {area}{}",
                u64::from(number) + 1
            )),
            _ => Err(format!("opaque_value_split: {area}{number}")),
        }
    }

    pub fn read_bit(&self, bit: u8, area: &str, number: u32) -> Result<bool, String> {
        let flag = 1u16 << bit;
        match self {
            Self::Number(value) => Ok(value & flag != 0),
            Self::Partial { bits, mask, .. } | Self::PartialOutput { bits, mask, .. }
                if mask & flag != 0 =>
            {
                Ok(bits & flag != 0)
            }
            Self::UnknownPiece { source, .. } | Self::PartialOutput { source, .. } => {
                Err(format!("indeterminate_value_used: {source}"))
            }
            Self::Partial { .. } => Err(format!("opaque_value_split: {area}{number}.{bit:X}")),
            Self::Piece { .. } => Err(format!("opaque_value_split: {area}{number}")),
        }
    }

    pub fn write_bit(&mut self, bit: u8, on: bool) {
        let flag = 1u16 << bit;
        let value = if on { flag } else { 0 };
        match self {
            Self::Number(bits) => *bits = (*bits & !flag) | value,
            Self::UnknownPiece { source, .. } => {
                *self = Self::PartialOutput {
                    source: source.clone(),
                    mask: flag,
                    bits: value,
                };
            }
            Self::Piece { origin, .. } => {
                *self = Self::Partial {
                    origin: Arc::clone(origin),
                    mask: flag,
                    bits: value,
                };
            }
            Self::Partial { mask, bits, .. } | Self::PartialOutput { mask, bits, .. } => {
                *mask |= flag;
                *bits = (*bits & !flag) | value;
                if *mask == u16::MAX {
                    *self = Self::Number(*bits);
                }
            }
        }
    }

    pub fn digest_value(&self, origins: &mut DigestOrigins) -> String {
        match self {
            Self::Number(n) => n.to_string(),
            Self::UnknownPiece {
                source,
                index,
                count,
            } => {
                let next = origins.0.len();
                let id = origins
                    .0
                    .entry(Arc::as_ptr(source) as *const ())
                    .or_insert(next);
                format!(r#"["piece",{id},{index},{count},["indeterminate","{source}"]]"#)
            }
            Self::Piece { origin, index } => {
                let next = origins.0.len();
                let id = origins.0.entry(Arc::as_ptr(origin).cast()).or_insert(next);
                format!(r#"["piece",{id},{index},2,{}]"#, origin.digest_value())
            }
            Self::Partial { origin, mask, bits } => {
                format!(r#"["partial",{mask},{bits},{}]"#, origin.digest_value())
            }
            Self::PartialOutput { source, mask, bits } => {
                format!(r#"["partial",{mask},{bits},["indeterminate","{source}"]]"#)
            }
        }
    }
}

// IDs depend on the traversal order of pieces. Partial cells have no identity
// field in the Python digest, even if their origin also survives in a piece.
#[derive(Default)]
pub(crate) struct DigestOrigins(HashMap<*const (), usize>);

impl Address {
    pub fn digest_value(&self) -> String {
        let mut json = String::from(r#"["address",""#);
        // Python json.dumps(..., ensure_ascii=True), including surrogate pairs.
        for ch in self.base.chars() {
            match ch {
                '"' => json.push_str(r#"\""#),
                '\\' => json.push_str(r"\\"),
                '\u{8}' => json.push_str(r"\b"),
                '\u{c}' => json.push_str(r"\f"),
                '\n' => json.push_str(r"\n"),
                '\r' => json.push_str(r"\r"),
                '\t' => json.push_str(r"\t"),
                ' '..='~' => json.push(ch),
                _ => {
                    for unit in ch.encode_utf16(&mut [0; 2]) {
                        write!(json, "\\u{unit:04x}").unwrap();
                    }
                }
            }
        }
        write!(json, "\",{}]", self.offset).unwrap();
        json
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconstruction_requires_the_same_origin_even_for_equal_addresses() {
        let address = || {
            Arc::new(Address {
                base: "D0".into(),
                offset: 0,
            })
        };
        let origin = address();
        let first = WordCell::address_words(&origin);
        let second = WordCell::address_words(&address());
        assert!(matches!(
            first[0].read(Some(&first[1]), "D", 0),
            Ok(WordValue::Address(value)) if Arc::ptr_eq(&value, &origin)
        ));
        assert_eq!(
            first[0]
                .read(Some(&first[1]), "D", 0)
                .and_then(WordValue::number),
            Err("type_mismatch: address used as number".into())
        );
        assert!(
            matches!(first[0].read(Some(&second[1]), "D", 0), Err(e) if e == "opaque_value_split: D0")
        );
    }

    #[test]
    fn partial_bits_become_a_number_only_after_each_bit_is_written() {
        let origin = Arc::new(Address {
            base: "D0".into(),
            offset: 0,
        });
        let [mut cell, _] = WordCell::address_words(&origin);
        assert_eq!(
            cell.read_bit(15, "R", 2),
            Err("opaque_value_split: R2".into())
        );
        cell.write_bit(0, true);
        assert_eq!(cell.read_bit(0, "R", 2), Ok(true));
        assert_eq!(
            cell.read_bit(15, "R", 2),
            Err("opaque_value_split: R2.F".into())
        );
        for bit in 1..16 {
            cell.write_bit(bit, false);
        }
        assert!(matches!(cell.read(None, "R", 2), Ok(WordValue::Number(1))));
    }

    #[test]
    fn digest_origins_follow_first_piece_and_are_independent_of_address_text() {
        let address = || {
            Arc::new(Address {
                base: "\"雪🌐".into(),
                offset: -3,
            })
        };
        let [mut partial, high] = WordCell::address_words(&address());
        let independent = WordCell::address_words(&address());
        let mut ids = DigestOrigins::default();
        partial.write_bit(2, false);
        let value = r#"["address","\"\u96ea\ud83c\udf10",-3]"#;
        assert_eq!(
            partial.digest_value(&mut ids),
            format!(r#"["partial",4,0,{value}]"#)
        );
        assert_eq!(
            independent[1].digest_value(&mut ids),
            format!(r#"["piece",0,1,2,{value}]"#)
        );
        assert_eq!(
            high.digest_value(&mut ids),
            format!(r#"["piece",1,1,2,{value}]"#)
        );
        assert_eq!(
            independent[0].digest_value(&mut ids),
            format!(r#"["piece",0,0,2,{value}]"#)
        );
    }
}
