//! DATERD written as an ST statement: `DATERD(EN, d);` copies the CPU clock
//! (year, month, day, hour, minute, second, weekday) into d[0]..d[6] while EN
//! is TRUE. It reads the same clock as the LD and FBD forms, so the value does
//! not depend on SM213 or on SD210-SD216.
use super::frame::StMemory;
use super::{Compiler, Result};
use crate::memory::Arg;
use crate::st_expression::Expression;
use gx3sim_ir::st::{StCallBinding, StNode};

pub(super) struct ClockRead {
    enable: Expression,
    words: Box<[Arg; 7]>,
}

impl ClockRead {
    pub(super) fn run(&self, caller: &mut impl StMemory) -> Result<()> {
        let memory = caller.shared_memory()?;
        if self.enable.read(memory)?.bit()? {
            memory.clock_transfer(true, &self.words)?;
        }
        Ok(())
    }
}

impl Compiler<'_> {
    pub(super) fn clock_read(
        &mut self,
        call: &StNode,
        binding: &StCallBinding,
    ) -> Result<ClockRead> {
        let [callee, enable, target] = call.children.as_slice() else {
            return Err("invalid ST DATERD arguments".into());
        };
        let [en, d] = binding.arguments.as_slice() else {
            return Err("invalid ST DATERD bindings".into());
        };
        if call.kind != "call"
            || callee.kind != "name"
            || !callee.value.eq_ignore_ascii_case(&binding.callee)
            || binding.status != "bound"
            || binding.callee_origin != "external"
            || !binding.result_reads.is_empty()
            || !binding.eno_reads.is_empty()
            || ![
                (enable, en, -2, "input", "Abl"),
                (target, d, 1, "output", "Awa"),
            ]
            .into_iter()
            .all(|(syntax, actual, row, direction, code)| {
                syntax.kind == "argument"
                    && syntax.children.len() == 1
                    && (actual.start, actual.end) == (syntax.start, syntax.end)
                    && actual.formal_row == row
                    && actual.direction == direction
                    && actual.move_types.as_slice() == [code, code]
            })
        {
            return Err("ST DATERD binding differs".into());
        }
        if !self.call_stack.is_empty() {
            return Err("ST DATERD in a function is unsupported".into());
        }
        let enable = self.call_input(&enable.children[0], "Abl", en)?;
        let node = &target.children[0];
        if node.kind != "name" || !node.children.is_empty() {
            return Err("ST DATERD target is not a whole array label".into());
        }
        let (raw, _) = self.name_binding(node)?;
        if raw != d.actual_operand {
            return Err("ST DATERD target differs".into());
        }
        let label = self.bound_label(raw)?;
        let words = Arg::clock_words(&label, self.labels, true)?;
        Ok(ClockRead {
            enable,
            words: Box::new(words),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::StProgram;
    use crate::clock::CpuClock;
    use crate::memory::{Arg, Memory, Scalar};
    use gx3sim_ir::st::StBody;
    use gx3sim_ir::LabelShapes;

    /// The body the reader makes of `DATERD(TRUE, Now);` (or FALSE), with
    /// `Now : ARRAY[0..6] OF INT` as global label `_lid/G/3`.
    fn body(enable: bool) -> StBody {
        let (word, device) = if enable {
            ("TRUE", "SM400")
        } else {
            ("FALSE", "SM401")
        };
        let source = format!("DATERD({word}, Now);");
        let comma = 7 + word.len();
        let (now, end) = (comma + 2, comma + 5);
        let statement = serde_json::json!({"kind": "call_statement", "start": 0, "end": end + 1, "value": "",
            "children": [{"kind": "call", "start": 0, "end": end + 1, "value": "", "children": [
                {"kind": "name", "start": 0, "end": 6, "value": "DATERD", "children": []},
                {"kind": "argument", "start": 7, "end": comma, "value": "", "children": [
                    {"kind": "bool", "start": 7, "end": comma, "value": word, "children": []}]},
                {"kind": "argument", "start": now, "end": end, "value": "", "children": [
                    {"kind": "name", "start": now, "end": end, "value": "Now", "children": []}]}]}]});
        let arguments = serde_json::json!([
            {"index": 0, "kind": "argument", "formal_name_written": "", "start": 7, "end": comma,
             "direction": "input", "formal_row": -2, "formal_name": "EN", "formal_class": "",
             "move_position": 3, "actual_operand": device, "actual_source": [],
             "move_types": ["Abl", "Abl"]},
            {"index": 1, "kind": "argument", "formal_name_written": "", "start": now, "end": end,
             "direction": "output", "formal_row": 1, "formal_name": "d", "formal_class": "VAR_OUTPUT",
             "move_position": 6, "actual_operand": "_lid/G/3", "actual_source": [],
             "move_types": ["Awa", "Awa"]}]);
        let call = serde_json::json!({"start": 0, "end": end + 1, "callee": "DATERD", "status": "bound",
            "reason": "", "callee_table": "F", "frame_start": 2, "funcall_position": 4,
            "frame_end": 7, "result_reads": [], "formal_rows": [-2, 1], "result_uses": [],
            "result_types": [], "callee_pou": "77", "callee_origin": "external",
            "eno_reads": [], "eno_types": [], "arguments": arguments});
        let models = serde_json::json!({"call": "st-calls-provisional-1", "constant": "st-constants-provisional-1",
            "control": "st-control-provisional-1", "empty": "st-empty-provisional-1",
            "function": "st-user-functions-provisional-1", "operator": "st-operators-provisional-1"});
        let control = serde_json::json!({"accumulator": {"conditional": [], "end_instructions": 0,
            "instructions": 3, "status": "on"}, "conditions": [], "status": "bound", "transfers": []});
        serde_json::from_value(serde_json::json!({
            "name": "clock", "table": "P", "version": gx3sim_ir::st::BODY_VERSION,
            "models": models, "statements": [statement],
            "operators": {"status": "bound", "operators": [], "construct_operations": [],
                "constructs": [], "assignments": [], "control": control},
            "calls": {"status": "bound", "implicit_calls": [], "implicit_frames": [],
                "temporaries": null, "calls": [call]},
            "labels": [[now, end, "_lid/G/3"]], "members": [], "devices": [], "shapes": {},
            "lines": [0], "source": source
        }))
        .unwrap()
    }

    fn labels() -> LabelShapes {
        shaped(0, 7)
    }

    /// `Now` as an INT array of `count` elements from index `first`.
    fn shaped(first: i64, count: i64) -> LabelShapes {
        serde_json::from_value(serde_json::json!({
            "declarations": {"_lid/G/3": [4, [[first, count]]]},
            "fb_tables": [], "member_locations": [], "member_at": []
        }))
        .unwrap()
    }

    fn now(memory: &mut Memory) -> Vec<i64> {
        let words: [Arg; 7] = Arg::clock_words("_lid/G/3", &labels(), false).unwrap();
        words
            .iter()
            .map(|word| match memory.read(word).unwrap() {
                Scalar::Int(value) => value,
                other => panic!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn st_daterd_reads_the_cpu_clock_into_an_int_array() {
        let labels = labels();
        let program = StProgram::compile_function(&body(true), &labels, &[], &[], None).unwrap();
        let mut memory = Memory::default();
        memory.clock = Some(CpuClock::new([2026, 12, 19, 8, 30, 15, 6]).unwrap());
        // SM213 stays OFF and SD210-SD216 hold stale values: DATERD ignores them.
        for (offset, value) in [1999, 1, 1, 0, 0, 0, 5].into_iter().enumerate() {
            let sd = Arg::parse(&format!("SD{}", 210 + offset), "A16", true).unwrap();
            memory.write(&sd, Scalar::Int(value)).unwrap();
        }
        program.run(&mut memory, &mut []).unwrap();
        assert_eq!(now(&mut memory), [2026, 12, 19, 8, 30, 15, 6]);

        // A clock set the SLMP way (SD210-SD216, then SM210 ON) is read at the next scan.
        for (offset, value) in [2027, 1, 2, 3, 4, 5, 6].into_iter().enumerate() {
            let sd = Arg::parse(&format!("SD{}", 210 + offset), "A16", true).unwrap();
            memory.write(&sd, Scalar::Int(value)).unwrap();
        }
        memory
            .write(
                &Arg::parse("SM210", "Abl", true).unwrap(),
                Scalar::Bool(true),
            )
            .unwrap();
        memory.clock_end_processing();
        memory.tick_clock(2000.0).unwrap();
        program.run(&mut memory, &mut []).unwrap();
        assert_eq!(now(&mut memory), [2027, 1, 2, 3, 4, 7, 6]);
    }

    #[test]
    fn st_daterd_with_en_false_writes_nothing() {
        let labels = labels();
        let program = StProgram::compile_function(&body(false), &labels, &[], &[], None).unwrap();
        let mut memory = Memory::default();
        memory.clock = Some(CpuClock::new([2026, 12, 19, 8, 30, 15, 6]).unwrap());
        program.run(&mut memory, &mut []).unwrap();
        assert_eq!(now(&mut memory), [0; 7]);
    }

    /// `Now : ARRAY[1..8] OF INT`: the clock goes to Now[1]..Now[7], the first
    /// seven elements, and Now[8] keeps its value.
    #[test]
    fn st_daterd_fills_the_first_seven_elements_from_the_lower_bound() {
        let labels = shaped(1, 8);
        let program = StProgram::compile_function(&body(true), &labels, &[], &[], None).unwrap();
        let element = |index: i32| {
            let key = crate::memory::element_key("_lid/G/3", index);
            let words = Arg::block_words(&key, "A16s", true, &labels, 1).unwrap();
            words.into_iter().next().unwrap()
        };
        let mut memory = Memory::default();
        memory.clock = Some(CpuClock::new([2026, 12, 19, 8, 30, 15, 6]).unwrap());
        memory.write(&element(8), Scalar::Int(-5)).unwrap();
        program.run(&mut memory, &mut []).unwrap();
        let values: Vec<_> = (1..=8).map(|i| memory.read(&element(i)).unwrap()).collect();
        let expected: Vec<_> = [2026, 12, 19, 8, 30, 15, 6, -5]
            .into_iter()
            .map(Scalar::Int)
            .collect();
        assert_eq!(values, expected);
    }
}
