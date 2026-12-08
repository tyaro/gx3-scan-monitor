use crate::{real::Real32, Arg, Memory, Result, Scalar};
use gx3sim_ir::plcopen::{Binary, Place, Step, Type, Value};

fn operand(place: &Place, target: bool) -> Result<Arg> {
    let code = match place.ty {
        Type::Bool => "Abl",
        Type::Int => "A16s",
        Type::Dint => "A32s",
        Type::Real => "Ar32",
    };
    Arg::parse(&place.name, code, target)
}

enum Expr {
    Constant(Scalar),
    Read(Arg),
    Not(Box<Expr>),
    Binary(Binary, Type, Box<Expr>, Box<Expr>),
}

impl Expr {
    fn compile(value: &Value) -> Result<Self> {
        Ok(match value {
            Value::Bool(value) => Self::Constant(Scalar::Bool(*value)),
            Value::Int(value) => Self::Constant(Scalar::Int((*value).into())),
            Value::Dint(value) => Self::Constant(Scalar::Int((*value).into())),
            Value::Real(value) => Self::Constant(Scalar::Float(Real32::new(f64::from(*value))?)),
            Value::Read(place) => Self::Read(operand(place, false)?),
            Value::Not(inner) => Self::Not(Box::new(Self::compile(inner)?)),
            Value::Binary(op, left, right) => Self::Binary(
                *op,
                left.ty()?,
                Box::new(Self::compile(left)?),
                Box::new(Self::compile(right)?),
            ),
        })
    }

    fn read(&self, memory: &Memory) -> Result<Scalar> {
        use Binary::*;
        Ok(match self {
            Self::Constant(value) => *value,
            Self::Read(source) => memory.read(source)?,
            Self::Not(value) => Scalar::Bool(!value.read(memory)?.bit()?),
            Self::Binary(op, ty, left, right) => {
                let left = left.read(memory)?;
                let right = right.read(memory)?;
                match op {
                    And => Scalar::Bool(left.bit()? & right.bit()?),
                    Or => Scalar::Bool(left.bit()? | right.bit()?),
                    Equal => Scalar::Bool(left == right),
                    Less => Scalar::Bool(left.integer()? < right.integer()?),
                    Greater => Scalar::Bool(left.integer()? > right.integer()?),
                    Add if *ty == Type::Dint => Scalar::Int(i64::from(
                        (left.integer()? as i32).wrapping_add(right.integer()? as i32),
                    )),
                    Add | Subtract | Multiply if *ty == Type::Real => {
                        let operation = match op {
                            Add => "AddOpe",
                            Subtract => "SubOpe",
                            _ => "MulOpe",
                        };
                        Scalar::Float(left.real()?.binary(operation, right.real()?)?)
                    }
                    Add | Subtract | Multiply => {
                        let (a, b) = (left.integer()? as i16, right.integer()? as i16);
                        Scalar::Int(i64::from(match op {
                            Add => a.wrapping_add(b),
                            Subtract => a.wrapping_sub(b),
                            _ => a.wrapping_mul(b),
                        }))
                    }
                }
            }
        })
    }
}

enum Operation {
    Assign(Arg, Expr),
    If(Expr, Program, Program),
}

pub(crate) struct Program(Vec<Operation>);

impl Program {
    pub fn compile(steps: &[Step]) -> Result<Self> {
        steps
            .iter()
            .map(|step| {
                Ok(match step {
                    Step::Assign { target, value } if target.ty == value.ty()? => {
                        Operation::Assign(operand(target, true)?, Expr::compile(value)?)
                    }
                    Step::If { condition, yes, no } if condition.ty()? == Type::Bool => {
                        Operation::If(
                            Expr::compile(condition)?,
                            Self::compile(yes)?,
                            Self::compile(no)?,
                        )
                    }
                    _ => return Err("PLCopen XML: 代入先または条件の型が不正です".into()),
                })
            })
            .collect::<Result<_>>()
            .map(Self)
    }

    pub fn run(&self, memory: &mut Memory) -> Result<()> {
        for operation in &self.0 {
            match operation {
                Operation::Assign(target, value) => memory.write(target, value.read(memory)?)?,
                Operation::If(condition, yes, no) => {
                    let selected = if condition.read(memory)?.bit()? {
                        yes
                    } else {
                        no
                    };
                    selected.run(memory)?;
                }
            }
        }
        Ok(())
    }
}
