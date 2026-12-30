//! CALL/ECALL bind generic arguments to operand identities. The callee supplies
//! the access type. Calls suspend the current LD row with its contact/branch rail.
use crate::ld::{resolve_targets, BodyLoop, Row, RowFlow, RowState};
use crate::memory::{Arg, Code, Memory};
use crate::units::fields;
use gx3sim_ir::{Instruction, LabelShapes, TrialIr};
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

type Result<T> = std::result::Result<T, String>;
type TargetKey = (Option<String>, String);
pub(crate) type Frame = Vec<Arc<Actual>>;

pub(crate) fn function_slot(raw: &str) -> Option<usize> {
    let (device, address) = if raw.starts_with("d{") {
        let f = fields(raw, "d")?;
        if f.len() != 3 || f.get("vt") != Some(&"nn") {
            return None;
        }
        (*f.get("s")?, *f.get("a")?)
    } else {
        (raw.get(..2)?, raw.get(2..)?)
    };
    if !matches!(device, "FX" | "FY" | "FD")
        || address.is_empty()
        || !address.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    address.parse().ok()
}

pub(crate) struct Actual {
    // A K_1 actual may be legal as A16s and illegal as Ar32. Only the
    // interpretation used by an executed instruction can produce a stop.
    typed: Vec<(Code, Result<Arg>)>,
}

impl Actual {
    fn new(raw: &str, labels: &LabelShapes) -> Self {
        let typed = ["Abl", "A16", "A16u", "A16s", "A32", "A32u", "A32s", "Ar32"]
            .into_iter()
            .map(|s| {
                (
                    Code::parse(s).expect("registered LD scalar type"),
                    Arg::for_call(raw, s, false, labels),
                )
            })
            .collect();
        Self { typed }
    }

    pub(crate) fn operand(&self, code: Code) -> Result<&Arg> {
        self.typed
            .iter()
            .find(|(c, _)| *c == code)
            .ok_or_else(|| "unsupported call argument type".to_string())?
            .1
            .as_ref()
            .map_err(Clone::clone)
    }
}

/// Whether a run accepts this CALL/ECALL argument where the subroutine reads
/// or writes it with the given type. Static reports use the same rule.
pub fn call_argument_fits(ir: &TrialIr, raw: &str, type_code: &str, write: bool) -> bool {
    Arg::for_call(raw, type_code, write, &ir.labels).is_ok()
}

enum Argument {
    Direct(Arc<Actual>),
    Forward(usize),
}

pub(crate) struct Call {
    key: Result<TargetKey>,
    arguments: Vec<Argument>,
}

impl Call {
    pub(crate) fn compile(i: &Instruction, labels: &LabelShapes) -> Self {
        let (program, pointer) = if matches!(i.operation.as_str(), "ECALL" | "EFCALL") {
            let raw = &i.operands[0].operand;
            let name = fields(raw, "c")
                .filter(|f| f.get("s") == Some(&"String"))
                .and_then(|f| f.get("t")?.strip_prefix('"')?.strip_suffix('"'))
                .map(|s| Some(s.to_string()))
                .ok_or_else(|| format!("program_name_unreadable: {raw}"));
            (name, 1)
        } else {
            (Ok(None), 0)
        };
        Self {
            key: program.map(|p| (p, i.operands[pointer].operand.clone())),
            arguments: i.operands[pointer + 1..]
                .iter()
                .map(|a| {
                    if let Some(index) = function_slot(&a.operand) {
                        Argument::Forward(index)
                    } else {
                        Argument::Direct(Arc::new(Actual::new(&a.operand, labels)))
                    }
                })
                .collect(),
        }
    }

    fn bind(&self, parent: &Frame) -> Result<Frame> {
        self.arguments
            .iter()
            .map(|arg| match arg {
                Argument::Direct(actual) => Ok(Arc::clone(actual)),
                Argument::Forward(n) => parent
                    .get(*n)
                    .cloned()
                    .ok_or_else(|| format!("function_device_unbound: {n}")),
            })
            .collect()
    }
}

enum Target {
    Rows(Vec<Row>),
    Stop(String),
}

pub(crate) struct Subroutines {
    targets: BTreeMap<TargetKey, Target>,
    interrupts: BTreeMap<(String, u16), Result<Vec<Row>>>,
    depth: usize,
    limit: usize,
    available: bool,
}

impl Subroutines {
    pub(crate) fn compile(
        doc: &TrialIr,
        blocks: &[Vec<Row>],
        mut compile_row: impl FnMut(&gx3sim_ir::Row) -> Result<Row>,
    ) -> Result<Self> {
        let mut result = Self {
            targets: BTreeMap::new(),
            interrupts: BTreeMap::new(),
            depth: 0,
            limit: 0,
            available: false,
        };
        let mut bodies: BTreeMap<&str, Vec<&gx3sim_ir::Row>> = BTreeMap::new();
        for row in &doc.rows {
            bodies.entry(&row.key.0).or_default().push(row);
        }
        for body in bodies.values_mut() {
            body.sort_by(|a, b| {
                a.position
                    .partial_cmp(&b.position)
                    .unwrap()
                    .then_with(|| a.key.1.cmp(&b.key.1))
            });
        }
        // Keep dormant interrupt bodies separate from the scan schedule.
        // A compilation failure is reported when that request is delivered.
        let names: BTreeMap<_, _> = doc
            .plan
            .sheets
            .iter()
            .filter(|s| s.language == "LD")
            .filter_map(|s| Some((s.key.0.as_str(), s.program_name.as_ref()?)))
            .collect();
        for (body, rows) in &bodies {
            let Some(name) = names.get(body) else {
                continue;
            };
            for (start, source) in rows.iter().enumerate() {
                for (pointer, _) in &source.pointers {
                    let number = pointer
                        .strip_prefix('I')
                        .or_else(|| pointer.strip_prefix("d{s=I:a=")?.strip_suffix(":vt=nn}"))
                        .and_then(|s| s.parse::<u16>().ok())
                        .filter(|&n| n < 1024);
                    let Some(number) = number else { continue };
                    let key = ((*name).clone(), number);
                    let entry = match result.interrupts.entry(key) {
                        std::collections::btree_map::Entry::Occupied(mut known) => {
                            *known.get_mut() =
                                Err(format!("interrupt_target_unresolved: {pointer}"));
                            continue;
                        }
                        std::collections::btree_map::Entry::Vacant(entry) => entry,
                    };
                    let mut prepare = || -> Result<Vec<Row>> {
                        let mut prepared = Vec::new();
                        for r in &rows[start..] {
                            let row = compile_row(r)?;
                            let end = row.ends_interrupt();
                            prepared.push(row);
                            if end {
                                break;
                            }
                        }
                        resolve_targets(&mut prepared);
                        Ok(prepared)
                    };
                    entry.insert(prepare());
                }
            }
        }
        let Some(spec) = &doc.subroutines else {
            return Ok(result);
        };
        result.available = true;
        result.depth = spec.depth;
        result.limit = spec.limit;
        let bindings: BTreeMap<_, _> = spec
            .targets
            .iter()
            .map(|t| ((t.program.clone(), t.pointer.clone()), t))
            .collect();
        let mut pending: VecDeque<_> = blocks
            .iter()
            .flatten()
            .flat_map(Row::calls)
            .filter_map(|c| c.key.as_ref().ok().cloned())
            .collect();
        let mut deferred: VecDeque<_> = result
            .interrupts
            .values()
            .filter_map(|body| body.as_ref().ok())
            .flatten()
            .flat_map(Row::calls)
            .filter_map(|s| s.key.as_ref().ok().cloned())
            .collect();
        while let Some((key, required)) = pending
            .pop_front()
            .map(|k| (k, true))
            .or_else(|| deferred.pop_front().map(|k| (k, false)))
        {
            if result.targets.contains_key(&key) {
                continue;
            }
            let mut compile_target = || -> Result<Target> {
                let binding = bindings
                    .get(&key)
                    .ok_or_else(|| format!("missing subroutine binding: {key:?}"))?;
                let target = if let Some(row_key) = &binding.row {
                    let body = bodies
                        .get(row_key.0.as_str())
                        .ok_or("missing subroutine body")?;
                    let start = body
                        .iter()
                        .position(|r| r.key == *row_key)
                        .ok_or("missing subroutine row")?;
                    let mut prepared = Vec::new();
                    for source in &body[start..] {
                        let row = compile_row(source)?;
                        let queue = if required {
                            &mut pending
                        } else {
                            &mut deferred
                        };
                        queue.extend(row.calls().filter_map(|c| c.key.as_ref().ok().cloned()));
                        let end = row.ends_body();
                        prepared.push(row);
                        if end {
                            break;
                        }
                    }
                    resolve_targets(&mut prepared);
                    Target::Rows(prepared)
                } else {
                    Target::Stop(binding.stop.clone().ok_or("missing subroutine target")?)
                };
                Ok(target)
            };
            let target = match compile_target() {
                Ok(t) => t,
                Err(e) if !required => Target::Stop(e),
                Err(e) => return Err(e),
            };
            result.targets.insert(key, target);
        }
        Ok(result)
    }

    pub(crate) fn run(
        &self,
        main: &[Row],
        mem: &mut Memory,
        edges: &mut [bool],
        nonexecuting: bool,
    ) -> Result<()> {
        let result = self.execute(main, mem, edges, nonexecuting, false);
        mem.frame.clear();
        result
    }

    pub(crate) fn interrupt(
        &self,
        name: &str,
        number: u16,
        mem: &mut Memory,
        edges: &mut [bool],
    ) -> Result<bool> {
        if number >= 1024 {
            return Err(format!("interrupt_pointer_out_of_range: I{number}"));
        }
        if !mem.interrupts_enabled || !mem.control.allows(number) {
            return Ok(false);
        }
        let rows = self
            .interrupts
            .get(&(name.into(), number))
            .ok_or_else(|| format!("interrupt_target_unresolved: {name}/I{number}"))?
            .as_ref()
            .map_err(Clone::clone)?;
        // The interrupt starts in the block of the program it interrupts, and that program goes on in its own block.
        let block = mem.file_register_block();
        let result = self.execute(rows, mem, edges, false, true);
        mem.select_file_register_block(block.into())?;
        mem.frame.clear();
        result.map(|_| true)
    }

    fn execute<'a>(
        &'a self,
        main: &'a [Row],
        mem: &mut Memory,
        edges: &mut [bool],
        nonexecuting: bool,
        interrupt: bool,
    ) -> Result<()> {
        struct Cursor<'a> {
            rows: &'a [Row],
            row: usize,
            finished_rows: usize,
            state: RowState,
            loops: BodyLoop,
            nonexecuting: bool,
            caller_frame: Frame,
        }
        let mut stack = vec![Cursor {
            rows: main,
            row: 0,
            finished_rows: 0,
            state: RowState::default(),
            loops: BodyLoop::default(),
            nonexecuting,
            caller_frame: vec![],
        }];
        loop {
            let in_call = stack.len() > 1;
            let current = stack.last_mut().unwrap();
            let Some(row) = current.rows.get(current.row) else {
                current.loops.finish()?;
                return if in_call {
                    Err("ret_missing".into())
                } else if interrupt {
                    Err("iret_missing".into())
                } else {
                    Ok(())
                };
            };
            let limit = if in_call { self.limit } else { 100_000 };
            if current.finished_rows >= limit {
                return Err("jump_loop_limit".into());
            }
            let flow = if current.nonexecuting {
                row.nonexecuted(mem, edges)?
            } else {
                row.resume(mem, edges, &mut current.state)?
            };
            if matches!(flow, RowFlow::GoEnd(_)) && interrupt && !in_call {
                return Err("goend_context".into());
            }
            if let Some(next) =
                current
                    .loops
                    .next(&flow, current.row, current.rows.len(), mem, in_call)?
            {
                current.row = next;
                // The loops have a limit of their own.
                if !current.loops.is_open() {
                    current.finished_rows += 1;
                }
                current.state.advance();
                continue;
            }
            match flow {
                RowFlow::Next | RowFlow::Jump(_) | RowFlow::Loop(_) | RowFlow::GoEnd(_) => {
                    unreachable!()
                }
                RowFlow::InterruptReturn if interrupt && !in_call => return Ok(()),
                RowFlow::InterruptReturn => return Err("iret_without_interrupt".into()),
                RowFlow::End if interrupt && !in_call => return Err("iret_missing".into()),
                RowFlow::Return if !in_call => return Err("ret_without_call".into()),
                RowFlow::Return => {
                    mem.frame = stack.pop().unwrap().caller_frame;
                }
                RowFlow::End if in_call => return Err("fend_in_subroutine".into()),
                RowFlow::End => return Ok(()),
                RowFlow::Call(site, nonexecuting) => {
                    if !self.available {
                        return Err("subroutine_unavailable".into());
                    }
                    let key = site.key.as_ref().map_err(Clone::clone)?;
                    let frame = site.bind(&mem.frame)?;
                    let rows = match self.targets.get(key).ok_or("missing subroutine target")? {
                        Target::Stop(reason) => {
                            return Err(format!("subroutine_unresolved: {key:?}: {reason}"))
                        }
                        Target::Rows(rows) => rows,
                    };
                    if stack.len() > self.depth {
                        return Err(format!("subroutine_depth: {}", key.1));
                    }
                    stack.push(Cursor {
                        rows,
                        row: 0,
                        finished_rows: 0,
                        state: RowState::default(),
                        loops: BodyLoop::default(),
                        nonexecuting,
                        caller_frame: std::mem::replace(&mut mem.frame, frame),
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::Scalar;

    /// The place of an argument is used for reading and writing alike.
    #[test]
    fn an_array_element_of_an_fb_instance_is_no_call_argument() {
        let labels: LabelShapes = serde_json::from_value(serde_json::json!({
            "declarations": {"_lid/20/1": [4, [[0, 3]]], "_lid/20/2": [4, []]},
            "fb_tables": [], "member_locations": [], "member_at": []
        }))
        .unwrap();
        let own = |row: i32| format!("I{{b=l{{id=_lid/10/1}}:m=l{{id=_lid/20/{row}}}}}");
        let element = format!("A{{a={}:i=[c{{s=K_1:v=2:t=2:si=s}}]}}", own(1));
        assert!(Arg::for_ld(&element, "A16s", false, &labels).is_ok());
        let actual = Actual::new(&element, &labels);
        for code in ["Abl", "A16", "A16u", "A16s", "A32", "A32u", "A32s", "Ar32"] {
            let error = actual.operand(Code::parse(code).unwrap()).unwrap_err();
            assert!(error.starts_with("unsupported LD label shape"), "{code}: {error}");
        }
        // A single value of the instance still goes both ways.
        let actual = Actual::new(&own(2), &labels);
        let value = actual.operand(Code::parse("A16s").unwrap()).unwrap();
        let mut memory = Memory::default();
        memory.write(value, Scalar::Int(7)).unwrap();
        assert_eq!(memory.read(value), Ok(Scalar::Int(7)));
    }
}
