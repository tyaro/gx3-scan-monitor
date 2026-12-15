//! What a called subroutine does with each argument of CALL/ECALL. The callee
//! names arguments only as function devices (FX, FY, FD) and supplies the
//! access and the type; the caller supplies the device.
//!
//! A use confirms a signal only when the whole chain is read: the subroutine
//! up to its return, every argument it uses, and a chain of such calls from a
//! row of the main program that is not deeper than the run allows.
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
    /// How many arguments a call must pass for the forwarded ones to bind.
    forwarded: usize,
    /// Calls in progress at the deepest point, this one included.
    depth: usize,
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

/// An operand that is not a plain function device but depends on one, such
/// as `K4FX0`, `FD1Z2`, `@FD0`, or the same in MIL.
fn modifies_function_device(operand: &str) -> bool {
    if operand.contains('{') {
        return ["d{s=FX:", "d{s=FY:", "d{s=FD:"]
            .iter()
            .any(|area| operand.contains(area));
    }
    let base = operand.strip_prefix('@').unwrap_or(operand);
    let base = base.strip_prefix('K').map_or(base, |digits| {
        digits.trim_start_matches(|ch: char| ch.is_ascii_digit())
    });
    ["FX", "FY", "FD"].iter().any(|area| {
        base.strip_prefix(area)
            .is_some_and(|rest| rest.starts_with(|ch: char| ch.is_ascii_digit()))
    })
}

pub(super) struct Subroutines<'a> {
    ir: &'a TrialIr,
    bodies: BTreeMap<&'a str, Vec<&'a Row>>,
    targets: BTreeMap<Target<'a>, &'a Key>,
    summaries: BTreeMap<Target<'a>, Summary<'a>>,
    /// The targets that run each row.
    covered: BTreeMap<&'a Key, BTreeSet<Target<'a>>>,
    /// The rows that run without a call.
    scheduled: BTreeSet<&'a Key>,
    /// The fewest calls in progress when a chain of fully read calls runs the
    /// target. A target without such a chain is absent.
    reached: BTreeMap<Target<'a>, usize>,
}

impl<'a> Subroutines<'a> {
    pub fn new(ir: &'a TrialIr) -> Self {
        let mut result = Self {
            ir,
            bodies: BTreeMap::new(),
            targets: BTreeMap::new(),
            summaries: BTreeMap::new(),
            covered: BTreeMap::new(),
            scheduled: BTreeSet::new(),
            reached: BTreeMap::new(),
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
        // A scan runs the rows of a body up to its first end or return.
        let sheets: BTreeSet<&Key> = ir.plan.sheets.iter().map(|sheet| &sheet.key).collect();
        for body in result.bodies.values() {
            for row in body.iter().filter(|row| sheets.contains(&row.key)) {
                result.scheduled.insert(&row.key);
                let ends =
                    |step: &Instruction| matches!(step.operation.as_str(), "RET" | "FEND" | "END");
                if row.instructions.iter().any(ends) {
                    break;
                }
            }
        }
        let calls: Vec<(&Key, Call)> = ir
            .rows
            .iter()
            .flat_map(|row| {
                let calls = row.instructions.iter().filter_map(Call::of);
                calls.map(|call| (&row.key, call))
            })
            .collect();
        for (_, call) in &calls {
            result.summarize(call.target());
        }
        // Each round reaches the targets one call deeper than the round before,
        // so the first depth found for a target is its smallest.
        for depth in 1.. {
            let found: Vec<Target> = calls
                .iter()
                .filter(|(_, call)| !result.reached.contains_key(&call.target()))
                .filter(|(row, call)| result.uses(row, call).1)
                .map(|(_, call)| call.target())
                .collect();
            if found.is_empty() {
                break;
            }
            let found = found.into_iter().map(|target| (target, depth));
            result.reached.extend(found);
        }
        result
    }

    /// Whether some call runs this row, so that each call site accounts for
    /// the function devices the row uses.
    pub fn covers(&self, row: &Key) -> bool {
        self.covered.contains_key(row)
    }

    /// The argument uses of a call in `row` and whether the call is fully
    /// read. An argument that the callee uses must be passed, and as a device
    /// that can be read or as an argument of the subroutine the row is in.
    pub fn uses(&self, row: &Key, call: &Call<'a>) -> (&[ArgumentUse<'a>], bool) {
        let targets = self.covered.get(row);
        let outer_calls = match targets {
            Some(targets) => targets
                .iter()
                .filter_map(|target| self.reached.get(target).copied())
                .min(),
            None => self.scheduled.contains(row).then_some(0),
        };
        self.summaries
            .get(&call.target())
            .map_or((&[], false), |summary| {
                let readable = summary.uses.iter().all(|usage| {
                    call.arguments.get(usage.argument).is_some_and(|actual| {
                        match function_device(&actual.operand) {
                            Some(_) => targets.is_some(),
                            None => self.fits(actual, usage),
                        }
                    })
                });
                let bound = summary.forwarded <= call.arguments.len()
                    && (targets.is_some()
                        || call
                            .arguments
                            .iter()
                            .all(|actual| function_device(&actual.operand).is_none()));
                let depth = self.ir.subroutines.as_ref().map_or(0, |spec| spec.depth);
                let reached = outer_calls.is_some_and(|outer| outer + summary.depth <= depth);
                (
                    &summary.uses,
                    summary.complete && reached && readable && bound,
                )
            })
    }

    /// Whether the device is known here and the run accepts it for this use.
    fn fits(&self, actual: &Operand, usage: &ArgumentUse) -> bool {
        let (raw, code) = (&actual.operand, usage.mil_type);
        let write = usage.access == Access::Write;
        operand_readable(self.ir, raw, code)
            && gx3sim_engine::call_argument_fits(self.ir, raw, code, write)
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
        let mut ended = false;
        for row in &body[first..] {
            self.covered.entry(&row.key).or_default().insert(target);
            // A block call can take arguments too, and is read elsewhere.
            complete &= row.stop.is_none() && row.call.is_none();
            for step in &row.instructions {
                match step.operation.as_str() {
                    // A return under a condition stops the run.
                    "RET" => {
                        returned = true;
                        complete &= row.instructions.len() == 1;
                    }
                    // The run stops at these inside a subroutine.
                    "FEND" | "END" | "IRET" => {
                        ended = true;
                        complete = false;
                        break;
                    }
                    // A loop must not be nested or conditioned to reach the
                    // return. Any other output without an operand controls
                    // the run (GOEND, STOP) and is not analysed here.
                    "FOR" => complete = false,
                    _ if step.ld_category == "cl" && step.operands.is_empty() => complete = false,
                    _ => {}
                }
                if let Some(call) = Call::of(step) {
                    self.summarize(call.target());
                    let nested = &self.summaries[&call.target()];
                    complete &= nested.complete && nested.forwarded <= call.arguments.len();
                    summary.depth = summary.depth.max(nested.depth);
                    let slots = call.arguments.iter();
                    let slots = slots.filter_map(|actual| function_device(&actual.operand));
                    summary.forwarded = slots.fold(summary.forwarded, |most, slot| {
                        most.max(slot.saturating_add(1))
                    });
                    for usage in &nested.uses {
                        // A direct device is reported where this call is.
                        let Some(actual) = call.arguments.get(usage.argument) else {
                            complete = false;
                            continue;
                        };
                        match function_device(&actual.operand) {
                            Some(argument) => {
                                summary.uses.push(ArgumentUse { argument, ..*usage });
                            }
                            None => {
                                complete &= self.fits(actual, usage);
                            }
                        }
                    }
                    continue;
                }
                // A jump can leave the rows up to the return.
                complete &= step.operands.iter().all(|operand| operand.type_code != "p");
                let accesses = operand_access(step).unwrap_or_default();
                for (position, operand) in step.operands.iter().enumerate() {
                    let Some(argument) = function_device(&operand.operand) else {
                        complete &= !modifies_function_device(&operand.operand);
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
            if returned || ended {
                break;
            }
        }
        summary.depth += 1;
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

    const INDEXED: &str = "M{b=d{s=D:a=100:vt=nn}:m=d{s=Zs:a=2:vt=nn}}";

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

    /// The main sheet runs `main`; each target starts at the row named after
    /// its pointer in the body `SUB`, one row for each instruction.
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
            for (line, instruction) in instructions.into_iter().enumerate() {
                let mut key = key.clone();
                if line > 0 {
                    key.1 += &format!("/{line}");
                }
                ir.rows.push(Row {
                    key,
                    stop: None,
                    position: Some((index * 100 + line) as f64),
                    mil_member: None,
                    pointers: vec![],
                    instructions: vec![instruction],
                    call: None,
                });
            }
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

    /// The run refuses an argument that does not fit the use in the callee.
    #[test]
    fn an_argument_the_run_refuses_makes_the_call_partial() {
        const K1: &str = "c{s=K_1:v=1:si=s}";
        let written = || vec![mov("D900", "FD1"), mov("D900", "FD0"), ret()];
        let read = || vec![mov("FD1", "D900"), mov("D900", "FD0"), ret()];
        for (actual, body) in [
            (K1, written()),
            ("M0", written()),
            ("M0", read()),
            ("c{s=K_2:v=70000:si=s}", read()),
        ] {
            let called = vec![ecall("P1", &["W100", actual])];
            assert_partial(&program(called, vec![("P1", body)]), actual);
        }
        // The same through a forwarded argument.
        let nested = vec![
            ("P1", written()),
            ("P2", vec![ecall("P1", &["W100", "FD0"]), ret()]),
        ];
        assert_partial(&program(vec![ecall("P2", &[K1])], nested), "nested");
        let ir = program(vec![ecall("P1", &["W100", K1])], vec![("P1", read())]);
        let report = check(&ir, &[("W100", "int", "from_plc")]);
        assert_eq!(report["findings"][0]["status"], "confirmed");
    }

    /// Binding needs every forwarded argument, used by the callee or not.
    #[test]
    fn a_forwarded_argument_that_is_not_passed_makes_the_call_partial() {
        let targets = |forwarded: &str| {
            vec![
                (
                    "P1",
                    vec![mov("D900", "FD0"), ecall("P2", &[forwarded]), ret()],
                ),
                ("P2", vec![ret()]),
                ("P3", vec![ecall("P1", &["FD0"]), ret()]),
            ]
        };
        for pointer in ["P1", "P3"] {
            let ir = program(vec![ecall(pointer, &["W100"])], targets("FD99"));
            assert_partial(&ir, pointer);
            let ir = program(vec![ecall(pointer, &["W100"])], targets("FD0"));
            let report = check(&ir, &[("W100", "int", "from_plc")]);
            assert_eq!(report["findings"][0]["status"], "confirmed", "{pointer}");
        }
        // The main program has no argument to forward.
        let ir = program(vec![ecall("P1", &["W100", "FD0"])], targets("FD0"));
        assert_partial(&ir, "main");
    }

    /// Sixteen nested calls run; the seventeenth stops.
    #[test]
    fn a_chain_deeper_than_the_run_allows_is_partial() {
        let names: Vec<String> = (1..=17).map(|n| format!("P{n}")).collect();
        // The last call passes either the forwarded argument or the device.
        let chain = |length: usize, forwards: bool| {
            let (given, passed) = if forwards {
                ("W100", "FD0")
            } else {
                ("D5", "W100")
            };
            let targets = (0..length)
                .map(|i| {
                    let body = if i + 1 < length {
                        let last = i + 2 == length;
                        let actual = if last { passed } else { "FD0" };
                        vec![ecall(&names[i + 1], &[actual]), ret()]
                    } else {
                        vec![mov("D900", "FD0"), ret()]
                    };
                    (names[i].as_str(), body)
                })
                .collect();
            program(vec![ecall("P1", &[given])], targets)
        };
        for forwards in [true, false] {
            assert_partial(&chain(17, forwards), "17");
            let report = check(&chain(16, forwards), &[("W100", "int", "from_plc")]);
            assert_eq!(report["findings"][0]["status"], "confirmed");
        }
    }

    #[test]
    fn a_call_in_a_row_that_never_runs_is_partial() {
        let targets = || {
            vec![
                ("P1", vec![mov("D900", "FD0"), ret()]),
                ("P2", vec![ecall("P1", &["W100"]), ret()]),
            ]
        };
        assert_partial(&program(vec![], targets()), "not called");
        // The same body as the main program, after its end.
        let mut after = program(vec![step("FEND", "program_end", &[])], targets());
        let body = after.rows[0].key.0.clone();
        after.rows[0].position = Some(0.0);
        for row in after.rows.iter_mut().skip(1) {
            row.key.0.clone_from(&body);
            row.position = row.position.map(|position| position + 10.0);
            after.plan.sheets.push(gx3sim_ir::Sheet {
                program_position: 1,
                block_position: 1,
                program_name: None,
                block_name: None,
                key: row.key.clone(),
                language: "LD".into(),
            });
        }
        for target in &mut after.subroutines.as_mut().unwrap().targets {
            target.row.as_mut().unwrap().0.clone_from(&body);
        }
        assert_partial(&after, "after FEND");
        after.rows[0].instructions = vec![ecall("P2", &[])];
        let report = check(&after, &[("W100", "int", "from_plc")]);
        assert_eq!(report["findings"][0]["status"], "confirmed");
        // The only call of P2 stops before it returns.
        let mut stopped = targets();
        stopped[1].1.insert(1, step("IRET", "interrupt_return", &[]));
        assert_partial(&program(vec![ecall("P2", &[])], stopped), "stops");
        let ir = program(vec![ecall("P2", &[])], targets());
        let report = check(&ir, &[("W100", "int", "from_plc")]);
        assert_eq!(report["findings"][0]["status"], "confirmed");
    }

    /// W100 has one use, shown as a partly read call that confirms nothing.
    fn assert_partial(ir: &TrialIr, case: &str) {
        let report = check(ir, &[("W100", "int", "from_plc")]);
        assert_eq!(report["findings"][0]["status"], "unresolved", "{case}");
        assert!(report["read_only_tags"].is_null(), "{case}");
        let usage = &report["findings"][0]["uses"][0];
        assert_eq!(usage["subroutine"]["complete"], false, "{case}");
    }

    #[test]
    fn a_forwarded_argument_needs_an_outer_call_that_reads_it() {
        let targets = || {
            vec![
                ("P1", vec![mov("D900", "FD0"), mov("FD1", "D901"), ret()]),
                ("P2", vec![ecall("P1", &["W100", "FD0"]), ret()]),
                ("P3", vec![ecall("P2", &["FD0"]), ret()]),
            ]
        };
        for pointer in ["P2", "P3"] {
            let unread = program(vec![ecall(pointer, &[INDEXED])], targets());
            assert_partial(&unread, pointer);
            // One outer call that is read is enough.
            let ir = program(
                vec![ecall(pointer, &[INDEXED]), ecall(pointer, &["D5"])],
                targets(),
            );
            let report = check(&ir, &[("W100", "int", "from_plc")]);
            assert_eq!(report["findings"][0]["status"], "confirmed", "{pointer}");
        }
    }

    #[test]
    fn a_body_that_is_not_fully_read_makes_the_call_partial() {
        let called = |middle: Instruction| {
            program(
                vec![ecall("P1", &["W100", "D100"])],
                vec![("P1", vec![mov("D900", "FD0"), middle, ret()])],
            )
        };
        for modified in [
            "M{b=d{s=FD:a=1:vt=nn}:m=d{s=Zs:a=2:vt=nn}}",
            "FD1Z2",
            "K4FX1",
            "@FD1",
        ] {
            assert_partial(&called(mov(modified, "D901")), modified);
        }
        assert_partial(&called(step("CJ", "jump", &[("P5", "p")])), "CJ");
        // The run stops at these, or does not go on to the return.
        for end in ["FEND", "END", "IRET", "GOEND", "NEXT", "STOP", "WDT"] {
            assert_partial(&called(step(end, "program_end", &[])), end);
        }
        // Nesting and conditions decide whether a loop runs to its end.
        let count = step("FOR", "loop", &[("D1", "A16")]);
        let looped = vec![
            count,
            mov("D900", "FD0"),
            step("NEXT", "loop", &[]),
            ret(),
        ];
        let looped = program(vec![ecall("P1", &["W100"])], vec![("P1", looped)]);
        assert_partial(&looped, "loop");
        // Rows after the end belong to no call.
        let after = program(
            vec![ecall("P1", &["W100", "W101"])],
            vec![
                ("P1", vec![mov("D900", "FD0"), step("FEND", "program_end", &[])]),
                ("P2", vec![mov("D901", "FD1"), ret()]),
            ],
        );
        assert_partial(&after, "row after FEND");
        let report = check(&after, &[("W101", "int", "from_plc")]);
        assert_eq!(report["findings"][0]["uses"], json!([]));
        let mut block = called(mov("D1", "D901"));
        block.rows[1].call = Some(gx3sim_ir::LdCall {
            kind: "FB".into(),
            type_name: "Probe".into(),
            target: String::new(),
            target_status: String::new(),
            segments: vec![],
        });
        assert_partial(&block, "FB call");
        let mut conditioned = called(mov("D1", "D901"));
        let contact = step("A", "contact", &[("SM400", "Abl")]);
        conditioned.rows[3].instructions.insert(0, contact);
        assert_partial(&conditioned, "RET under a contact");
        // An unregistered instruction that uses no argument does not matter.
        let other = called(step("BMOV", "block", &[("D1", "A16"), ("D2", "A16")]));
        let report = check(&other, &[("W100", "int", "from_plc")]);
        assert_eq!(report["findings"][0]["status"], "confirmed");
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
