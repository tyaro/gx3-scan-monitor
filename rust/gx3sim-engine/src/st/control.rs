//! `PID(EN, sv, pv, parameters, mv);` and `PIDINIT(EN, table);`, `PIDCONT(EN, area);`, `PIDSTOP(EN, loop);`,
//! `PIDRUN(EN, loop);`, `PIDPRMW(EN, loop, table);` with their `S_` forms, written as ST statements.
//! Each runs as it does in a ladder while EN is on.
use super::chained::Block;
use super::frame::{Address, StMemory};
use super::{Compiler, Result};
use crate::ld::{cpu_pid::{OneLoop, Pid}, standalone_pid::Standalone};
use crate::st_expression::Expression;
use gx3sim_ir::st::{StCallBinding, StNode};

enum Kind {
    Loops(Pid),
    OneLoop { number: Expression, change: OneLoop },
    Standalone { sv: Expression, pv: Expression, control: Standalone },
}
pub(super) struct Control {
    enable: Expression,
    kind: Kind,
}

impl Control {
    pub(super) fn run(&self, caller: &mut impl StMemory) -> Result<()> {
        let memory = caller.shared_memory()?;
        let enabled = self.enable.read(memory)?.bit()?;
        match &self.kind {
            Kind::Loops(pid) if enabled => pid.run(memory),
            Kind::Loops(_) => Ok(()),
            // The compiled code calculates the inputs before the frame of the call, so also while EN is off.
            Kind::OneLoop { number, change } => {
                let number = number.read(memory)?.integer()?;
                if enabled {
                    change.run(memory, number)?;
                }
                Ok(())
            }
            Kind::Standalone { sv, pv, control } => {
                let (sv, pv) = (sv.read(memory)?.integer()?, pv.read(memory)?.integer()?);
                if enabled {
                    control.run(memory, sv, pv)?;
                }
                Ok(())
            }
        }
    }
}

impl Compiler<'_> {
    pub(super) fn control(&mut self, call: &StNode, binding: &StCallBinding) -> Result<Control> {
        let [callee, syntax @ ..] = call.children.as_slice() else {
            return Err("invalid ST PID arguments".into());
        };
        let name = binding.callee.to_ascii_uppercase();
        let ports: &[(i64, &str, &str)] = match name.trim_start_matches("S_") {
            "PID" => {
                &[(-2, "input", "Abl"), (1, "input", "A16"), (2, "input", "A16"), (3, "input", "A16"), (4, "output", "A16")]
            }
            "PIDPRMW" => &[(-2, "input", "Abl"), (1, "input", "A16"), (2, "input", "A16")],
            _ => &[(-2, "input", "Abl"), (1, "input", "A16")],
        };
        // The argument that is the first word of an area.
        let place = match name.trim_start_matches("S_") {
            "PID" => Some(3),
            "PIDPRMW" => Some(2),
            "PIDSTOP" | "PIDRUN" => None,
            _ => Some(1),
        };
        if call.kind != "call"
            || callee.kind != "name"
            || !callee.value.eq_ignore_ascii_case(&binding.callee)
            || binding.status != "bound"
            || binding.callee_origin != "external"
            || !binding.result_reads.is_empty()
            || !binding.eno_reads.is_empty()
            || (syntax.len(), binding.arguments.len()) != (ports.len(), ports.len())
            || !syntax.iter().zip(&binding.arguments).zip(ports).all(|((node, actual), (row, direction, code))| {
                node.kind == "argument"
                    && node.children.len() == 1
                    && (actual.start, actual.end) == (node.start, node.end)
                    && actual.formal_row == *row
                    && actual.direction == *direction
                    && actual.move_types.as_slice() == [*code, *code]
            })
        {
            return Err("ST PID binding differs".into());
        }
        let bound = &binding.arguments;
        let enable = self.call_input(&syntax[0].children[0], "Abl", &bound[0])?;
        let area = match place {
            Some(place) => {
                match self.block_operand(&syntax[place].children[0], &bound[place].actual_operand, false)? {
                    Block::Fixed(first) => Some(first),
                    Block::Elements(_) => {
                        return Err("the PID area of ST with a calculated index is unsupported".into())
                    }
                }
            }
            None => None,
        };
        let kind = if place.is_none_or(|place| place == 2) {
            let number = self.call_input(&syntax[1].children[0], "A16", &bound[1])?;
            Kind::OneLoop { number, change: OneLoop::statement(&name, area)? }
        } else if name == "PID" {
            let first = area.ok_or("missing ST PID area")?;
            let sv = self.call_input(&syntax[1].children[0], "A16", &bound[1])?;
            let pv = self.call_input(&syntax[2].children[0], "A16", &bound[2])?;
            let (Address::Shared(mv), _) =
                self.address(&syntax[4].children[0], "A16", true, Some(&bound[4].actual_operand))?
            else {
                return Err("unsupported ST PID output".into());
            };
            Kind::Standalone { sv, pv, control: Standalone::new(first, mv) }
        } else {
            Kind::Loops(Pid::statement(&name, area.ok_or("missing ST PID area")?)?)
        };
        Ok(Control { enable, kind })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{Arg, Memory, Scalar};
    use crate::real::Real32;
    use crate::st_expression::BinaryOp;

    #[test]
    fn inputs_written_as_expressions_are_calculated_while_en_is_off() {
        let real = |value| Box::new(Expression::Literal(Scalar::Float(Real32::new(value).unwrap())));
        let call = |sv| {
            let area = Arg::word_block("D0", "A16", false, &Default::default()).unwrap();
            let control = Standalone::new(area, Arg::parse("D30", "A16", true).unwrap());
            let pv = Expression::Literal(Scalar::Int(1));
            Control { enable: Expression::Literal(Scalar::Bool(false)), kind: Kind::Standalone { sv, pv, control } }
        };
        let mut memory = Memory::default();
        // The parameters are all 0, which PID itself would refuse.
        call(Expression::Literal(Scalar::Int(1))).run(&mut memory).unwrap();
        assert!(call(Expression::Binary(BinaryOp::RealDivide, real(5.), real(0.))).run(&mut memory).is_err());

        let one = |number| {
            let change = OneLoop::statement("PIDSTOP", None).unwrap();
            Control { enable: Expression::Literal(Scalar::Bool(false)), kind: Kind::OneLoop { number, change } }
        };
        one(Expression::Literal(Scalar::Int(1))).run(&mut memory).unwrap();
        assert!(one(Expression::Binary(BinaryOp::RealDivide, real(5.), real(0.))).run(&mut memory).is_err());
    }
}
