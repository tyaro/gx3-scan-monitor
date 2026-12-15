//! What a called subroutine does with each argument of CALL/ECALL. The callee
//! names arguments only as function devices (FX, FY, FD) and supplies the
//! access and the type; the caller supplies the device.
use super::{operand_access, operand_readable, Access};
use gx3sim_ir::{Instruction, Key, Operand, Row, TrialIr};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// Forwarded arguments can multiply over nested calls. Stop collecting and
/// report the call as unresolved instead of growing without a bound.
const MAX_USES: usize = 4096;

type Target<'a> = (Option<&'a str>, &'a str);

/// One read or write of an argument inside the called subroutine.
#[derive(Clone, Copy)]
pub(super) struct ArgumentUse<'a> {
    pub argument: usize,
    pub access: Access,
    pub mil_type: &'a str,
    pub operation: &'a str,
    pub sheet: &'a Key,
    pub cell: &'a str,
}

/// Where a reported use is inside the subroutine.
#[derive(Serialize)]
pub(super) struct SubroutineRef<'a> {
    program: Option<&'a str>,
    pointer: &'a str,
    /// The number of the function device (0 for the first argument).
    argument: usize,
    operation: &'a str,
    sheet: &'a Key,
    cell: &'a str,
    /// Whether every argument use of this call was read. A use from a partly
    /// read call is shown but never confirms a signal by itself.
    pub complete: bool,
}

#[derive(Clone, Default)]
struct Summary<'a> {
    uses: Vec<ArgumentUse<'a>>,
    complete: bool,
}

pub(super) struct Call<'a> {
    program: Option<&'a str>,
    pointer: &'a str,
    pub arguments: &'a [Operand],
}

impl<'a> Call<'a> {
    /// CALL and ECALL only. FCALL and XCALL also run the callee with its
    /// conditions off, so their writes need another reading.
    pub fn of(instruction: &'a Instruction) -> Option<Self> {
        match (instruction.operation.as_str(), &instruction.operands[..]) {
            ("CALL", [pointer, arguments @ ..]) => Some(Self {
                program: None,
                pointer: &pointer.operand,
                arguments,
            }),
            ("ECALL", [program, pointer, arguments @ ..]) => Some(Self {
                program: Some(program_name(&program.operand)?),
                pointer: &pointer.operand,
                arguments,
            }),
            _ => None,
        }
    }

    pub fn reference(&self, usage: &ArgumentUse<'a>, complete: bool) -> SubroutineRef<'a> {
        SubroutineRef {
            program: self.program,
            pointer: self.pointer,
            argument: usage.argument,
            operation: usage.operation,
            sheet: usage.sheet,
            cell: usage.cell,
            complete,
        }
    }

    fn target(&self) -> Target<'a> {
        (self.program, self.pointer)
    }
}

fn program_name(raw: &str) -> Option<&str> {
    let (_, text) = raw
        .strip_prefix("c{s=String:v=")?
        .strip_suffix('}')?
        .split_once(":t=")?;
    text.strip_prefix('"')?.strip_suffix('"')
}

/// The number of a plain function device. Digit and index modifiers are not
/// plain and stay unresolved.
pub(super) fn function_device(operand: &str) -> Option<usize> {
    let digits = match operand.strip_prefix("d{s=") {
        Some(body) => {
            let (area, rest) = body.strip_suffix(":vt=nn}")?.split_once(":a=")?;
            matches!(area, "FX" | "FY" | "FD").then_some(rest)?
        }
        None => ["FX", "FY", "FD"]
            .iter()
            .find_map(|area| operand.strip_prefix(area))?,
    };
    (!digits.is_empty() && digits.bytes().all(|ch| ch.is_ascii_digit()))
        .then(|| digits.parse().ok())
        .flatten()
}

pub(super) struct Subroutines<'a> {
    ir: &'a TrialIr,
    bodies: BTreeMap<&'a str, Vec<&'a Row>>,
    targets: BTreeMap<Target<'a>, &'a Key>,
    summaries: BTreeMap<Target<'a>, Summary<'a>>,
    covered: BTreeSet<&'a Key>,
}

impl<'a> Subroutines<'a> {
    pub fn new(ir: &'a TrialIr) -> Self {
        let mut result = Self {
            ir,
            bodies: BTreeMap::new(),
            targets: BTreeMap::new(),
            summaries: BTreeMap::new(),
            covered: BTreeSet::new(),
        };
        for target in ir.subroutines.iter().flat_map(|spec| &spec.targets) {
            if let Some(row) = &target.row {
                result
                    .targets
                    .insert((target.program.as_deref(), &target.pointer), row);
            }
        }
        for row in &ir.rows {
            result.bodies.entry(&row.key.0).or_default().push(row);
        }
        for body in result.bodies.values_mut() {
            body.sort_by(|a, b| {
                let position = |row: &Row| row.position.unwrap_or(f64::MAX);
                position(a)
                    .total_cmp(&position(b))
                    .then_with(|| a.key.1.cmp(&b.key.1))
            });
        }
        for call in ir
            .rows
            .iter()
            .flat_map(|row| &row.instructions)
            .filter_map(Call::of)
        {
            result.summarize(call.target());
        }
        result
    }

    /// Whether some call runs this row, so that each call site accounts for
    /// the function devices the row uses.
    pub fn covers(&self, row: &Key) -> bool {
        self.covered.contains(row)
    }

    /// The argument uses of a call and whether nothing is missing from them,
    /// including an argument the callee uses but this call does not pass or
    /// passes as a device that cannot be read. The caller of the subroutine
    /// answers for an argument this call only forwards.
    pub fn uses(&self, call: &Call<'a>) -> (&[ArgumentUse<'a>], bool) {
        self.summaries
            .get(&call.target())
            .map_or((&[], false), |summary| {
                let readable = summary.uses.iter().all(|usage| {
                    call.arguments.get(usage.argument).is_some_and(|actual| {
                        function_device(&actual.operand).is_some()
                            || operand_readable(self.ir, &actual.operand, usage.mil_type)
                    })
                });
                (&summary.uses, summary.complete && readable)
            })
    }

    fn summarize(&mut self, target: Target<'a>) {
        if self.summaries.contains_key(&target) {
            return;
        }
        // A recursive call finds this unfinished entry and stays unresolved.
        self.summaries.insert(target, Summary::default());
        let Some(&start) = self.targets.get(&target) else {
            return;
        };
        let body = self.bodies.get(start.0.as_str()).cloned();
        let body = body.unwrap_or_default();
        let Some(first) = body.iter().position(|row| row.key == *start) else {
            return;
        };
        let mut summary = Summary::default();
        let mut complete = true;
        let mut returned = false;
        for row in &body[first..] {
            self.covered.insert(&row.key);
            for step in &row.instructions {
                returned |= matches!(step.operation.as_str(), "RET" | "FEND" | "END");
                if let Some(call) = Call::of(step) {
                    self.summarize(call.target());
                    let (nested, nested_complete) = self.uses(&call);
                    complete &= nested_complete;
                    for usage in nested {
                        // A direct device is reported where this call is.
                        let actual = call.arguments.get(usage.argument);
                        summary.uses.extend(
                            actual
                                .and_then(|actual| function_device(&actual.operand))
                                .map(|argument| ArgumentUse { argument, ..*usage }),
                        );
                    }
                    continue;
                }
                let accesses = operand_access(step).unwrap_or_default();
                for (position, operand) in step.operands.iter().enumerate() {
                    let Some(argument) = function_device(&operand.operand) else {
                        continue;
                    };
                    match accesses.get(position) {
                        Some(&access) => summary.uses.push(ArgumentUse {
                            argument,
                            access,
                            mil_type: &operand.type_code,
                            operation: &step.operation,
                            sheet: &row.key,
                            cell: &step.cell,
                        }),
                        None => complete = false,
                    }
                }
            }
            if summary.uses.len() > MAX_USES {
                summary.uses.truncate(MAX_USES);
                complete = false;
                break;
            }
            if returned {
                break;
            }
        }
        summary.complete = complete && returned;
        self.summaries.insert(target, summary);
    }
}

#[cfg(test)]
mod tests {
    use super::super::{report, Definition};
    use super::*;
    use gx3sim_ir::{ModelBinding, Subroutines as Spec, SubroutineTarget};
    use serde_json::{json, Value};

    const MAIN: &str = "c{s=String:v=SUB:t=\"SUB\"}";

    fn step(operation: &str, model: &str, operands: &[(&str, &str)]) -> Instruction {
        Instruction {
            kind: "data".into(),
            operation: operation.into(),
            cell: "1,0".into(),
            ld_category: "cl".into(),
            ld_operation: operation.into(),
            logic_type: String::new(),
            condition: "a".into(),
            operands: operands
                .iter()
                .map(|(operand, type_code)| Operand {
                    operand: (*operand).into(),
                    type_code: (*type_code).into(),
                })
                .collect(),
            model: ModelBinding::Bound {
                name: model.into(),
                version: "test".into(),
                pulse: false,
            },
        }
    }

    fn mov(source: &str, target: &str) -> Instruction {
        step("MOV", "transfer", &[(source, "A16"), (target, "A16")])
    }

    fn ret() -> Instruction {
        step("RET", "subroutine_return", &[])
    }

    fn ecall(pointer: &str, arguments: &[&str]) -> Instruction {
        let mut operands = vec![(MAIN, "Asd"), (pointer, "p")];
        operands.extend(arguments.iter().map(|argument| (*argument, "A")));
        step("ECALL", "subroutine_call", &operands)
    }

    /// The main sheet runs `main`; each target is one row of the body `SUB`.
    fn program(main: Vec<Instruction>, targets: Vec<(&str, Vec<Instruction>)>) -> TrialIr {
        let sample = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../samples/contact-coil.gx3");
        let (_, mut ir) = gx3sim_reader::convert(&sample, &Default::default()).unwrap();
        ir.rows.truncate(1);
        ir.rows[0].instructions = main;
        let mut spec = Vec::new();
        for (index, (pointer, instructions)) in targets.into_iter().enumerate() {
            let key = ("SUB".to_owned(), pointer.to_owned());
            spec.push(SubroutineTarget {
                program: Some("SUB".into()),
                pointer: pointer.into(),
                stop: None,
                row: Some(key.clone()),
            });
            ir.rows.push(Row {
                key,
                stop: None,
                position: Some(index as f64),
                mil_member: None,
                pointers: vec![],
                instructions,
                call: None,
            });
        }
        ir.subroutines = Some(Spec {
            depth: 16,
            limit: 1000,
            targets: spec,
        });
        ir
    }

    fn check(ir: &TrialIr, signals: &[(&str, &str, &str)]) -> Value {
        let signals: Vec<Value> = signals
            .iter()
            .map(|(address, kind, direction)| {
                json!({"id": address, "address": address, "type": kind, "direction": direction})
            })
            .collect();
        let definition: Definition =
            serde_json::from_value(json!({"version": 1, "signals": signals})).unwrap();
        report(ir, &[], definition).unwrap()
    }

    fn limitations(report: &Value) -> Vec<&str> {
        report["coverage"]["limitations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item.as_str().unwrap())
            .collect()
    }

    #[test]
    fn each_call_site_confirms_its_own_arguments() {
        let body = vec![
            mov("d{s=FD:a=0:vt=nn}", "D900"),
            step("MOV", "transfer", &[("FD1", "A32"), ("D902", "A32")]),
            mov("D900", "d{s=FD:a=2:vt=nn}"),
            ret(),
        ];
        let ir = program(
            vec![
                ecall("P1", &["D10", "D20", "W100"]),
                ecall("P1", &["c{s=K_1:v=5:si=s}", "D30", "W101"]),
            ],
            vec![("P1", body)],
        );
        let report = check(
            &ir,
            &[
                ("W100", "int", "from_plc"),
                ("W101", "int", "from_plc"),
                ("D10", "int", "to_plc"),
                ("D20", "dint", "to_plc"),
            ],
        );
        assert_eq!(report["status"], "ready", "{report:#}");
        assert_eq!(report["read_only_tags"].as_array().unwrap().len(), 2);
        let usage = &report["findings"][0]["uses"];
        assert_eq!(usage.as_array().unwrap().len(), 1);
        assert_eq!(usage[0]["operation"], "ECALL");
        assert_eq!(usage[0]["access"], "write");
        assert_eq!(usage[0]["subroutine"]["program"], "SUB");
        assert_eq!(usage[0]["subroutine"]["pointer"], "P1");
        assert_eq!(usage[0]["subroutine"]["argument"], 2);
        assert_eq!(usage[0]["subroutine"]["operation"], "MOV");
        let known = limitations(&report);
        assert!(!known.contains(&"unresolved_subroutine_calls"), "{known:?}");
        assert!(!known.contains(&"unresolved_ld_operands"), "{known:?}");

        // The direction and the width come from the subroutine.
        let wrong = check(
            &ir,
            &[("W100", "int", "to_plc"), ("D20", "int", "to_plc")],
        );
        assert_ne!(wrong["findings"][0]["status"], "confirmed");
        assert_ne!(wrong["findings"][1]["status"], "confirmed");
    }

    #[test]
    fn a_forwarded_argument_reaches_the_outer_caller() {
        let ir = program(
            vec![ecall("P1", &["W100"])],
            vec![
                ("P1", vec![ecall("P2", &["D40", "FD0"]), ret()]),
                ("P2", vec![mov("FD0", "FD1"), ret()]),
            ],
        );
        let report = check(
            &ir,
            &[("W100", "int", "from_plc"), ("D40", "int", "to_plc")],
        );
        assert_eq!(report["status"], "ready", "{report:#}");
        for finding in report["findings"].as_array().unwrap() {
            assert_eq!(finding["uses"].as_array().unwrap().len(), 1, "{finding:#}");
        }
        assert_eq!(report["findings"][0]["uses"][0]["subroutine"]["argument"], 0);
        assert!(!limitations(&report).contains(&"unresolved_ld_operands"));
    }

    #[test]
    fn a_partly_read_call_is_evidence_but_does_not_confirm() {
        // FD0 is written plainly, but the caller passes no FD3.
        let body = || vec![mov("D900", "FD0"), mov("FD3", "D901"), ret()];
        let partial = program(vec![ecall("P1", &["W100"])], vec![("P1", body())]);
        let report = check(&partial, &[("W100", "int", "from_plc")]);
        assert_eq!(report["findings"][0]["status"], "unresolved", "{report:#}");
        assert!(report["read_only_tags"].is_null());
        let usage = &report["findings"][0]["uses"][0];
        assert_eq!(usage["access"], "write");
        assert_eq!(usage["subroutine"]["complete"], false);

        // Another write that is read completely still confirms the signal.
        let direct = program(
            vec![ecall("P1", &["W100"]), mov("D1", "W100")],
            vec![("P1", body())],
        );
        let report = check(&direct, &[("W100", "int", "from_plc")]);
        assert_eq!(report["findings"][0]["status"], "confirmed", "{report:#}");
    }

    #[test]
    fn an_unreadable_actual_makes_the_whole_call_partial() {
        const INDEXED: &str = "M{b=d{s=D:a=100:vt=nn}:m=d{s=Zs:a=2:vt=nn}}";
        let body = || vec![mov("D900", "FD0"), mov("FD1", "D901"), ret()];
        let partial = |ir: TrialIr| {
            let report = check(&ir, &[("W100", "int", "from_plc")]);
            assert_eq!(report["findings"][0]["status"], "unresolved", "{report:#}");
            assert!(report["read_only_tags"].is_null());
            let usage = &report["findings"][0]["uses"][0];
            assert_eq!(usage["subroutine"]["complete"], false, "{report:#}");
        };
        partial(program(
            vec![ecall("P1", &["W100", INDEXED])],
            vec![("P1", body())],
        ));
        // The unreadable device is written at a nested call.
        partial(program(
            vec![ecall("P2", &["W100"])],
            vec![
                ("P1", body()),
                ("P2", vec![ecall("P1", &["FD0", INDEXED]), ret()]),
            ],
        ));
        // The nested call is in a subroutine that nothing calls.
        partial(program(
            vec![],
            vec![
                ("P1", body()),
                ("P2", vec![ecall("P1", &["W100", "FD0"]), ret()]),
            ],
        ));
        // An argument the callee does not use does not matter.
        let unused = program(
            vec![ecall("P1", &["W100", "D1", INDEXED])],
            vec![("P1", body())],
        );
        let report = check(&unused, &[("W100", "int", "from_plc")]);
        assert_eq!(report["findings"][0]["status"], "confirmed", "{report:#}");
    }

    #[test]
    fn unreadable_calls_stay_unresolved() {
        let pending = |main: Vec<Instruction>, targets: Vec<(&str, Vec<Instruction>)>| {
            let ir = program(main, targets);
            let report = check(&ir, &[("W100", "int", "from_plc")]);
            assert_eq!(report["findings"][0]["status"], "unresolved", "{report:#}");
            assert!(report["read_only_tags"].is_null());
            limitations(&report).join(",")
        };
        // No such pointer.
        assert!(pending(vec![ecall("P9", &["W100"])], vec![])
            .contains("unresolved_subroutine_calls"));
        // The callee uses an argument the caller does not pass.
        assert!(
            pending(vec![ecall("P1", &["D1"])], vec![("P1", vec![mov("D0", "FD3"), ret()])])
                .contains("unresolved_subroutine_calls")
        );
        // An instruction whose operand directions are not registered.
        assert!(pending(
            vec![ecall("P1", &["W100"])],
            vec![("P1", vec![step("BMOV", "block", &[("FD0", "A16")]), ret()])]
        )
        .contains("unresolved_subroutine_calls"));
        // A subroutine that calls itself.
        assert!(pending(
            vec![ecall("P1", &["D1"])],
            vec![("P1", vec![ecall("P1", &["FD0"]), ret()])]
        )
        .contains("unresolved_subroutine_calls"));
        // Nothing calls the row, so its function device has no device.
        assert!(pending(vec![], vec![("P1", vec![mov("D0", "FD0"), ret()])])
            .contains("unresolved_ld_operands"));
    }
}
