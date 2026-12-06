//! Scalar integer instructions from converted CPU probes.
use super::{Arg, IntegerOp, LabelShapes, Memory, Op, Result, Scalar};
use gx3sim_ir::Instruction;

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Add,
    Subtract,
    Multiply,
    Increment,
    Decrement,
    And,
    Or,
    Xor,
    Xnr,
    Complement,
    Negate,
    Swap,
    Exchange,
    Gray,
    FromGray,
    Bcd,
    FromBcd,
    Test,
    Set,
    Reset,
    ConvertInt,
}

pub(super) fn compile(
    i: &Instruction,
    types: &[&str],
    labels: &LabelShapes,
) -> Result<Option<(Op, &'static str, &'static str, bool)>> {
    let (ld, mil, condition) = (
        i.ld_operation.as_str(),
        i.operation.as_str(),
        i.condition.as_str(),
    );
    let Some((kind, model, version)) = (include!("integer_forms.in")) else {
        return Ok(None);
    };
    let pulse = condition == "p";
    let last = types.len() - 1;
    let arg = |n: usize, dest| Arg::for_ld(&i.operands[n].operand, types[n], dest, labels);
    let op = match kind {
        Kind::Add | Kind::Subtract | Kind::Multiply => {
            let (left, right) = if last == 1 { (1, 0) } else { (0, 1) };
            Op::Arithmetic {
                left: arg(left, false)?,
                right: arg(right, false)?,
                dest: arg(last, true)?,
                operation: match kind {
                    Kind::Add => IntegerOp::Add,
                    Kind::Subtract => IntegerOp::Subtract,
                    _ => IntegerOp::Multiply,
                },
                pulse,
            }
        }
        Kind::Increment | Kind::Decrement => Op::Count {
            dest: arg(0, true)?,
            delta: if matches!(kind, Kind::Increment) {
                1
            } else {
                -1
            },
            pulse,
        },
        _ => {
            let target = if matches!(kind, Kind::Reset | Kind::Set) {
                0
            } else {
                last
            };
            let args = (0..=last)
                .map(|n| arg(n, n == target || matches!(kind, Kind::Exchange)))
                .collect::<Result<Vec<_>>>()?;
            Op::CpuInteger(
                InstructionData {
                    kind,
                    args,
                    width: width(types[0]),
                    dest_width: width(types[last]),
                    signed_conversion: types[0].ends_with('s') && types[last].ends_with('s'),
                },
                pulse,
            )
        }
    };
    Ok(Some((op, model, version, pulse)))
}
fn width(code: &str) -> u32 {
    if code.starts_with("A32") {
        32
    } else {
        16
    }
}

pub(super) struct InstructionData {
    kind: Kind,
    args: Vec<Arg>,
    width: u32,
    dest_width: u32,
    signed_conversion: bool,
}

impl InstructionData {
    pub(super) fn run(&self, mem: &mut Memory) -> Result<()> {
        use Kind::*;
        let a = &self.args;
        let first = mem.read(&a[0])?.integer()?;
        let second = || mem.read(&a[1])?.integer();
        let target = if matches!(self.kind, Set | Reset) {
            &a[0]
        } else {
            a.last().unwrap()
        };
        let value = match self.kind {
            And => first & second()?,
            Or => first | second()?,
            Xor => first ^ second()?,
            Xnr => !(first ^ second()?),
            Complement => !first,
            Negate => -first,
            Swap => i64::from((first as u16).swap_bytes()),
            Exchange => {
                let other = second()?;
                mem.write(&a[0], Scalar::Int(other))?;
                first
            }
            Gray | FromGray => {
                if first < 0 {
                    return Err(format!("gray_code_out_of_range: {first}"));
                }
                if matches!(self.kind, Gray) {
                    first ^ (first >> 1)
                } else {
                    let mut n = first;
                    for shift in [1, 2, 4, 8, 16] {
                        n ^= n >> shift
                    }
                    n
                }
            }
            Bcd => {
                let mut n = first;
                let mut packed = 0;
                for shift in (0..self.width).step_by(4) {
                    packed |= (n % 10) << shift;
                    n /= 10;
                }
                if n != 0 {
                    return Err(format!("bcd_out_of_range: {first}"));
                }
                packed
            }
            FromBcd => {
                let mut n = 0;
                for pos in (0..self.width / 4).rev() {
                    let digit = first >> (4 * pos) & 15;
                    if digit > 9 {
                        return Err(format!("bcd_digit_invalid: {first:X}H"));
                    }
                    n = n * 10 + digit;
                }
                n
            }
            Test | Set | Reset => {
                let bit = second()?;
                let bit = if matches!(self.kind, Test) && self.width == 32 {
                    bit % 32
                } else {
                    bit
                };
                if !(0..i64::from(self.width)).contains(&bit) {
                    return Err(format!("bit_out_of_range: {bit}"));
                }
                match self.kind {
                    Test => return mem.write(target, Scalar::Bool(first & (1 << bit) != 0)),
                    Set => first | (1 << bit),
                    _ => first & !(1 << bit),
                }
            }
            ConvertInt => {
                if self.signed_conversion {
                    let bound = 1i64 << (self.dest_width - 1);
                    if !(-bound..bound).contains(&first) {
                        return Err(format!("cpu_conversion_out_of_range: {first}"));
                    }
                    first
                } else {
                    first & ((1i64 << self.width.min(self.dest_width)) - 1)
                }
            }
            Add | Subtract | Multiply | Increment | Decrement => unreachable!(),
        };
        mem.write(target, Scalar::Int(value))
    }
}
