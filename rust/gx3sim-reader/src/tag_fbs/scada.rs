//! A read-only allocation catalog for the verified SWM and 2PIDH profiles.
use super::{Member, Tag};
use crate::project::parameters::FileRegisterCapacity;
use serde::Serialize;

struct SignalSpec {
    name: &'static str,
    offset: u32,
    bit: Option<u8>,
}

impl SignalSpec {
    fn validate<'a>(
        &self,
        member: Option<&'a Member>,
        base: u32,
    ) -> Result<(&'a Member, [u32; 2]), &'static str> {
        let address = base.checked_add(self.offset).ok_or("out_of_range")?;
        let last_word = address
            .checked_add(u32::from(self.bit.is_none()))
            .ok_or("out_of_range")?;
        let (device, kind) = match self.bit {
            Some(bit) => (format!("ZR{address}.{bit:X}"), "BOOL"),
            None => (format!("ZR{address}"), "REAL"),
        };
        let member = member.ok_or("missing_member")?;
        if member.kind != kind {
            return Err("type_mismatch");
        }
        if member.offset != self.offset || member.device != device {
            return Err("address_mismatch");
        }
        Ok((member, [address, last_word]))
    }
}

const fn bit(name: &'static str, offset: u32, index: u8) -> SignalSpec {
    SignalSpec {
        name,
        offset,
        bit: Some(index),
    }
}

const fn real(name: &'static str, offset: u32) -> SignalSpec {
    SignalSpec {
        name,
        offset,
        bit: None,
    }
}

const SIGNALS: [SignalSpec; 11] = [
    bit("MAN", 1, 3),
    bit("AUT", 1, 4),
    bit("CAS", 1, 5),
    bit("MANI", 2, 3),
    bit("AUTI", 2, 4),
    bit("CASI", 2, 5),
    bit("TRKF", 4, 13),
    real("PV", 10),
    real("MV", 12),
    real("SVC", 14),
    real("SV", 90),
];

#[derive(Serialize)]
pub(super) struct Catalog {
    schema_version: u32,
    ready: bool,
    supported_count: usize,
    skipped_count: usize,
    file_register: Option<FileRegisterCapacity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    file_register_diagnostic: Option<String>,
    invalid: Vec<InvalidProfile>,
    instruments: Option<Vec<Instrument>>,
}

impl Catalog {
    pub(super) fn ready(&self) -> bool {
        self.ready
    }
}

#[derive(Serialize)]
struct InvalidProfile {
    tag: String,
    fields: Vec<&'static str>,
    issues: Vec<Issue>,
}

#[derive(Serialize)]
struct Issue {
    field: &'static str,
    code: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    word_range: Option<[u32; 2]>,
}

impl Issue {
    fn new(field: &'static str, code: &'static str) -> Self {
        Self {
            field,
            code,
            word_range: None,
        }
    }
}

#[derive(Serialize)]
struct Instrument {
    tag: String,
    tag_type: String,
    start: String,
    signals: Vec<Signal>,
}

#[derive(Serialize)]
struct Signal {
    member: &'static str,
    slot_type: &'static str,
    hub: HubTag,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HubTag {
    address: String,
    data_type: &'static str,
    writable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    word_order: Option<&'static str>,
}

pub(super) fn catalog(tags: &[Tag], capacity: Result<FileRegisterCapacity, String>) -> Catalog {
    let (file_register, file_register_diagnostic) = match capacity {
        Ok(capacity) => (Some(capacity), None),
        Err(diagnostic) => (None, Some(diagnostic)),
    };
    let mut instruments = Vec::new();
    let mut invalid = Vec::new();
    for tag in tags
        .iter()
        .filter(|tag| matches!(tag.tag_type.as_str(), "SWM" | "2PIDH"))
    {
        match project(tag, file_register.as_ref().map(|capacity| capacity.words)) {
            Ok(instrument) => instruments.push(instrument),
            Err(issues) => invalid.push(InvalidProfile {
                tag: tag.name.clone(),
                fields: issues.iter().map(|issue| issue.field).collect(),
                issues,
            }),
        }
    }
    let supported_count = instruments.len() + invalid.len();
    let ready = file_register.is_some() && !instruments.is_empty() && invalid.is_empty();
    Catalog {
        schema_version: 1,
        ready,
        supported_count,
        skipped_count: tags.len() - supported_count,
        file_register,
        file_register_diagnostic,
        invalid,
        instruments: ready.then_some(instruments),
    }
}

fn project(tag: &Tag, capacity_words: Option<u32>) -> Result<Instrument, Vec<Issue>> {
    let expected_structure = match tag.tag_type.as_str() {
        "SWM" => "M+TM_SWM",
        "2PIDH" => "M+TM_2PIDH",
        _ => return Err(vec![Issue::new("tag_type", "unsupported_type")]),
    };
    if tag.structure != expected_structure {
        return Err(vec![Issue::new("structure", "type_mismatch")]);
    }
    let Some((start, base)) = tag.start.as_deref().and_then(|start| {
        let base = start.strip_prefix("ZR")?.parse().ok()?;
        Some((start, base))
    }) else {
        return Err(vec![Issue::new("start", "invalid_start")]);
    };
    let mut signals = Vec::new();
    let mut invalid = Vec::new();
    for spec in &SIGNALS {
        let actual = tag.members.iter().find(|member| member.name == spec.name);
        let (member, word_range) = match spec.validate(actual, base) {
            Ok(validated) => validated,
            Err(code) => {
                invalid.push(Issue::new(spec.name, code));
                continue;
            }
        };
        if capacity_words.is_some_and(|words| word_range[1] >= words) {
            invalid.push(Issue {
                field: spec.name,
                code: "file_register_out_of_range",
                word_range: Some(word_range),
            });
            continue;
        }
        let (slot_type, data_type, word_order) = if spec.bit.is_some() {
            ("bool", "bit", None)
        } else {
            ("number", "f32", Some("low_high"))
        };
        signals.push(Signal {
            member: spec.name,
            slot_type,
            hub: HubTag {
                address: member.device.clone(),
                data_type,
                writable: false,
                word_order,
            },
        });
    }
    if !invalid.is_empty() {
        return Err(invalid);
    }
    Ok(Instrument {
        tag: tag.name.clone(),
        tag_type: tag.tag_type.clone(),
        start: start.to_owned(),
        signals,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_wrong_saved_address_even_if_the_member_type_is_correct() {
        let mv = SIGNALS.iter().find(|signal| signal.name == "MV").unwrap();
        let mut member = Member {
            name: "MV".into(),
            offset: 12,
            kind: "REAL",
            device: "ZR8342".into(),
        };
        assert!(mv.validate(Some(&member), 8330).is_ok());
        member.device = "ZR8344".into();
        assert_eq!(
            mv.validate(Some(&member), 8330).err(),
            Some("address_mismatch")
        );
        member.kind = "WORD";
        assert_eq!(
            mv.validate(Some(&member), 8330).err(),
            Some("type_mismatch")
        );
        assert_eq!(mv.validate(None, u32::MAX - 12).err(), Some("out_of_range"));
    }
}
