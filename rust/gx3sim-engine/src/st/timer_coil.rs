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

#[cfg(test)]
mod tests {
    use super::super::StProgram;
    use crate::memory::Memory;
    use serde_json::{json, Value};

    /// `<callee>(SM400, CC9, 5);` as the reader makes it, with a change.
    fn run(callee: &str, change: impl FnOnce(&mut Value)) -> Result<(u32, bool, bool), String> {
        let argument = |start: usize, end: usize, kind: &str, value: &str| {
            json!({"kind": "argument", "start": start, "end": end, "value": "", "children": [
                {"kind": kind, "start": start, "end": end, "value": value, "children": []}]})
        };
        let bound = |index: usize, start: usize, end: usize, row: i64, name: &str, operand: &str, code: &str| {
            json!({"index": index, "kind": "argument", "formal_name_written": "", "start": start, "end": end,
                "direction": "input", "formal_row": row, "formal_name": name, "formal_class": "", "actual_source": [],
                "move_position": 3 + index, "actual_operand": operand, "move_types": [code, code]})
        };
        let call = json!({"start": 0, "end": 20, "callee": callee, "status": "bound", "reason": "", "callee_table": "F",
            "frame_start": 2, "funcall_position": 6, "frame_end": 7, "result_reads": [], "formal_rows": [-2, 1, 2],
            "result_uses": [], "result_types": [], "callee_pou": "77", "callee_origin": "external", "eno_reads": [],
            "eno_types": [], "arguments": [bound(0, 6, 11, -2, "EN", "SM400", "Abl"),
                bound(1, 13, 16, 1, "Coil", "d{s=CC:a=9:vt=nn}", "Abl"),
                bound(2, 18, 19, 2, "Value", "c{s=K_1:v=5:si=s}", "A16")]});
        let models = json!({"call": "st-calls-provisional-1", "constant": "st-constants-provisional-1",
            "control": "st-control-provisional-1", "empty": "st-empty-provisional-1",
            "function": "st-user-functions-provisional-1", "operator": "st-operators-provisional-1"});
        let control = json!({"accumulator": {"conditional": [], "end_instructions": 0, "instructions": 3, "status": "on"},
            "conditions": [], "status": "bound", "transfers": []});
        let mut body = json!({
            "name": "coil", "table": "P", "version": gx3sim_ir::st::BODY_VERSION, "models": models,
            "statements": [{"kind": "call_statement", "start": 0, "end": 20, "value": "", "children": [
                {"kind": "call", "start": 0, "end": 20, "value": "", "children": [
                    {"kind": "name", "start": 0, "end": 5, "value": callee, "children": []},
                    argument(6, 11, "name", "SM400"), argument(13, 16, "name", "CC9"), argument(18, 19, "number", "5")]}]}],
            "operators": {"status": "bound", "operators": [], "construct_operations": [], "constructs": [],
                "assignments": [], "control": control},
            "calls": {"status": "bound", "implicit_calls": [], "implicit_frames": [], "temporaries": null, "calls": [call]},
            "labels": [], "members": [], "devices": [[6, 11, "SM400"], [13, 16, "d{s=CC:a=9:vt=nn}"]], "shapes": {},
            "lines": [0], "source": format!("{callee}(SM400, CC9, 5);")
        });
        change(&mut body);
        let labels = serde_json::from_value(json!({"declarations": {}, "fb_tables": [], "member_locations": [], "member_at": []}))
            .unwrap();
        let program = StProgram::compile_function(&serde_json::from_value(body).unwrap(), &labels, &[], &[], None)?;
        let mut memory = Memory::default();
        program.run(&mut memory, &mut [])?;
        Ok(memory.timing_image("C9"))
    }

    #[test]
    fn a_coil_that_differs_from_its_binding_or_its_function_is_refused() {
        assert_eq!(run("OUT_C", |_| ()), Ok((1, false, true)));
        let coil = |saved: &'static str| {
            move |body: &mut Value| body["calls"]["calls"][0]["arguments"][1]["actual_operand"] = saved.into()
        };
        // Saved for another counter than the source names.
        assert!(run("OUT_C", coil("d{s=CC:a=8:vt=nn}")).unwrap_err().contains("ST timer label differs"));
        // A counter given to OUT_T, and a timer to OUT_C.
        assert!(run("OUT_T", |_| ()).unwrap_err().contains("OUT_T does not take the label"));
        let timer = |body: &mut Value| {
            coil("d{s=TC:a=9:vt=nn}")(body);
            body["devices"][1][2] = "d{s=TC:a=9:vt=nn}".into();
        };
        assert!(run("OUT_C", timer).unwrap_err().contains("OUT_C does not take the label"));
        // The value of a counter, where the coil has to be.
        let value = |body: &mut Value| body["calls"]["calls"][0]["arguments"][1]["move_types"] = json!(["A16", "A16"]);
        assert!(run("OUT_C", value).unwrap_err().contains("ST timer binding differs"));
    }
}
