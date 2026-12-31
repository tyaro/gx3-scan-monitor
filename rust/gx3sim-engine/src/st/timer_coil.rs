//! `OUT_T(EN, timer, setting);` and `OUT_C(EN, counter, setting);` written as ST statements.
//! EN is the coil: the timer or counter runs as it does under an OUT of a ladder.
use super::frame::StMemory;
use super::{Compiler, Result};
use crate::memory::{Arg, TimedDevice};
use crate::st_expression::Expression;
use gx3sim_ir::st::{StCallBinding, StNode};

pub(super) struct TimerCoil {
    enable: Expression,
    timer: String,
    kind: TimedDevice,
    setting: Expression,
    double: bool,
}

impl TimerCoil {
    pub(super) fn run(&self, caller: &mut impl StMemory) -> Result<()> {
        let memory = caller.shared_memory()?;
        let on = self.enable.read(memory)?.bit()?;
        let setting = self.setting.read(memory)?.integer()?;
        let setting = if self.double { i64::from(setting as u32) } else { setting };
        memory.timer_coil(&self.timer, self.kind, on, setting, false)?;
        Ok(())
    }
}

impl Compiler<'_> {
    pub(super) fn timer_coil(&mut self, call: &StNode, binding: &StCallBinding) -> Result<TimerCoil> {
        let [callee, enable, target, setting] = call.children.as_slice() else {
            return Err("invalid ST timer arguments".into());
        };
        let [en, timer, value] = binding.arguments.as_slice() else {
            return Err("invalid ST timer bindings".into());
        };
        // The form of the library with a 32-bit setting.
        let double = value.move_types.as_slice() == ["A32", "A32"];
        let code = if double { "A32" } else { "A16" };
        // A label is the timer itself; the coil of a label or a device is a bit.
        let bit = timer.move_types.as_slice() == ["Abl", "Abl"];
        if call.kind != "call"
            || callee.kind != "name"
            || !callee.value.eq_ignore_ascii_case(&binding.callee)
            || binding.status != "bound"
            || binding.callee_origin != "external"
            || !binding.result_reads.is_empty()
            || !binding.eno_reads.is_empty()
            || ![(enable, en, -2, "Abl"), (target, timer, 1, if bit { "Abl" } else { "Ast" }), (setting, value, 2, code)]
                .into_iter()
                .all(|(syntax, actual, row, code)| {
                    syntax.kind == "argument"
                        && syntax.children.len() == 1
                        && (actual.start, actual.end) == (syntax.start, syntax.end)
                        && actual.formal_row == row
                        && actual.direction == "input"
                        && actual.move_types.as_slice() == [code, code]
                })
        {
            return Err("ST timer binding differs".into());
        }
        if !self.call_stack.is_empty() {
            return Err("ST OUT_T and OUT_C in a function are unsupported".into());
        }
        let enable = self.call_input(&enable.children[0], "Abl", en)?;
        let setting = self.call_input(&setting.children[0], code, value)?;
        let (raw, _) = self.name_binding(&target.children[0])?;
        if raw != timer.actual_operand {
            return Err("ST timer label differs".into());
        }
        let label = self.bound_label(raw)?;
        let owner = if bit { Arg::coil_owner(&label, self.labels)? } else { label };
        let arg = Arg::for_ld(&owner, "Abl", true, self.labels)?;
        let (name, kind) = arg.timer().ok_or_else(|| format!("timer_label_unresolved: {raw}"))?;
        if kind.counter() != binding.callee.eq_ignore_ascii_case("OUT_C") {
            return Err(format!("{} does not take the label {raw}", binding.callee));
        }
        Ok(TimerCoil { enable, timer: name.to_owned(), kind, setting, double })
    }
}
