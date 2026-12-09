//! Signed INT loop control from the saved initial write, comparison and increment.
use super::{
    Address, Compiler, Expression, Result, Scalar, StMemory, StNode, StProgram, LOOP_LIMIT,
};

pub(super) struct WordLoop {
    control: Address,
    initial_target: Address,
    first: Expression,
    last: Expression,
    step: i16,
    body: StProgram,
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
            let past_limit = if self.step < 0 {
                control < last
            } else {
                control > last
            };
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
            let next = control.wrapping_add(self.step);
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
                if initial.kind == "number"
                    && init.operand_types == ["A16", "A16"]
                    && init.source_kind == "constant" =>
            {
                ("A16", self.source(initial, "A16", "constant", None)?)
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
        let stride = self.loop_stride(step)?;
        if (compare.statement_start, compare.statement_end) != outer
            || compare.role != "for_limit"
            || compare.status != "bound"
            || compare.operation != if stride < 0 { "StGeOp" } else { "StLeOp" }
            || compare.operand_types != ["A16s", "A16s", "Abl"]
            || compare.result != "temporary"
            || variable_kind != "control_variable"
            || !matches!(limit_kind.as_str(), "label" | "constant" | "temporary")
        {
            return Err("unsupported ST FOR limit comparison".into());
        }
        if (add.statement_start, add.statement_end) != outer
            || add.role != "for_step"
            || add.status != "bound"
            || add.operation != "StAddOp"
            || add.operand_types != ["A16s", "A16s", "A16s"]
            || add.result != "control_variable"
            || add.operand_kinds != ["control_variable", "constant"]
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
                step: 1,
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
                step: -1,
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
}
