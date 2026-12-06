//! A read-only allocation catalog for the verified SWM and 2PIDH profiles.
use super::{Member, Tag};
use serde::Serialize;

struct SignalSpec {
    name: &'static str,
    offset: u32,
    bit: Option<u8>,
}

impl SignalSpec {
    fn matches(&self, member: &Member, base: u32) -> bool {
        let Some(address) = base.checked_add(self.offset) else {
            return false;
        };
        let (device, kind) = match self.bit {
            Some(bit) => (format!("ZR{address}.{bit:X}"), "BOOL"),
            None => (format!("ZR{address}"), "REAL"),
        };
        member.offset == self.offset && member.device == device && member.kind == kind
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

pub(super) fn catalog(tags: &[Tag]) -> Catalog {
    let mut instruments = Vec::new();
    let mut invalid = Vec::new();
    for tag in tags
        .iter()
        .filter(|tag| matches!(tag.tag_type.as_str(), "SWM" | "2PIDH"))
    {
        match project(tag) {
            Ok(instrument) => instruments.push(instrument),
            Err(fields) => invalid.push(InvalidProfile {
                tag: tag.name.clone(),
                fields,
            }),
        }
    }
    let supported_count = instruments.len() + invalid.len();
    let ready = !instruments.is_empty() && invalid.is_empty();
    Catalog {
        schema_version: 1,
        ready,
        supported_count,
        skipped_count: tags.len() - supported_count,
        invalid,
        instruments: ready.then_some(instruments),
    }
}

fn project(tag: &Tag) -> Result<Instrument, Vec<&'static str>> {
    let expected_structure = match tag.tag_type.as_str() {
        "SWM" => "M+TM_SWM",
        "2PIDH" => "M+TM_2PIDH",
        _ => return Err(vec!["tag_type"]),
    };
    if tag.structure != expected_structure {
        return Err(vec!["structure"]);
    }
    let Some((start, base)) = tag.start.as_deref().and_then(|start| {
        let base = start.strip_prefix("ZR")?.parse().ok()?;
        Some((start, base))
    }) else {
        return Err(vec!["start"]);
    };
    let mut signals = Vec::new();
    let mut invalid = Vec::new();
    for spec in &SIGNALS {
        let actual = tag.members.iter().find(|member| member.name == spec.name);
        if let Some(member) = actual.filter(|member| spec.matches(member, base)) {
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
        } else {
            invalid.push(spec.name);
        }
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
        assert!(mv.matches(&member, 8330));
        member.device = "ZR8344".into();
        assert!(!mv.matches(&member, 8330));
    }
}
