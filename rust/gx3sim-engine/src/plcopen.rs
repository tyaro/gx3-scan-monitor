use crate::{Arg, Memory, Result, Scalar, real::Real32};
use crate::st::LOOP_LIMIT;
use gx3sim_ir::plcopen::{self, Binary, Place, Step, Type, Value};

fn operand(place: &Place, target: bool) -> Result<Arg> {
    Arg::parse(&place.name, code(place.ty), target)
}

fn code(ty: Type) -> &'static str {
    match ty {
        Type::Bool => "Abl",
        Type::Int => "A16s",
        Type::Dint => "A32s",
        Type::Real => "Ar32",
    }
}

/// An element of a label array whose place follows its indexes.
struct Element {
    name: String,
    table: String,
    first_row: i64,
    code: &'static str,
    indexes: Vec<Index>,
}

struct Index {
    value: Expr,
    lower: i64,
    count: i64,
    stride: i64,
}

impl Element {
    fn compile(source: &plcopen::Element) -> Result<Self> {
        let indexes = source
            .indexes
            .iter()
            .map(|index| {
                if !matches!(index.value.ty()?, Type::Int | Type::Dint) {
                    return Err(format!("{}: 添字には INT か DINT が必要です", source.name));
                }
                Ok(Index {
                    value: Expr::compile(&index.value)?,
                    lower: index.lower.into(),
                    count: index.count.into(),
                    stride: index.stride.into(),
                })
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            name: source.name.clone(),
            table: source.table.clone(),
            first_row: source.first_row,
            code: code(source.ty),
            indexes,
        })
    }

    fn resolve(&self, memory: &Memory, target: bool) -> Result<Arg> {
        let mut row = self.first_row;
        for index in &self.indexes {
            let value = index.value.read(memory)?.integer()?;
            let offset = value - index.lower;
            if !(0..index.count).contains(&offset) {
                return Err(format!(
                    "index_out_of_range: {} の添字 {value}（範囲は {}..{}）",
                    self.name,
                    index.lower,
                    index.lower + index.count - 1
                ));
            }
            row += offset * index.stride;
        }
        Arg::parse(&plcopen::row_name(&self.table, row), self.code, target)
    }
}

enum Expr {
    Constant(Scalar),
    Read(Arg),
    Element(Box<Element>),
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
            Value::Element(element) => Self::Element(Box::new(Element::compile(element)?)),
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
            Self::Element(element) => memory.read(&element.resolve(memory, false)?)?,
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
                        let result = left.real()?.binary(operation, right.real()?);
                        Scalar::Float(result.map_err(|error| {
                            format!("cpu_real_result_overflow: {operation}: {error}")
                        })?)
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
    AssignElement(Element, Expr),
    For(Box<Loop>),
    Case(Expr, Vec<(Vec<(i16, i16)>, Program)>, Program),
    Interrupts(Expr, bool),
}

/// Passes of an outermost FOR and all the loops inside it.
const NEST_LIMIT: usize = 1_000_000;

struct Loop {
    control: Arg,
    first: Expr,
    last: Expr,
    step: Expr,
    step_kept: bool,
    body: Program,
}

impl Loop {
    /// As the FOR of a GX3 (`st/for_loop.rs`), which was compared with GX Works3.
    fn run(&self, memory: &mut Memory, passes: &mut usize) -> Result<()> {
        let first = self.first.read(memory)?;
        memory.write(&self.control, first)?;
        for _ in 0..LOOP_LIMIT {
            let control = memory.read(&self.control)?.integer()?;
            let last = self.last.read(memory)?.integer()?;
            let compared = self.step.read(memory)?;
            if if compared.integer()? > 0 { control > last } else { control < last } {
                return Ok(());
            }
            *passes = passes
                .checked_sub(1)
                .ok_or_else(|| format!("loop_limit: 入れ子の FOR 合計 {NEST_LIMIT}"))?;
            self.body.run_nested(memory, Some(passes))?;
            let control = memory.read(&self.control)?.integer()? as i16;
            let step = if self.step_kept { compared } else { self.step.read(memory)? };
            let step = step.integer()? as i16;
            memory.write(&self.control, Scalar::Int(control.wrapping_add(step).into()))?;
        }
        Err(format!("loop_limit: FOR {LOOP_LIMIT}"))
    }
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
                    Step::AssignElement { target, value } if target.ty == value.ty()? => {
                        Operation::AssignElement(Element::compile(target)?, Expr::compile(value)?)
                    }
                    Step::For { control, first, last, step, step_kept, body }
                        if control.ty == Type::Int
                            && first.ty()? == Type::Int
                            && last.ty()? == Type::Int
                            && step.ty()? == Type::Int =>
                    {
                        Operation::For(Box::new(Loop {
                            control: operand(control, true)?,
                            first: Expr::compile(first)?,
                            last: Expr::compile(last)?,
                            step: Expr::compile(step)?,
                            step_kept: *step_kept,
                            body: Self::compile(body)?,
                        }))
                    }
                    Step::Case { selector, arms, otherwise } if selector.ty()? == Type::Int => {
                        Operation::Case(
                            Expr::compile(selector)?,
                            arms.iter()
                                .map(|(ranges, body)| Ok((ranges.clone(), Self::compile(body)?)))
                                .collect::<Result<_>>()?,
                            Self::compile(otherwise)?,
                        )
                    }
                    Step::Interrupts { condition, enable } if condition.ty()? == Type::Bool => {
                        Operation::Interrupts(Expr::compile(condition)?, *enable)
                    }
                    _ => return Err("PLCopen XML: 代入先または条件の型が不正です".into()),
                })
            })
            .collect::<Result<_>>()
            .map(Self)
    }

    pub fn run(&self, memory: &mut Memory) -> Result<()> {
        self.run_nested(memory, None)
    }

    /// `passes`: what is left for the loop this program is in.
    fn run_nested(&self, memory: &mut Memory, mut passes: Option<&mut usize>) -> Result<()> {
        for (index, operation) in self.0.iter().enumerate() {
            let result = match operation {
                Operation::Assign(target, value) => value
                    .read(memory)
                    .and_then(|value| memory.write(target, value)),
                Operation::AssignElement(target, value) => value.read(memory).and_then(|value| {
                    let target = target.resolve(memory, true)?;
                    memory.write(&target, value)
                }),
                Operation::For(source) => match passes.as_deref_mut() {
                    Some(passes) => source.run(memory, passes),
                    None => source.run(memory, &mut { NEST_LIMIT }),
                },
                Operation::Case(selector, arms, otherwise) => {
                    match selector.read(memory).and_then(Scalar::integer) {
                        Ok(word) => arms
                            .iter()
                            .find(|(ranges, _)| {
                                ranges.iter().any(|(low, high)| (i64::from(*low)..=i64::from(*high)).contains(&word))
                            })
                            .map_or(otherwise, |(_, body)| body)
                            .run_nested(memory, passes.as_deref_mut()),
                        Err(error) => Err(error),
                    }
                }
                Operation::Interrupts(condition, enable) => {
                    condition.read(memory).and_then(Scalar::bit).map(|on| {
                        if on {
                            memory.interrupts_enabled = *enable;
                        }
                    })
                }
                Operation::If(condition, yes, no) => {
                    match condition.read(memory).and_then(Scalar::bit) {
                        Ok(true) => yes.run_nested(memory, passes.as_deref_mut()),
                        Ok(false) => no.run_nested(memory, passes.as_deref_mut()),
                        Err(error) => Err(error),
                    }
                }
            };
            if let Err(error) = result {
                if !memory.skip_operation_error(&error, || {
                    format!("PLCopen XML 文{}: {error}", index + 1)
                }) {
                    return Err(error);
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elements_and_loops_stop_outside_their_range() {
        let place = |row: i32| Place { name: format!("_lid/1/{row}"), ty: Type::Int };
        // List[Count] := 7, List ARRAY[2..3] OF INT at rows 5 and 6, Count at row 1.
        let element = plcopen::Element {
            name: "LIST[?]".into(),
            table: "_lid/1".into(),
            first_row: 5,
            ty: Type::Int,
            indexes: vec![plcopen::Index { value: Value::Read(place(1)), lower: 2, count: 2, stride: 1 }],
        };
        let program = Program::compile(&[Step::AssignElement { target: element, value: Value::Int(7) }]).unwrap();
        for (index, row) in [(1, None), (2, Some(5)), (3, Some(6)), (4, None)] {
            let mut memory = Memory::default();
            memory.write(&operand(&place(1), true).unwrap(), Scalar::Int(index)).unwrap();
            let result = program.run(&mut memory);
            match row {
                Some(row) => {
                    result.unwrap();
                    assert_eq!(memory.read(&operand(&place(row), false).unwrap()).unwrap(), Scalar::Int(7));
                }
                None => assert!(result.unwrap_err().starts_with("index_out_of_range: LIST[?]")),
            }
        }
        // The control variable wraps from 32767 and never passes the limit.
        let endless = Step::For {
            control: place(1),
            first: Value::Int(32760),
            last: Value::Int(i16::MAX),
            step: Value::Int(1),
            step_kept: false,
            body: vec![],
        };
        let error = Program::compile(&[endless]).unwrap().run(&mut Memory::default()).unwrap_err();
        assert!(error.starts_with("loop_limit"), "{error}");
    }

    #[test]
    fn nested_loops_share_one_limit() {
        let place = |row: i32| Place { name: format!("_lid/1/{row}"), ty: Type::Int };
        let count = |control: i32, last: i16, body: Vec<Step>| Step::For {
            control: place(control),
            first: Value::Int(1),
            last: Value::Int(last),
            step: Value::Int(1),
            step_kept: false,
            body,
        };
        // The inner loop is in an IF: 3 outer and 3 * 4 inner passes.
        let inner = Step::If { condition: Value::Bool(true), yes: vec![count(2, 4, vec![])], no: vec![] };
        let program = Program::compile(&[count(1, 3, vec![inner])]).unwrap();
        for (mut passes, enough) in [(15, true), (14, false)] {
            let result = program.run_nested(&mut Memory::default(), Some(&mut passes));
            assert_eq!(result.is_ok(), enough, "{result:?}");
            assert_eq!(passes, 0);
        }
    }

    #[test]
    fn real_overflow_honors_the_operation_error_policy() {
        let target = Place {
            name: "D0".into(),
            ty: Type::Real,
        };
        let later = Place {
            name: "D2".into(),
            ty: Type::Int,
        };
        let program = Program::compile(&[
            Step::Assign {
                target: target.clone(),
                value: Value::Binary(
                    Binary::Multiply,
                    Box::new(Value::Real(f32::MAX)),
                    Box::new(Value::Real(2.0)),
                ),
            },
            Step::Assign {
                target: later.clone(),
                value: Value::Int(7),
            },
        ])
        .unwrap();
        let target = operand(&target, true).unwrap();
        let later = operand(&later, false).unwrap();
        let before = Scalar::Float(Real32::new(12.0).unwrap());
        for (skip, zero_only) in [(false, false), (true, true), (true, false)] {
            let mut memory = Memory::default();
            memory.skip_operation_errors = skip;
            memory.skip_zero_only = zero_only;
            memory.write(&target, before).unwrap();

            let result = program.run(&mut memory);
            assert_eq!(memory.read(&target).unwrap(), before);
            if skip && !zero_only {
                result.unwrap();
                assert_eq!(memory.read(&later).unwrap(), Scalar::Int(7));
                assert_eq!(memory.operation_warnings.count, 1);
            } else {
                assert!(result.unwrap_err().starts_with("cpu_real_result_overflow:"));
                assert_eq!(memory.read(&later).unwrap(), Scalar::Int(0));
                assert_eq!(memory.operation_warnings.count, 0);
            }
        }
    }
}
