//! Direct CPU devices exposed at the scan boundary. Labels, timer banks,
//! unit buffers and execution state remain owned by the running engine.

use super::bank::DeviceBank;
use super::{
    check_writable_bit_range, device_bit, system_relay, word_area, Arg, Device, Memory, Place,
    Result, WordCell, AREAS,
};
use std::ops::RangeInclusive;
use std::sync::Arc;

pub(crate) fn area_is_bit(area: &str) -> Result<bool> {
    if AREAS.contains(&area) {
        Ok(!word_area(area))
    } else {
        Err(format!("unsupported external device area: {area}"))
    }
}

#[derive(Clone, Default)]
pub(crate) struct DeviceSnapshot {
    words: DeviceBank<WordCell>,
    bits: DeviceBank<super::BitCell>,
    now_ms: f64,
    first_scan: bool,
}

impl DeviceSnapshot {
    pub(crate) fn word(&self, key: &Device) -> Result<u16> {
        match self.words.get(&key.0, key.1) {
            Some(WordCell::Number(value)) => Ok(*value),
            Some(WordCell::UnknownPiece { .. }) => Ok(0),
            Some(WordCell::PartialOutput { bits, mask, .. }) => Ok(bits & mask),
            Some(WordCell::Partial { .. } | WordCell::Piece { .. }) => {
                let (area, number) = key;
                Err(format!("opaque_value_split: {area}{number}"))
            }
            None => Ok(0),
        }
    }

    pub(crate) fn bit(&self, key: &Device) -> bool {
        device_bit(&self.bits, key, self.now_ms, self.first_scan).unwrap_or(false)
    }
}

#[derive(Clone, Debug)]
pub(crate) enum ExternalCell {
    Word(Device, u16),
    Bit(Device, bool),
}

impl ExternalCell {
    pub(crate) fn key(&self) -> &Device {
        match self {
            Self::Word(key, _) | Self::Bit(key, _) => key,
        }
    }

    pub(crate) fn validate(&self) -> Result<()> {
        let (area, number) = self.key();
        if area_is_bit(area)? != matches!(self, Self::Bit(_, _)) {
            return Err(format!("external device unit mismatch: {area}{number}"));
        }
        if area == "R" && *number >= super::bank::BLOCK_WORDS {
            return Err(format!("device range out of bounds: {area}{number}"));
        }
        if system_relay(area, *number).is_some() {
            return Err(format!("special_relay_write: {area}{number}"));
        }
        Ok(())
    }

    // The boundary validates every cell in a request before it applies any.
    fn write_to(&self, words: &mut DeviceBank<WordCell>, bits: &mut DeviceBank<super::BitCell>) {
        match self {
            Self::Word(key, value) => {
                words.insert(&key.0, key.1, WordCell::Number(*value));
            }
            Self::Bit(key, value) => {
                bits.insert(&key.0, key.1, (*value).into());
            }
        }
    }

    pub(crate) fn apply(&self, memory: &mut Memory) {
        self.write_to(&mut memory.words, &mut memory.bits);
    }

    pub(crate) fn apply_snapshot(&self, snapshot: &mut DeviceSnapshot) {
        self.write_to(&mut snapshot.words, &mut snapshot.bits);
    }
}

/// Fixed receive mapping with the latest sample shared among a route's receivers.
pub(crate) struct RefreshRange {
    area: String,
    start: u32,
    bit: bool,
    pub(crate) sample: Arc<[u16]>,
}

impl RefreshRange {
    pub(crate) fn new(area: String, cells: RangeInclusive<u32>, bit: bool) -> Result<Self> {
        let start = *cells.start();
        if area == "R" && *cells.end() >= super::bank::BLOCK_WORDS {
            return Err(format!("device range out of bounds: {area}"));
        }
        check_writable_bit_range(&area, cells)?;
        Ok(Self {
            area,
            start,
            bit,
            sample: Arc::default(),
        })
    }

    pub(crate) fn apply(&self, memory: &mut Memory) {
        if self.sample.is_empty() {
            return;
        }
        if self.bit {
            memory
                .bits
                .write_range(&self.area, self.start, &self.sample, |word| {
                    (word != 0).into()
                });
        } else {
            memory
                .words
                .write_range(&self.area, self.start, &self.sample, WordCell::Number);
        }
    }
}

impl Memory {
    pub(crate) fn link_value(&self, key: &Device, bit: bool) -> Result<u16> {
        if bit {
            device_bit(&self.bits, key, self.now_ms, self.first_run_scan).map(u16::from)
        } else {
            self.read_words(&key.0, key.1, false)?
                .number()
                .map(|value| value as u16)
        }
    }

    pub(crate) fn device_snapshot(&self) -> DeviceSnapshot {
        DeviceSnapshot {
            words: self.words.clone(),
            bits: self.bits.clone(),
            now_ms: self.now_ms,
            first_scan: self.first_run_scan,
        }
    }

    /// An assigned scalar and its physical spelling occupy the same trial input slot.
    /// A word-bit input still holds only that bit. Indexed inputs can move each scan.
    fn alias_input_cell(&self, arg: &Arg) -> Result<Option<(Device, Option<u8>)>> {
        if self.label_device_aliases.is_empty() && self.label_bit_aliases.is_empty() {
            return Ok(None);
        }
        let (base, bit) = match &arg.place {
            Place::WordBit(word, bit) => {
                // A bit of a DWORD/DINT label assigned to a device: low or high word.
                if let Some((area, start)) = self.double_word_alias(word) {
                    if *bit >= 32 {
                        return Err(format!("word_bit_out_of_range: {bit}"));
                    }
                    let address = start
                        .checked_add(u32::from(*bit / 16))
                        .ok_or_else(|| format!("word_bit_out_of_range: {bit}"))?;
                    return Ok(Some(((area, address), Some(*bit % 16))));
                }
                (word.as_ref(), Some(*bit))
            }
            _ => (arg, None),
        };
        let alias = self.device_alias(base)?;
        let key = match &alias.as_ref().unwrap_or(base).place {
            Place::WordBit(word, bit) if alias.is_some() => {
                let Place::Word(key) = &word.place else { return Ok(None) };
                return Ok(Some((key.clone(), Some(*bit))));
            }
            Place::Word(key) | Place::Bit(key)
                if alias.is_some()
                    || self.label_device_aliases.values().any(|cell| cell == key) =>
            {
                key
            }
            _ => return Ok(None),
        };
        if let Some(bit @ 16..) = bit {
            return Err(format!("word_bit_out_of_range: {bit}"));
        }
        Ok(Some((key.clone(), bit)))
    }

    pub(crate) fn input_slot(&self, arg: &Arg, operand: &str) -> Result<String> {
        let Some(((area, n), bit)) = self.alias_input_cell(arg)? else {
            return Ok(operand.into());
        };
        let name = if matches!(area.as_str(), "X" | "Y" | "B" | "W" | "SB" | "SW" | "DX" | "DY") {
            format!("{area}{n:X}")
        } else {
            format!("{area}{n}")
        };
        Ok(match bit {
            Some(bit) => format!("{name}.{bit:X}"),
            None if arg.code.double() => format!("{name}:32"),
            None if arg.code == super::Code::Real64 => format!("{name}:64"),
            None => name,
        })
    }

    /// Inclusive device range used by Python's trial-input release check.
    /// Only inputs resolved to an ordinary device have a releasable range.
    pub(crate) fn held_devices(&self, arg: &Arg) -> Option<(String, u32, u32)> {
        let (key, extra) = match &arg.place {
            Place::Label(_) => {
                let device = self.device_alias(arg).ok()??;
                // A BOOL on a bit of a word: the word, also when no label is that word.
                if let Place::WordBit(word, _) = &device.place {
                    return self.held_devices(word);
                }
                return self.held_devices(&device);
            }
            Place::WordBit(_, _) => {
                let ((area, n), _) = self.alias_input_cell(arg).ok()??;
                return Some((area, n, n));
            }
            Place::Bit(key) => (key, 0),
            Place::Word(key) => (
                key,
                if arg.code == super::Code::Real64 {
                    3
                } else {
                    u32::from(arg.code.double())
                },
            ),
            Place::Indexed {
                base,
                register,
                word,
                long,
            } => {
                let resolved = self.indexed_arg(base, (*register, *long), *word, arg.code).ok()?;
                return self.held_devices(&resolved);
            }
            _ => return None,
        };
        Some((key.0.clone(), key.1, key.1.checked_add(extra)?))
    }

    pub(crate) fn referenced_devices(&self, arg: &Arg) -> Option<(String, u32, u32)> {
        match &arg.place {
            Place::Label(label) => self.fb_device_references.get::<str>(label).cloned(),
            _ => None,
        }
        .or_else(|| self.held_devices(arg))
        .map(|(area, first, last)| match self.device_cell(&area, first, last - first + 1) {
            Ok((cell, start)) if cell != area => (cell.into(), start, start + (last - first)),
            _ => (area, first, last),
        })
    }

    /// The first cell of `cells` that one of `others` also names, or has a device in common with.
    pub(crate) fn shared_cell(&self, cells: &[Arg], others: &[Arg]) -> Option<String> {
        let place = |arg: &Arg| {
            // A bit of a device word has no range of its own.
            let word = if let Place::WordBit(word, _) = &arg.place { word } else { arg };
            (arg.stored_label().map(str::to_owned), self.referenced_devices(word))
        };
        let others: Vec<_> = others.iter().map(place).collect();
        cells.iter().map(place).find_map(|(name, devices)| {
            let shared = others.iter().any(|(other_name, other)| {
                name.is_some() && name == *other_name
                    || devices.as_ref().zip(other.as_ref()).is_some_and(|((area, first, last), (other, start, end))| {
                        area == other && first <= end && start <= last
                    })
            });
            shared.then(|| match (name, devices) {
                (Some(name), _) => name,
                (None, Some((area, first, _))) => format!("{area}{first}"),
                (None, None) => String::new(),
            })
        })
    }

    pub(crate) fn with_fb_references<T>(
        &mut self,
        bindings: &[(String, Arg)],
        execute: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let addresses: Vec<_> = bindings
            .iter()
            .map(|(formal, actual)| (formal, self.referenced_devices(actual)))
            .collect();
        let saved: Vec<_> = addresses
            .into_iter()
            .map(|(formal, address)| {
                let previous = match address {
                    Some(address) => self.fb_device_references.insert(formal.clone(), address),
                    None => self.fb_device_references.remove(formal),
                };
                (formal, previous)
            })
            .collect();
        let result = execute(self);
        for (formal, previous) in saved.into_iter().rev() {
            match previous {
                Some(address) => {
                    self.fb_device_references.insert(formal.clone(), address);
                }
                None => {
                    self.fb_device_references.remove(formal);
                }
            }
        }
        result
    }
}

#[cfg(test)]
#[test]
fn inout_device_identity_is_scoped_to_each_call() {
    let mut memory = Memory::default();
    let formal = "I{b=l{id=_lid/10/1}:m=l{id=_lid/11/1}}";
    let parameter = Arg::parse(formal, "A16", false).unwrap();
    for address in [100, 200] {
        let input = Arg::parse(&format!("D{address}"), "A16", false).unwrap();
        memory.with_fb_references(&[(formal.into(), input)], |memory| {
            assert_eq!(
                memory.referenced_devices(&parameter),
                Some(("D".into(), address, address))
            );
        });
        assert_eq!(memory.referenced_devices(&parameter), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address_cells::Address;
    use crate::memory::Scalar;
    use std::sync::Arc;

    #[test]
    fn communication_reads_keep_known_bits_and_leave_strict_memory_intact() {
        let mut memory = Memory::default();
        // The two words of the address straddle a device page boundary.
        let key = |offset: u32| ("D".to_owned(), 63 + offset);
        let address = Arc::new(Address {
            base: "R12".into(),
            offset: 0,
        });
        let [mut low, high] = WordCell::address_words(&address);
        low.write_bit(12, true);
        memory.words.insert("D", 63, low);
        memory.words.insert("D", 64, high);
        memory.words.insert(
            "D",
            65,
            WordCell::PartialOutput {
                source: "output".into(),
                mask: 0x00f0,
                bits: 0xffff,
            },
        );
        let mut snapshot = memory.device_snapshot();
        assert_eq!(
            snapshot.word(&key(0)).unwrap_err(),
            "opaque_value_split: D63"
        );
        assert_eq!(
            snapshot.word(&key(1)).unwrap_err(),
            "opaque_value_split: D64"
        );
        assert_eq!(snapshot.word(&key(2)), Ok(0x00f0));
        assert_eq!(snapshot.word(&key(3)), Ok(0));
        assert!(memory.read_words("D", 63, false).is_err());
        let write = ExternalCell::Word(key(0), 7);
        write.validate().unwrap();
        write.apply_snapshot(&mut snapshot);
        assert_eq!(snapshot.word(&key(0)), Ok(7));
        assert!(memory.read_words("D", 63, false).is_err());
        write.apply(&mut memory);
        assert_eq!(
            memory.read_words("D", 63, false).unwrap().number().unwrap(),
            7
        );
    }

    #[test]
    fn fixed_relays_and_external_device_families() {
        let snapshot = Memory::default().device_snapshot();
        for (n, expected) in [(399, false), (400, true), (401, false), (412, false)] {
            let key = ("SM".to_owned(), n);
            assert_eq!(snapshot.bit(&key), expected);
            assert_eq!(ExternalCell::Bit(key, true).validate().is_ok(), n == 399);
        }
        for area in ["X", "Y", "SM", "M", "L", "F", "V", "B", "SB"] {
            assert_eq!(area_is_bit(area), Ok(true));
        }
        for area in ["D", "SD", "R", "ZR", "W", "SW", "Z"] {
            assert_eq!(area_is_bit(area), Ok(false));
        }
        for area in [
            "T", "C", "TN", "TC", "TS", "CN", "CC", "CS", "LTS", "LCN", "DX",
        ] {
            assert!(area_is_bit(area).is_err());
        }
        assert!(ExternalCell::Bit(("D".into(), 0), true).validate().is_err());
        assert!(ExternalCell::Word(("M".into(), 0), 1).validate().is_err());
    }

    #[test]
    fn held_device_range_resolves_index_and_double_width() {
        let mut memory = Memory::default();
        let indexed =
            Arg::parse("M{b=d{s=W:a=31:vt=nn}:m=d{s=Zs:a=0:vt=nn}}", "A32", true).unwrap();
        let index = Arg::parse("Z0", "A16", true).unwrap();
        memory.write(&index, Scalar::Int(2)).unwrap();
        assert_eq!(memory.held_devices(&indexed), Some(("W".into(), 33, 34)));
        let bit = Arg::parse("X1F", "Abl", true).unwrap();
        assert_eq!(memory.held_devices(&bit), Some(("X".into(), 31, 31)));
    }
}
