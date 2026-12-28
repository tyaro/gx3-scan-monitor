//! The static part of a device operand. Indexes and pointers stay dynamic.
use super::raw_device;
use gx3sim_reader::device;
use serde::Serialize;

pub(super) struct Address<'a> {
    pub area: &'a str,
    pub start: u32,
    pub word_bit: Option<u8>,
}

impl Address<'_> {
    pub fn name(&self) -> String {
        let spelling = format!("{}0", self.area);
        let base = device::parse(&spelling).map_or_else(
            || format!("{}{}", self.area, self.start),
            |device| device.name_at(self.start),
        );
        match self.word_bit {
            Some(bit) => format!("{base}.{bit:X}"),
            None => base,
        }
    }

    pub fn is_bit(&self) -> bool {
        self.word_bit.is_some()
            || device::parse(&format!("{}0", self.area)).is_some_and(|device| device.bit)
    }
}

/// A direct spelling from the interface or the LD reader, including a word bit.
pub(super) fn written(raw: &str) -> Option<Address<'_>> {
    let (base, bit) = if let Some((base, bit)) = raw.split_once('.') {
        if bit.len() != 1 || !bit.bytes().all(|ch| ch.is_ascii_hexdigit()) {
            return None;
        }
        (base, Some(u8::from_str_radix(bit, 16).ok()?))
    } else {
        (raw, None)
    };
    let device = device::parse(base)?;
    if bit.is_some() && device.bit {
        return None;
    }
    Some(Address {
        area: device.area,
        start: device.address,
        word_bit: bit,
    })
}

/// The numeric Dots selector in MIL is decimal, even when the editor uses hex.
pub(super) fn mil_word_bit(operand: &str) -> Option<Address<'_>> {
    let (base, selector) = modifier(operand)?;
    let bit = decimal(selector.strip_prefix("c{s=Dots:v=")?.strip_suffix('}')?)?;
    let (area, start) = raw_device(base)?;
    if bit > 15 || device::parse(&format!("{area}0"))?.bit {
        return None;
    }
    Some(Address {
        area,
        start,
        word_bit: Some(bit as u8),
    })
}

#[derive(Serialize)]
pub(super) struct Indirect {
    pub kind: &'static str,
    pub base: String,
    /// Empty for a pointer without an index register.
    pub index: String,
}

/// Describe indexed access and supported pointer forms without substituting the
/// current value of a register into a static interface report.
pub(super) fn indirect(operand: &str) -> Option<Indirect> {
    if let Some((base, selector)) = modifier(operand) {
        if selector == "c{s=Ats:v=0}" {
            if let Some((area, start)) = raw_device(base) {
                let base = Address { area, start, word_bit: None };
                return (!base.is_bit() && area != "Z")
                    .then(|| Indirect { kind: "pointer", base: base.name(), index: String::new() });
            }
            let (base, register) = indexed_mil(base)?;
            return (!base.is_bit() && base.area != "Z")
                .then(|| describe_index("pointer", base, register));
        }
        if let Some(bit) = selector
            .strip_prefix("c{s=Dots:v=")
            .and_then(|bit| bit.strip_suffix('}'))
        {
            let bit = decimal(bit)?;
            let (base, register) = indexed_mil(base)?;
            if bit <= 15 && !base.is_bit() {
                let base = Address {
                    word_bit: Some(bit as u8),
                    ..base
                };
                return Some(describe_index("indexed_word_bit", base, register));
            }
            return None;
        }
    }
    if let Some((base, register)) = indexed_mil(operand) {
        return Some(describe_index("indexed_device", base, register));
    }
    let spelling = operand
        .split_once(':')
        .map_or(Some(operand), |(base, view)| {
            matches!(view, "S" | "U" | "D" | "UD" | "E" | "ED").then_some(base)
        })?;
    let (device, index) = spelling.rsplit_once('Z')?;
    let base = written(device)?;
    Some(describe_index(
        if base.word_bit.is_some() {
            "indexed_word_bit"
        } else {
            "indexed_device"
        },
        base,
        decimal(index)?,
    ))
}

fn describe_index(kind: &'static str, base: Address<'_>, register: u32) -> Indirect {
    Indirect {
        kind,
        base: base.name(),
        index: format!("Z{register}"),
    }
}

fn indexed_mil(raw: &str) -> Option<(Address<'_>, u32)> {
    let (base, selector) = modifier(raw)?;
    let register = decimal(
        selector
            .strip_prefix("d{s=Zs:a=")?
            .strip_suffix(":vt=nn}")?,
    )?;
    let (area, start) = raw_device(base)?;
    Some((
        Address {
            area,
            start,
            word_bit: None,
        },
        register,
    ))
}

fn modifier(operand: &str) -> Option<(&str, &str)> {
    operand
        .strip_prefix("M{b=")?
        .strip_suffix('}')?
        .rsplit_once(":m=")
}

fn decimal(raw: &str) -> Option<u32> {
    (!raw.is_empty() && raw.bytes().all(|ch| ch.is_ascii_digit()))
        .then(|| raw.parse().ok())
        .flatten()
}
