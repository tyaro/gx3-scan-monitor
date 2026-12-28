//! Saved SFC control devices, normal steps and LD Zoom execution.
use super::{Arg, Logic, Memory, Rail, Result, Row, RowFlow, RowState, Scalar};
use crate::memory::{TransferValue, UnwrittenValue};
use gx3sim_ir::{sfc::Diagram, Instruction, Key, LabelShapes};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Clone, Copy)]
struct Device {
    block: Option<u32>,
    step: Option<u32>,
    width: u32,
}
fn decimal(s: &str) -> Option<u32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        None
    } else {
        s.parse().ok()
    }
}
fn number(raw: &str, prefix: &str) -> Option<u32> {
    decimal(raw.strip_prefix(prefix)?.strip_suffix(":vt=nn}")?)
}
fn device(raw: &str) -> Option<Device> {
    if let Some(n) = number(raw, "d{s=SfcBL:a=") {
        return Some(Device {
            block: Some(n),
            step: None,
            width: 1,
        });
    }
    let (block, element, view) = if let Some(s) = raw.strip_prefix("B{b=d{s=SfcBLs:a=") {
        let (n, s) = s.split_once(":vt=nn}:e=")?;
        let (e, v) = s.strip_suffix('}')?.rsplit_once(":vt=")?;
        (Some(decimal(n)?), e, Some(v))
    } else {
        (None, raw, None)
    };
    let (s, width) = if let Some(s) = element.strip_prefix("M{b=") {
        let (s, w) = s.strip_suffix("}}")?.split_once(":m=c{s=Ks:v=")?;
        (
            s,
            match w {
                "4" => 16,
                "8" => 32,
                _ => return None,
            },
        )
    } else {
        (element, 1)
    };
    if view.is_some_and(|v| {
        v != match width {
            16 => "i",
            32 => "d",
            _ => "b",
        }
    }) {
        return None;
    }
    Some(Device {
        block,
        step: Some(number(s, "d{s=SfcS:a=")?),
        width,
    })
}

enum Command {
    Contact(Logic, bool),
    Set(bool),
    Pause(bool),
    Move(Arg, Option<Arg>),
    Select(Arg),
    Transition,
}
pub(super) struct Operation {
    reference: Option<Device>,
    command: Command,
    pulse: bool,
}
impl Operation {
    pub(super) fn compile(
        i: &Instruction,
        types: &[&str],
        labels: &LabelShapes,
    ) -> Result<(Self, &'static str)> {
        let op = i.operation.as_str();
        let ld = i.ld_operation.as_str();
        let cond = i.condition.as_str();
        let reference = i.operands.first().and_then(|v| device(&v.operand));
        let arg =
            |pos: usize, write| Arg::for_ld(&i.operands[pos].operand, types[pos], write, labels);
        let command = if i.ld_category == "ct"
            && cond == "a"
            && types == ["Abl"]
            && reference.is_some_and(|r| r.width == 1)
            && matches!((ld, op), ("a", "A") | ("b", "B"))
        {
            Command::Contact(
                match i.logic_type.as_str() {
                    "l" => Logic::Load,
                    "a" => Logic::And,
                    "o" => Logic::Or,
                    _ => return Err("invalid SFC contact".into()),
                },
                op == "B",
            )
        } else if i.ld_category == "cl" && i.logic_type.is_empty() {
            match (ld, op, cond, types) {
                ("TRAN", "TRAN", "", []) => Command::Transition,
                ("BRSET", "BRSET", "a", ["A16s"]) => Command::Select(arg(0, false)?),
                ("SET", "SET", "a", ["Abl"]) | ("RST", "RST", "a", ["Abl"])
                    if reference.is_some_and(|r| r.width == 1) =>
                {
                    Command::Set(op == "SET")
                }
                ("PAUSE", "PAUSE", "a", ["Abl"]) | ("RSTART", "RSTART", "a", ["Abl"])
                    if reference.is_some_and(|r| r.step.is_none()) =>
                {
                    Command::Pause(op == "PAUSE")
                }
                (_, _, "a" | "p", _) => {
                    let r = reference.ok_or("invalid SFC packed operand")?;
                    let mnemonic = match (r.width, op, types) {
                        (16, "MOV", ["A16", "A16"]) => "MOV",
                        (32, "MOV", ["A32", "A32"]) => "DMOV",
                        (16, "BMOV", ["A16", "A16", "A16"]) => "BMOV",
                        _ => return Err("invalid SFC transfer shape".into()),
                    };
                    if ld.strip_suffix(if cond == "p" { "P" } else { "" }) != Some(mnemonic) {
                        return Err("invalid SFC transfer mnemonic".into());
                    }
                    Command::Move(
                        if op == "BMOV" {
                            Arg::word_block(&i.operands[1].operand, "A16", true, labels)?
                        } else {
                            arg(1, true)?
                        },
                        if op == "BMOV" {
                            Some(arg(2, false)?)
                        } else {
                            None
                        },
                    )
                }
                _ => return Err("invalid SFC control".into()),
            }
        } else {
            return Err("invalid SFC category".into());
        };
        let model = match command {
            Command::Contact(..) => "sfc_contact",
            Command::Transition => "sfc_transition",
            _ => "sfc_control",
        };
        Ok((
            Self {
                reference,
                command,
                pulse: cond == "p",
            },
            model,
        ))
    }

    pub(super) fn run(
        &self,
        mem: &mut Memory,
        rail: &mut Rail,
        disabled: bool,
        edge: impl FnOnce(bool) -> bool,
    ) -> Result<()> {
        let state = &mem.sfc;
        let n = self
            .reference
            .and_then(|r| r.block)
            .unwrap_or(state.selected);
        let block = state.blocks.get(&n);
        let step = self.reference.and_then(|r| r.step);
        if let Command::Contact(logic, neg) = self.command {
            let on = n <= 319
                && step.is_none_or(|s| s <= 511)
                && (neg
                    != block.is_some_and(|b| {
                        step.map_or(!b.active.is_empty(), |s| b.active.contains(&s))
                    }));
            return rail.combine(logic, on && !disabled);
        }
        let power = rail.get()?;
        if matches!(self.command, Command::Transition) {
            if !state.in_transition {
                return Err(if state.loaded {
                    "sfc_transition_context: TRAN"
                } else {
                    "sfc_unavailable: TRAN"
                }
                .into());
            }
            mem.sfc.result = Some(power);
            return Ok(());
        }
        if !(if self.pulse { edge(power) } else { power }) {
            return Ok(());
        }
        if let Command::Move(target, count) = &self.command {
            let r = self.reference.unwrap();
            if r.block.is_some() && (n > 319 || step.unwrap() > 511) {
                return Err("sfc_device_range".into());
            }
            let words = if let Some(c) = count {
                mem.read(c)?.integer()? as u32
            } else {
                1
            };
            let mut writes = Vec::new();
            for i in 0..words {
                let value = packed(block, n, r, 16 * i, count.is_some());
                let dest = if count.is_some() {
                    mem.block_word_arg(target, i)?
                } else {
                    target.clone()
                };
                writes.push((dest, value));
            }
            for (dest, value) in writes {
                mem.write_transfer(&dest, value)?;
            }
            return Ok(());
        }
        if !state.loaded {
            return Err("sfc_unavailable".into());
        }
        if let Command::Select(source) = &self.command {
            let selected = mem.read(source)?.integer()?;
            let selected =
                u32::try_from(selected).map_err(|_| format!("sfc_unknown_block: {selected}"))?;
            if !state.blocks.contains_key(&selected) {
                return Err(format!("sfc_unknown_block: {selected}"));
            }
            mem.sfc.selected = selected;
            return Ok(());
        }
        let b = block.ok_or_else(|| format!("sfc_unknown_block: {n}"))?;
        let clear = match self.command {
            Command::Set(false) => step.is_none_or(|number| b.active.contains(&number)),
            Command::Pause(true) => {
                !b.paused && !mem.read(&Arg::parse("SM325", "Abl", false)?)?.bit()?
            }
            _ => false,
        };
        if let Some(s) = step {
            if !b.outputs.contains_key(&s) {
                return Err(format!("sfc_unknown_step: {s}"));
            }
        }
        if clear {
            clear_outputs(mem, n, step)?;
        }
        let b = mem.sfc.blocks.get_mut(&n).unwrap();
        match (&self.command, step) {
            (Command::Set(true), Some(s)) => {
                b.active.insert(s);
            }
            (Command::Set(false), Some(s)) => {
                if b.active.remove(&s) && b.active.is_empty() {
                    b.paused = false;
                }
            }
            (Command::Set(true), None) => b.start(),
            (Command::Set(false), None) => {
                b.active.clear();
                b.paused = false;
                b.held = true;
            }
            (Command::Pause(p), None) => b.paused = *p,
            _ => unreachable!(),
        }
        Ok(())
    }
}

fn packed(
    block: Option<&BlockState>,
    number: u32,
    r: Device,
    offset: u32,
    bulk: bool,
) -> TransferValue {
    let Some(b) = block else {
        return TransferValue::Scalar(Scalar::Int(0));
    };
    let step = r.step.unwrap();
    if r.block.is_some() && !b.outputs.contains_key(&step) {
        return if bulk {
            TransferValue::Unknown(UnwrittenValue::partial(format!("BL{number}:S{step}"), 0, 0))
        } else {
            TransferValue::Scalar(Scalar::Int(0))
        };
    }
    let start = u64::from(step) + u64::from(offset);
    let width = if bulk { 16 } else { u64::from(r.width) };
    let bits = b
        .active
        .iter()
        .map(|&i| u64::from(i))
        .filter(|&i| start <= i && i < start + width)
        .fold(0, |v, i| v | (1u64 << (i - start)));
    let end = u64::from(*b.outputs.last_key_value().unwrap().0) + 1;
    if (r.block.is_none() || bulk) && start + width > end {
        let known = end.saturating_sub(start).min(width);
        return TransferValue::Unknown(UnwrittenValue::partial(
            format!("BL{number}:S{start}"),
            (1 << known) - 1,
            bits,
        ));
    }
    TransferValue::Scalar(Scalar::Int(bits as i64))
}
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
struct BlockState {
    initial: Vec<u32>,
    active: BTreeSet<u32>,
    paused: bool,
    /// RST of the block ran after the last scan of the SFC program: block 0 does not start by itself.
    #[serde(default)]
    held: bool,
    outputs: BTreeMap<u32, Vec<Arg>>,
}
impl BlockState {
    fn start(&mut self) {
        if self.active.is_empty() {
            self.active.extend(self.initial.iter().copied());
        }
    }
}
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct State {
    loaded: bool,
    selected: u32,
    result: Option<bool>,
    in_transition: bool,
    blocks: BTreeMap<u32, BlockState>,
}
fn clear_outputs(mem: &mut Memory, n: u32, step: Option<u32>) -> Result<()> {
    let b = &mem.sfc.blocks[&n];
    let args: Vec<_> = match step {
        Some(number) => b.outputs[&number].clone(),
        None => b
            .active
            .iter()
            .flat_map(|s| b.outputs[s].iter().cloned())
            .collect(),
    };
    for a in args {
        mem.write(&a, Scalar::Bool(false))?;
    }
    Ok(())
}
enum Condition {
    Direct(Arg),
    Zoom(Vec<Row>),
}
struct GraphStep {
    number: u32,
    actions: Vec<Row>,
    condition: Condition,
    target: Option<u32>,
}
pub(crate) struct Program {
    auto: bool,
    blocks: BTreeMap<u32, Vec<GraphStep>>,
}
impl Program {
    pub(crate) fn compile(
        graph: &Diagram,
        mem: &mut Memory,
        mut compile: impl FnMut(&Key) -> Result<Row>,
    ) -> Result<Self> {
        let mut blocks = BTreeMap::new();
        for block in &graph.blocks {
            if block.number > 319 || blocks.contains_key(&block.number) || block.steps.is_empty() {
                return Err("invalid SFC block".into());
            }
            let mut steps = Vec::new();
            let mut state = BlockState::default();
            for s in &block.steps {
                if s.number > 511
                    || state.outputs.contains_key(&s.number)
                    || s.target
                        .is_some_and(|t| !block.steps.iter().any(|s| s.number == t))
                {
                    return Err("invalid SFC diagram step".into());
                }
                if s.initial {
                    state.initial.push(s.number);
                }
                let actions = s
                    .action
                    .iter()
                    .map(&mut compile)
                    .collect::<Result<Vec<_>>>()?;
                let outputs = actions
                    .iter()
                    .flat_map(|r| r.steps.iter())
                    .filter_map(|step| {
                        if let super::Op::Coil(a) = &step.op {
                            Some(a.clone())
                        } else {
                            None
                        }
                    })
                    .collect();
                state.outputs.insert(s.number, outputs);
                let condition = match &s.condition {
                    gx3sim_ir::sfc::Condition::Direct(raw) => {
                        Condition::Direct(Arg::parse(raw, "Abl", false)?)
                    }
                    gx3sim_ir::sfc::Condition::Zoom(keys) => {
                        let rows = keys.iter().map(&mut compile).collect::<Result<Vec<_>>>()?;
                        let transitions = rows.iter().flat_map(|row| &row.steps).filter(|step| {
                            matches!(&step.op, super::Op::Sfc(op) if matches!(op.command, Command::Transition))
                        }).count();
                        if transitions != 1 {
                            return Err("SFC transition Zoom must contain one TRAN".into());
                        }
                        Condition::Zoom(rows)
                    }
                };
                steps.push(GraphStep {
                    number: s.number,
                    actions,
                    condition,
                    target: s.target,
                });
            }
            mem.sfc.blocks.insert(block.number, state);
            blocks.insert(block.number, steps);
        }
        mem.sfc.loaded = true;
        Ok(Self {
            auto: graph.auto_start_block0,
            blocks,
        })
    }
    pub(crate) fn scan(&self, mem: &mut Memory, edges: &mut [bool]) -> Result<()> {
        let run_rows = |rows: &[Row], mem: &mut Memory, edges: &mut [bool]| -> Result<()> {
            for row in rows {
                if !matches!(
                    row.resume(mem, edges, &mut RowState::default())?,
                    RowFlow::Next
                ) {
                    return Err("unsupported control flow in SFC Zoom".into());
                }
            }
            Ok(())
        };
        let result = (|| {
            for (&n, steps) in &self.blocks {
                let b = mem.sfc.blocks.get_mut(&n).unwrap();
                if !std::mem::take(&mut b.held) && n == 0 && self.auto {
                    b.start();
                }
                if b.paused {
                    continue;
                }
                let mut pending: VecDeque<_> = steps
                    .iter()
                    .filter(|s| b.active.contains(&s.number))
                    .map(|s| s.number)
                    .collect();
                let mut visited = 0;
                while let Some(number) = pending.pop_front() {
                    visited += 1;
                    if visited > 100_000 {
                        return Err(format!("sfc_transition_limit: {n}"));
                    }
                    if !mem.sfc.blocks[&n].active.contains(&number) {
                        continue;
                    }
                    mem.sfc.selected = n;
                    let s = steps.iter().find(|s| s.number == number).unwrap();
                    run_rows(&s.actions, mem, edges)?;
                    let cross = match &s.condition {
                        Condition::Direct(arg) => mem.read(arg)?.bit()?,
                        Condition::Zoom(rows) => {
                            mem.sfc.result = None;
                            mem.sfc.in_transition = true;
                            run_rows(rows, mem, edges)?;
                            mem.sfc.in_transition = false;
                            mem.sfc.result.ok_or("sfc_transition_missing")?
                        }
                    };
                    if !cross {
                        continue;
                    }
                    clear_outputs(mem, n, Some(number))?;
                    let b = mem.sfc.blocks.get_mut(&n).unwrap();
                    b.active.remove(&number);
                    if let Some(target) = s.target {
                        b.active.insert(target);
                        if mem.read(&Arg::parse("SM323", "Abl", false)?)?.bit()?
                            && !pending.contains(&target)
                        {
                            pending.push_back(target)
                        }
                    } else {
                        if !b.active.is_empty()
                            && mem.read(&Arg::parse("SM328", "Abl", false)?)?.bit()?
                        {
                            continue;
                        }
                        clear_outputs(mem, n, None)?;
                        let b = mem.sfc.blocks.get_mut(&n).unwrap();
                        b.active.clear();
                        b.paused = false;
                        break;
                    }
                }
            }
            Ok(())
        })();
        mem.sfc.selected = 0;
        mem.sfc.in_transition = false;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_0_stays_inactive_while_its_reset_is_on() {
        let coil = |raw: &str| Arg::parse(raw, "Abl", false).unwrap();
        let program = Program {
            auto: true,
            blocks: BTreeMap::from([(
                0,
                vec![GraphStep { number: 0, actions: vec![], condition: Condition::Direct(coil("M0")), target: None }],
            )]),
        };
        let mut memory = Memory::default();
        memory.write(&coil("M0"), Scalar::Bool(false)).unwrap();
        let block = BlockState { initial: vec![0], outputs: BTreeMap::from([(0, vec![])]), ..Default::default() };
        memory.sfc.blocks.insert(0, block);
        memory.sfc.loaded = true;
        let reset = Operation {
            reference: device("d{s=SfcBL:a=0:vt=nn}"),
            command: Command::Set(false),
            pulse: false,
        };
        // The SFC program, then RST BL0 in the ladder. Whether the block is active at both places.
        let mut scan = |on: bool| {
            program.scan(&mut memory, &mut []).unwrap();
            let after_sfc = !memory.sfc.blocks[&0].active.is_empty();
            let mut rail = Rail { power: Some(on), blocks: vec![], memory: vec![] };
            reset.run(&mut memory, &mut rail, false, |power| power).unwrap();
            (after_sfc, !memory.sfc.blocks[&0].active.is_empty())
        };
        assert_eq!(scan(false), (true, true));
        assert_eq!(scan(true), (true, false));
        // As in the CPU simulator of GX Works3, the block does not come back while RST is ON.
        assert_eq!(scan(true), (false, false));
        assert_eq!(scan(false), (false, false));
        // It starts by itself after RST turns OFF.
        assert_eq!(scan(false), (true, true));
    }
}
