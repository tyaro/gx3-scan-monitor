//! Signed INT loop control from the saved initial write, comparison and increment.
use super::{
    Address, Compiler, Expression, Result, Scalar, StMemory, StNode, StProgram, LOOP_LIMIT,
};

pub(super) struct WordLoop {
    control: Address,
    initial_target: Address,
    first: Expression,
    last: Expression,
    step: Step,
    body: StProgram,
}

enum Step {
    Constant(i16),
    /// `kept`: the increment uses the value compared before the body, not the one the body left.
    Value { value: Expression, kept: bool },
}

impl Step {
    fn read(&self, memory: &mut impl StMemory) -> Result<i16> {
        match self {
            Self::Constant(step) => Ok(*step),
            Self::Value { value, .. } => Ok(value.read(memory)?.integer()? as i16),
        }
    }
}

impl WordLoop {
    pub(super) fn run(
        &self,
        memory: &mut impl StMemory,
        edges: &mut [bool],
    ) -> Result<super::Flow> {
        // The initial MOV writes a word. A loop that never enters its body
        // leaves that word untouched by the signed increment.
        let first = self.first.read(memory)?;
        memory.store(&self.initial_target, first)?;
        for _ in 0..LOOP_LIMIT {
            let control = memory.load(&self.control)?.integer()?;
            let last = self.last.read(memory)?.integer()?;
            let compared = self.step.read(memory)?;
            let past_limit = if compared > 0 { control > last } else { control < last };
            crate::fc_trace::branch(
                "FOR",
                if past_limit { "end" } else { "enter" },
                None,
                Some(control),
            );
            if past_limit {
                return Ok(super::Flow::Next);
            }
            match self.body.run_block(memory, edges)? {
                super::Flow::Exit => return Ok(super::Flow::Next),
                super::Flow::Return => return Ok(super::Flow::Return),
                super::Flow::Next => {}
            }
            let control = memory.load(&self.control)?.integer()? as i16;
            let step = match self.step {
                Step::Value { kept: false, .. } => self.step.read(memory)?,
                _ => compared,
            };
            let next = control.wrapping_add(step);
            memory.store(&self.control, Scalar::Int(i64::from(next)))?;
        }
        Err(format!("loop_limit: FOR {LOOP_LIMIT}"))
    }
}

impl Compiler<'_> {
    pub(super) fn word_loop(&mut self, node: &StNode) -> Result<WordLoop> {
        let [control, initial, limit, by, body] = node.children.as_slice() else {
            return Err("unsupported ST FOR shape".into());
        };
        let [step] = by.children.as_slice() else {
            return Err("unsupported ST FOR step".into());
        };
        if !(by.value == "BY" && step.kind != "implicit_step"
            || by.value.is_empty()
                && step.kind == "implicit_step"
                && by.start == step.start
                && by.end == step.end)
        {
            return Err("invalid ST FOR step syntax".into());
        }
        let init = self
            .transfers
            .remove(&(control.start, initial.end))
            .ok_or("unbound ST FOR init")?;
        let compare = self
            .constructs
            .remove(&(limit.start, limit.end))
            .ok_or("unbound ST FOR limit")?;
        let add = self
            .constructs
            .remove(&(step.start, step.end))
            .ok_or("unbound ST FOR increment")?;
        let condition = self
            .conditions
            .remove(&(limit.start, limit.end))
            .ok_or("unbound ST FOR condition")?;
        let [variable_kind, limit_kind] = compare.operand_kinds.as_slice() else {
            return Err("unsupported ST FOR limit operands".into());
        };
        let outer = (node.start, node.end);
        if control.kind != "name"
            || by.kind != "for_step"
            || (init.statement_start, init.statement_end) != outer
            || init.role != "for_init"
        {
            return Err("unsupported ST FOR initial transfer".into());
        }
        let (initial_code, first) = match (init.status.as_str(), init.operation.as_str()) {
            ("transfer", "MOV")
                if init.operand_types == ["A16", "A16"]
                    && (initial.kind == "number" && init.source_kind == "constant"
                        || initial.kind == "call" && init.source_kind == "temporary"
                        || matches!(init.source_kind.as_str(), "label" | "device")) =>
            {
                ("A16", self.source(initial, "A16", &init.source_kind, None)?)
            }
            ("operator", _)
                if initial.kind == "binary"
                    && init.source_kind.is_empty()
                    && init.operand_types == ["A16s"; 3] =>
            {
                let op = self
                    .operators
                    .get(&(initial.start, initial.end))
                    .ok_or("unbound ST FOR initial expression")?;
                if op.operation != init.operation || op.operand_types != init.operand_types {
                    return Err("ST FOR initial expression differs from transfer".into());
                }
                (
                    "A16s",
                    self.source(initial, "A16s", "assignment_target", Some(init.position))?,
                )
            }
            _ => return Err("unsupported ST FOR initial transfer".into()),
        };
        let step_kind = match add.operand_kinds.as_slice() {
            [control, kind] if control == "control_variable" => kind.as_str(),
            _ => return Err("unsupported ST FOR increment".into()),
        };
        let (stride, operation) = match step_kind {
            "constant" => {
                let stride = self.loop_stride(step)?;
                (Step::Constant(stride), if stride < 0 { "StGeOp" } else { "StLeOp" })
            }
            "label" | "device" => {
                (Step::Value { value: self.source(step, "A16s", step_kind, None)?, kept: false }, "BitOrOp")
            }
            "temporary" => {
                let kind = self.address(step, "A16s", false, None)?.1;
                (Step::Value { value: self.source(step, "A16s", kind, None)?, kept: true }, "BitOrOp")
            }
            _ => return Err("unsupported ST FOR increment".into()),
        };
        if (compare.statement_start, compare.statement_end) != outer
            || compare.role != "for_limit"
            || compare.status != "bound"
            || compare.operation != operation
            || compare.operand_types != ["A16s", "A16s", "Abl"]
            || compare.result != "temporary"
            || variable_kind != "control_variable"
            || !matches!(limit_kind.as_str(), "label" | "device" | "constant" | "temporary")
        {
            return Err("unsupported ST FOR limit comparison".into());
        }
        if (add.statement_start, add.statement_end) != outer
            || add.role != "for_step"
            || add.status != "bound"
            || add.operation != "StAddOp"
            || add.operand_types != ["A16s", "A16s", "A16s"]
            || add.result != "control_variable"
        {
            return Err("unsupported ST FOR increment".into());
        }
        if (condition.statement_start, condition.statement_end) != outer
            || condition.role != "for_limit"
            || condition.status != "bound"
            || condition.source_kind != "temporary"
            || condition.operand_type != "Abl"
            || condition.writer != compare.position
            || !(0 < init.position
                && init.position < add.position
                && add.position < condition.writer
                && condition.writer < condition.load
                && condition.load < condition.marker)
        {
            return Err("unsupported ST FOR control binding".into());
        }
        if limit_kind == "temporary" {
            let expression = crate::st_expression::strip_parens(limit)?;
            let range = (expression.start, expression.end);
            if expression.kind == "call" {
                let call = self.calls.get(&range).ok_or("unbound ST FOR limit call")?;
                if !(add.position < call.frame_start && call.frame_end < compare.position)
                    || call.result_uses.as_slice() != [(compare.position, compare.operation.clone(), limit.start, limit.end)]
                {
                    return Err("invalid ST FOR limit call".into());
                }
            } else {
                let op = self.operators.get(&range).ok_or("unbound ST FOR limit expression")?;
                if op.operand_types != ["A16s"; 3]
                    || !(add.position < op.position && op.position < compare.position)
                {
                    return Err("invalid ST FOR limit expression".into());
                }
            }
        }
        Ok(WordLoop {
            control: self.address(control, "A16s", true, None)?.0,
            initial_target: self.address(control, initial_code, true, None)?.0,
            first,
            last: self.source(limit, "A16s", limit_kind, None)?,
            step: stride,
            body: self.block(body)?,
        })
    }

    fn loop_stride(&mut self, step: &StNode) -> Result<i16> {
        let invalid = "invalid ST FOR increment";
        match (step.kind.as_str(), step.children.as_slice()) {
            ("implicit_step", []) if step.value == "1" => Ok(1),
            ("number", []) => step.value.parse::<i16>().map_err(|_| invalid.into()),
            ("unary", [literal]) if matches!(step.value.as_str(), "+" | "-") => {
                let binding = self
                    .operators
                    .remove(&(step.start, step.end))
                    .ok_or(invalid)?;
                if binding.status != "constant_folded"
                    || binding.operator != step.value
                    || binding.arity != 1
                    || binding.position != 0
                    || !binding.operation.is_empty()
                    || !binding.result.is_empty()
                    || !binding.operand_kinds.is_empty()
                    || !binding.operand_types.is_empty()
                    || literal.kind != "number"
                    || !literal.children.is_empty()
                    || !literal.value.bytes().all(|b| b.is_ascii_digit())
                {
                    return Err(invalid.into());
                }
                format!("{}{}", step.value, literal.value)
                    .parse::<i16>()
                    .map_err(|_| invalid.into())
            }
            _ => Err(invalid.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{Arg, Memory};

    #[test]
    fn zero_iterations_leave_the_initial_word_and_an_iteration_writes_a_signed_int() {
        let key = "_lid/20/2";
        for (last, written_code, value) in [(-1, "A16", 0), (0, "A16s", 1), (23, "A16s", 24)] {
            let sequence = WordLoop {
                initial_target: Address::Shared(Arg::parse(key, "A16", true).unwrap()),
                control: Address::Shared(Arg::parse(key, "A16s", true).unwrap()),
                first: Expression::Literal(Scalar::Int(0)),
                last: Expression::Literal(Scalar::Int(last)),
                step: Step::Constant(1),
                body: StProgram::default(),
            };
            let mut memory = Memory::default();
            sequence.run(&mut memory, &mut []).unwrap();
            let mut expected = Memory::default();
            expected
                .write(
                    &Arg::parse(key, written_code, true).unwrap(),
                    Scalar::Int(value),
                )
                .unwrap();
            assert_eq!(memory.digest(), expected.digest());
        }
    }

    #[test]
    fn descending_loop_includes_the_limit_and_skips_an_initial_value_below_it() {
        let key = "_lid/20/2";
        for (first, expected) in [(3, 0), (1, 0), (-1, -1)] {
            let sequence = WordLoop {
                initial_target: Address::Shared(Arg::parse(key, "A16s", true).unwrap()),
                control: Address::Shared(Arg::parse(key, "A16s", true).unwrap()),
                first: Expression::Literal(Scalar::Int(first)),
                last: Expression::Literal(Scalar::Int(1)),
                step: Step::Constant(-1),
                body: StProgram::default(),
            };
            let mut memory = Memory::default();
            sequence.run(&mut memory, &mut []).unwrap();
            assert_eq!(
                memory.load(&sequence.control).unwrap().integer().unwrap(),
                expected
            );
        }
    }

    /// `BY` with a label: the direction follows the value of every round. A step that was copied to a
    /// temporary is not read again after the body.
    #[test]
    fn a_step_value_decides_the_direction_and_is_read_again_only_when_it_was_not_copied() {
        let word = |key, code| Address::Shared(Arg::parse(key, code, true).unwrap());
        for (first, last, step, kept, after_body, expected) in [
            (1, 5, 2, false, 2, 7),
            (5, 1, -2, false, -2, -1),
            (1, 5, -2, false, -2, 1),
            (1, 5, 2, false, 9, 10),
            (1, 5, 2, true, 9, 12),
        ] {
            let mut memory = Memory::default();
            memory
                .write(&Arg::parse("_lid/20/3", "A16s", true).unwrap(), Scalar::Int(step))
                .unwrap();
            let sequence = WordLoop {
                initial_target: word("_lid/20/2", "A16"),
                control: word("_lid/20/2", "A16s"),
                first: Expression::Literal(Scalar::Int(first)),
                last: Expression::Literal(Scalar::Int(last)),
                step: Step::Value { value: Expression::Address(word("_lid/20/3", "A16s")), kept },
                body: StProgram {
                    statements: vec![crate::st::Statement::Move(
                        word("_lid/20/3", "A16s"),
                        Expression::Literal(Scalar::Int(after_body)),
                    )],
                    ..Default::default()
                },
            };
            sequence.run(&mut memory, &mut []).unwrap();
            let control = memory.load(&sequence.control).unwrap().integer().unwrap();
            assert_eq!(control, expected, "{first} TO {last} BY {step}, kept {kept}");
        }
    }
}
