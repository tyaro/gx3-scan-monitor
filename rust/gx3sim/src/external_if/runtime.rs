//! Aggregate effective addresses from an optional local trial.
use super::{addressing, operand_words, Access, Kind};
use crate::project_input;
use gx3sim_engine::{AddressAccess, AddressResolution, Engine};
use gx3sim_ir::TrialIr;
use gx3sim_reader::Options;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Settings {
    scans: u64,
    scan_ms: f64,
    #[serde(default)]
    inputs: Vec<String>,
    #[serde(default)]
    timed_inputs: Vec<String>,
}

impl Settings {
    pub(super) fn apply(&self, project: &Path, options: &mut Options) -> Result<(), String> {
        if !(1..=16).contains(&self.scans)
            || !self.scan_ms.is_finite()
            || self.scan_ms <= 0.0
            || self.scan_ms > 60_000.0
            || self.inputs.len().saturating_add(self.timed_inputs.len()) > 256
        {
            return Err(
                "外部IFの試走は1～16スキャン、周期は0より大きい60000 ms以下、入力は256件までです"
                    .into(),
            );
        }
        options.scans = self.scans;
        options.scan_ms = self.scan_ms;
        options.operation_error = "stop".into();
        for input in &self.inputs {
            project_input::setting(options, "--set", input)?;
        }
        for input in &self.timed_inputs {
            project_input::setting(options, "--set-at", input)?;
        }
        project_input::resolve_labels(project, options)
    }
}

#[derive(Serialize)]
struct Use {
    address: String,
    start: u32,
    end: u32,
    word_bit: Option<u8>,
    mil_type: String,
    access: Access,
    count: usize,
    first_scan: u64,
    last_scan: u64,
}

type AddressUses = BTreeMap<(Option<u8>, String, Access), Use>;

#[derive(Default)]
pub(super) struct Observation {
    pub summary: Value,
    coverage_complete: bool,
    addresses: BTreeMap<(String, u32), AddressUses>,
}

pub(super) fn observe(ir: &TrialIr, settings: &Settings) -> Observation {
    let mut report = Observation {
        summary: json!({
            "scope":"dynamic_address_access",
            "initial":"zero", "operation_error":"stop", "settings":settings,
            "status":"unavailable", "scans":[],
        }),
        ..Observation::default()
    };
    let mut engine = match Engine::new(ir) {
        Ok(engine) => engine,
        Err(error) => {
            report.summary["error"] = json!(error);
            return report;
        }
    };

    let mut scans = Vec::new();
    let mut status = "completed";
    let mut omitted = 0usize;
    let mut unclassified_accesses = 0usize;
    for scan in 1..=settings.scans {
        let (result, trace) = engine.scan_with_address_trace();
        omitted += trace.omitted();
        scans.push(json!({
            "scan":scan, "virtual_ms":result.is_ok().then(|| scan as f64 * settings.scan_ms),
            "status":if result.is_ok() {"completed"} else {"stopped"},
            "events":trace.resolutions().count(), "omitted":trace.omitted(),
            "error":result.as_ref().err(),
        }));
        if result.is_err() {
            status = "stopped";
            // An attempted write in a stopped scan did not reach END.
            report.summary["stopped_trace"] = json!(trace);
            break;
        }
        unclassified_accesses += trace
            .resolutions()
            .filter(|entry| !report.record(entry, scan))
            .count();
    }
    report.summary["status"] = json!(status);
    report.summary["scans"] = json!(scans);
    report.summary["omitted"] = json!(omitted);
    report.summary["unclassified_accesses"] = json!(unclassified_accesses);
    report.coverage_complete = status == "completed" && omitted == 0 && unclassified_accesses == 0;
    report
}

impl Observation {
    fn record(&mut self, entry: &AddressResolution, scan: u64) -> bool {
        let access = match entry.access {
            AddressAccess::Read => Access::Read,
            AddressAccess::Write => Access::Write,
            // Bulk transfers can resolve a span and access it without recording
            // per-cell reads or writes.
            AddressAccess::Resolve => return false,
        };
        let Some(target) = entry
            .effective_address
            .as_deref()
            .and_then(addressing::written)
        else {
            return false;
        };
        let Some(end) =
            operand_words(entry.mil_type).and_then(|words| target.start.checked_add(words - 1))
        else {
            return false;
        };
        let usage = self
            .addresses
            .entry((target.area.to_owned(), target.start))
            .or_default()
            .entry((target.word_bit, entry.mil_type.to_owned(), access))
            .or_insert_with(|| Use {
                address: target.name(),
                start: target.start,
                end,
                word_bit: target.word_bit,
                mil_type: entry.mil_type.to_owned(),
                access,
                count: 0,
                first_scan: scan,
                last_scan: scan,
            });
        usage.count += 1;
        usage.last_scan = scan;
        true
    }

    pub(super) fn finding(
        &self,
        span: Option<(&str, u32, u32)>,
        word_bit: Option<u8>,
        expected: Access,
        kind: Kind,
    ) -> Value {
        let Some((area, start, end)) = span else {
            return json!({"status":"not_applicable","uses":[]});
        };
        let bounds = (area.to_owned(), start.saturating_sub(1))..=(area.to_owned(), end);
        let uses: Vec<_> = self
            .addresses
            .range(bounds)
            .flat_map(|(_, accesses)| accesses.values())
            .filter(|usage| {
                usage.end >= start
                    && (word_bit.is_none()
                        || usage.word_bit.is_none()
                        || usage.word_bit == word_bit)
            })
            .collect();
        let matched = uses.iter().any(|usage| {
            usage.start == start
                && usage.word_bit == word_bit
                && usage.access == expected
                && Kind::from_mil(&usage.mil_type) == Some(kind)
        });
        let status = if matched {
            "observed"
        } else if !uses.is_empty() {
            "observed_mismatch"
        } else if self.coverage_complete {
            "not_observed"
        } else {
            "inconclusive"
        };
        json!({"status":status,"uses":uses})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observes_both_words_of_an_unsigned_double_word() {
        let mut observed = Observation::default();
        let entry = AddressResolution {
            access: AddressAccess::Write,
            kind: "indexed_device",
            operand: Some("D100Z2".into()),
            effective_address: Some("D102".into()),
            error: None,
            mil_type: "A32u",
            index_register: Some(2),
            index_value: Some(2),
            word_bit: None,
        };
        assert!(observed.record(&entry, 1));
        let second_word = observed.finding(Some(("D", 103, 103)), None, Access::Write, Kind::Int);
        assert_eq!(second_word["status"], "observed_mismatch");
        assert_eq!(second_word["uses"][0]["start"], 102);
        assert_eq!(second_word["uses"][0]["end"], 103);
        assert!(!observed.record(
            &AddressResolution {
                mil_type: "Ar64",
                ..entry
            },
            1
        ));
    }

    #[test]
    fn a_resolved_block_move_span_does_not_prove_an_address_was_unobserved() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../gx3sim-engine/tests/fixtures/block.json.gz");
        let mut ir = gx3sim_ir::read_ir(path).unwrap();
        let bmov = ir.rows[0]
            .instructions
            .iter_mut()
            .find(|instruction| instruction.operation == "BMOV")
            .unwrap();
        bmov.operands[1].operand = "M{b=d{s=D:a=100:vt=nn}:m=d{s=Zs:a=0:vt=nn}}".into();
        let trial = Settings {
            scans: 1,
            scan_ms: 1.0,
            inputs: Vec::new(),
            timed_inputs: Vec::new(),
        };
        let observed = observe(&ir, &trial);
        assert_eq!(observed.summary["status"], "completed");
        assert_eq!(observed.summary["unclassified_accesses"], 2);
        assert_eq!(
            observed.finding(Some(("D", 101, 101)), None, Access::Write, Kind::Int)["status"],
            "inconclusive"
        );
    }
}
