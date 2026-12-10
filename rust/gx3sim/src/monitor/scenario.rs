//! A scenario of scheduled inputs: "at END n (or virtual time t), write these values".
//!
//! Each step names the END whose scan reads the inputs, like a reservation made just
//! before that step. A virtual time becomes the first END at or after it.

use super::session::Input;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const STEP_LIMIT: usize = 4096;
const INPUT_LIMIT: usize = 65_536;
/// Room for the step and input limits, even pretty-printed (about 3 MB compact).
pub(super) const BODY_LIMIT: usize = 8 * 1024 * 1024;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    pub(super) generation: u64,
    steps: Vec<StepRequest>,
    #[serde(default)]
    pause_after_last: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct StepRequest {
    end: Option<u64>,
    time_ns: Option<u64>,
    inputs: Vec<Input>,
}

pub(crate) enum Operation {
    Get,
    Load(Request),
    Clear(u64),
}

#[derive(Serialize)]
struct Step {
    end: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    time_ns: Option<u64>,
    inputs: Vec<Input>,
    applied_end: Option<u64>,
    applied_time_ns: Option<u64>,
}

pub(super) struct Scenario {
    steps: Vec<Step>,
    next: usize,
    pause_after_last: bool,
}

/// A short summary carried by every run update.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(super) struct Progress {
    steps: usize,
    applied: usize,
    next_end: Option<u64>,
}

impl Scenario {
    /// `first_end` is the END the next scan produces.
    pub(super) fn new(
        request: Request,
        first_end: u64,
        period_ns: u64,
        validate: impl Fn(&[Input]) -> Result<(), String>,
    ) -> Result<Self, String> {
        if request.steps.is_empty() || request.steps.len() > STEP_LIMIT {
            return Err(format!("台本の手順は1〜{STEP_LIMIT}件にしてください"));
        }
        let total = request.steps.iter().map(|step| step.inputs.len()).sum::<usize>();
        if total > INPUT_LIMIT {
            return Err(format!("台本の入力は合わせて{INPUT_LIMIT}件までです"));
        }
        let mut earliest = first_end;
        let mut steps = Vec::with_capacity(request.steps.len());
        for (index, step) in request.steps.into_iter().enumerate() {
            let end = match (step.end, step.time_ns) {
                (Some(end), None) => end,
                (None, Some(time)) if period_ns != 0 => time.div_ceil(period_ns),
                _ => {
                    return Err(format!(
                        "手順{index}: end と time_ns のどちらか一方を指定してください"
                    ))
                }
            };
            if end < earliest {
                return Err(format!(
                    "手順{index}: END {end} は、次のEND {first_end} 以降で、前の手順より後にしてください。同じENDの入力は1つの手順にまとめます"
                ));
            }
            if step.inputs.is_empty() {
                return Err(format!("手順{index}: 入力を指定してください"));
            }
            validate(&step.inputs).map_err(|error| format!("手順{index}: {error}"))?;
            earliest = end.checked_add(1).ok_or("ENDの上限")?;
            steps.push(Step {
                end,
                time_ns: step.time_ns,
                inputs: step.inputs,
                applied_end: None,
                applied_time_ns: None,
            });
        }
        Ok(Self {
            steps,
            next: 0,
            pause_after_last: request.pause_after_last,
        })
    }

    /// Inputs for the scan that produces `end`, if a step is due.
    pub(super) fn due(&self, end: u64) -> Option<&[Input]> {
        self.steps
            .get(self.next)
            .filter(|step| step.end == end)
            .map(|step| step.inputs.as_slice())
    }

    /// Records the due step as applied. Returns true when the run should pause now.
    pub(super) fn applied(&mut self, end: u64, virtual_time_ns: u64) -> bool {
        let Some(step) = self.steps.get_mut(self.next).filter(|step| step.end == end) else {
            return false;
        };
        step.applied_end = Some(end);
        step.applied_time_ns = Some(virtual_time_ns);
        self.next += 1;
        self.pause_after_last && self.next == self.steps.len()
    }

    pub(super) fn progress(&self) -> Progress {
        Progress {
            steps: self.steps.len(),
            applied: self.next,
            next_end: self.steps.get(self.next).map(|step| step.end),
        }
    }

    pub(super) fn report(&self, generation: u64) -> Value {
        json!({
            "generation": generation,
            "pause_after_last": self.pause_after_last,
            "done": self.next == self.steps.len(),
            "progress": self.progress(),
            "steps": self.steps,
        })
    }
}

#[cfg(test)]
impl Progress {
    pub(super) fn for_test(steps: usize, applied: usize, next_end: Option<u64>) -> Self {
        Self { steps, applied, next_end }
    }
}

pub(super) fn empty_report(generation: u64) -> Value {
    json!({"generation": generation, "steps": [], "done": true, "progress": null})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(steps: Value) -> Request {
        serde_json::from_value(json!({"generation": 1, "steps": steps, "pause_after_last": true})).unwrap()
    }

    fn input(name: &str) -> Value {
        json!([{"name": name, "value": true}])
    }

    #[test]
    fn steps_follow_end_order_and_times_round_up_to_an_end() {
        let ok = |_: &[Input]| Ok(());
        let mut scenario = Scenario::new(
            request(json!([
                {"end": 2, "inputs": input("X0")},
                {"time_ns": 500_000_001, "inputs": input("X1")},
            ])),
            1,
            100_000_000,
            ok,
        )
        .unwrap();
        assert_eq!(scenario.progress(), Progress { steps: 2, applied: 0, next_end: Some(2) });
        assert!(scenario.due(1).is_none());
        assert!(!scenario.applied(1, 100));
        assert!(scenario.due(2).is_some());
        assert!(!scenario.applied(2, 200_000_000));
        // 500 ms and 1 ns is after END 5, so END 6 reads it.
        assert_eq!(scenario.progress().next_end, Some(6));
        assert!(scenario.applied(6, 600_000_000));
        let report = scenario.report(1);
        assert_eq!(report["done"], true);
        assert_eq!(report["steps"][1]["applied_time_ns"], 600_000_000);
        assert_eq!(report["steps"][1]["time_ns"], 500_000_001);

        let fails = |steps: Value, first_end| {
            Scenario::new(request(steps), first_end, 100_000_000, ok).err().unwrap()
        };
        assert!(fails(json!([{"end": 0, "inputs": input("X0")}]), 1).contains("次のEND 1"));
        assert!(fails(json!([{"end": 3, "inputs": input("X0")}, {"end": 3, "inputs": input("X1")}]), 0)
            .contains("1つの手順"));
        assert!(fails(json!([{"end": 3, "time_ns": 1, "inputs": input("X0")}]), 0).contains("一方"));
        assert!(fails(json!([{"end": 3, "inputs": []}]), 0).contains("入力を指定"));
        assert!(fails(json!([]), 0).contains("1〜4096"));
        let refused = Scenario::new(request(json!([{"end": 3, "inputs": input("Y0")}])), 0, 1, |_| {
            Err("試験設定にない入力です: Y0".into())
        });
        assert!(refused.err().unwrap().starts_with("手順0: 試験設定にない入力"));
    }
}
