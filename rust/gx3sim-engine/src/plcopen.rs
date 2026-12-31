use crate::{Arg, Memory, Result, Scalar, real::Real32};
use crate::st::LOOP_LIMIT;
use crate::st_expression::{BinaryOp, UnaryCall, Unsigned};
use gx3sim_ir::plcopen::{self, Binary, Place, Step, Type, Value};

fn operand(place: &Place, target: bool) -> Result<Arg> {
    Arg::parse(&place.name, code(place.ty), target)
}

fn code(ty: Type) -> &'static str {
    match ty {
        Type::Bool => "Abl",
        Type::Int => "A16s",
        Type::Word => "A16u",
        Type::Dint => "A32s",
        Type::Real => "Ar32",
    }
}

/// An element of a label array whose place follows its indexes.
struct Element {
    name: String,
    table: String,
    first_row: i64,
    bits: bool,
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
        if source.bits && source.ty != Type::Bool {
            return Err(format!("{}: ワードのビットに置けるのは BOOL だけです", source.name));
        }
        let indexes = source
            .indexes
            .iter()
            .map(|index| {
                if !matches!(index.value.ty()?, Type::Int | Type::Word | Type::Dint) {
                    return Err(format!("{}: 添字には INT・WORD・DINT が必要です", source.name));
                }
                Ok(Index {
                    value: Expr::compile(&index.value)?,
                    lower: index.lower.into(),
                    count: index.count.into(),
                    stride: index.stride,
                })
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            name: source.name.clone(),
            table: source.table.clone(),
            first_row: source.first_row,
            bits: source.bits,
            code: if source.bits { code(Type::Int) } else { code(source.ty) },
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
        let word = if self.bits { row.div_euclid(16) } else { row };
        let place = Arg::parse(&plcopen::row_name(&self.table, word), self.code, target)?;
        Ok(if self.bits { place.word_bit(row.rem_euclid(16) as u8) } else { place })
    }
}

enum Expr {
    Constant(Scalar),
    Read(Arg),
    Element(Box<Element>),
    ElementBit(Box<Element>, u8),
    Not(Box<Expr>),
    /// NOT of a WORD.
    Invert(Box<Expr>),
    Equal(bool, Box<Expr>, Box<Expr>),
    /// The arithmetic and the comparisons of a GX3, which were compared with GX Works3.
    Binary(BinaryOp, Box<Expr>, Box<Expr>),
    /// `+`, `-` and `*` of REAL, whose overflow is an operation error of the CPU.
    Real(&'static str, Box<Expr>, Box<Expr>),
    Convert(UnaryCall, Box<Expr>),
}

fn binary(op: Binary, ty: Type) -> Result<BinaryOp> {
    use Binary::*;
    use BinaryOp as Op;
    Ok(match (op, ty) {
        (Add, Type::Int) => Op::IntAdd,
        (Subtract, Type::Int) => Op::IntSubtract,
        (Multiply, Type::Int) => Op::IntMultiply,
        (Divide, Type::Int) => Op::IntDivide,
        (Add, Type::Dint) => Op::DintAdd,
        (Subtract, Type::Dint) => Op::DintSubtract,
        (Multiply, Type::Dint) => Op::DintMultiply,
        (Divide, Type::Dint) => Op::DintDivide,
        (Remainder, Type::Int | Type::Dint) => Op::IntRemainder,
        (Add, Type::Word) => Op::UnsignedWord(Unsigned::Add),
        (Subtract, Type::Word) => Op::UnsignedWord(Unsigned::Subtract),
        (Multiply, Type::Word) => Op::UnsignedWord(Unsigned::Multiply),
        (Divide, Type::Word) => Op::UnsignedWord(Unsigned::Divide),
        (Remainder, Type::Word) => Op::UnsignedWord(Unsigned::Remainder),
        (And, Type::Word) => Op::UnsignedWord(Unsigned::And),
        (Or, Type::Word) => Op::UnsignedWord(Unsigned::Or),
        (Xor, Type::Word) => Op::UnsignedWord(Unsigned::Xor),
        (And, Type::Bool) => Op::And,
        (Or, Type::Bool) => Op::Or,
        (Xor, Type::Bool) => Op::Xor,
        (Divide, Type::Real) => Op::RealDivide,
        (Less, Type::Real) => Op::RealLess,
        (LessEqual, Type::Real) => Op::RealLessEqual,
        (Greater, Type::Real) => Op::RealGreater,
        (GreaterEqual, Type::Real) => Op::RealGreaterEqual,
        (Less, Type::Int | Type::Word | Type::Dint) => Op::IntLess,
        (LessEqual, Type::Int | Type::Word | Type::Dint) => Op::IntLessEqual,
        (Greater, Type::Int | Type::Word | Type::Dint) => Op::IntGreater,
        (GreaterEqual, Type::Int | Type::Word | Type::Dint) => Op::IntGreaterEqual,
        _ => return Err(format!("PLCopen XML: {ty:?} の {op:?} は未対応です")),
    })
}

fn conversion(from: Type, to: Type) -> Result<UnaryCall> {
    Ok(match (from, to) {
        (Type::Bool, Type::Int | Type::Word | Type::Dint) => UnaryCall::BoolToInteger,
        (Type::Int | Type::Word | Type::Dint, Type::Bool) => UnaryCall::IntegerToBool,
        (Type::Int | Type::Dint, Type::Word) | (Type::Word, Type::Dint) => UnaryCall::LowWord,
        (Type::Word, Type::Int) | (Type::Int, Type::Dint) => UnaryCall::SignedLowWord,
        (Type::Dint, Type::Int) => UnaryCall::DintToInt(true),
        _ => return Err(format!("PLCopen XML: {from:?} から {to:?} への変換は未対応です")),
    })
}

impl Expr {
    fn compile(value: &Value) -> Result<Self> {
        Ok(match value {
            Value::Bool(value) => Self::Constant(Scalar::Bool(*value)),
            Value::Int(value) => Self::Constant(Scalar::Int((*value).into())),
            Value::Word(value) => Self::Constant(Scalar::Int((*value).into())),
            Value::Dint(value) => Self::Constant(Scalar::Int((*value).into())),
            Value::Real(value) => Self::Constant(Scalar::Float(Real32::new(f64::from(*value))?)),
            Value::Read(place) => Self::Read(operand(place, false)?),
            Value::Element(element) => Self::Element(Box::new(Element::compile(element)?)),
            Value::Bit(word, bit) => {
                value.ty()?;
                match word.as_ref() {
                    Value::Read(place) => Self::Read(operand(place, false)?.word_bit(*bit)),
                    Value::Element(element) => Self::ElementBit(Box::new(Element::compile(element)?), *bit),
                    _ => return Err("PLCopen XML: ビットの指定が不正です".into()),
                }
            }
            Value::Not(inner) if inner.ty()? == Type::Word => Self::Invert(Box::new(Self::compile(inner)?)),
            Value::Not(inner) => Self::Not(Box::new(Self::compile(inner)?)),
            Value::Binary(op, left, right) => {
                let ty = left.ty()?;
                let (left, right) = (Box::new(Self::compile(left)?), Box::new(Self::compile(right)?));
                match (op, ty) {
                    (Binary::Equal, _) => Self::Equal(true, left, right),
                    (Binary::NotEqual, _) => Self::Equal(false, left, right),
                    (Binary::Add, Type::Real) => Self::Real("AddOpe", left, right),
                    (Binary::Subtract, Type::Real) => Self::Real("SubOpe", left, right),
                    (Binary::Multiply, Type::Real) => Self::Real("MulOpe", left, right),
                    _ => Self::Binary(binary(*op, ty)?, left, right),
                }
            }
            Value::Convert(ty, inner) => Self::Convert(conversion(inner.ty()?, *ty)?, Box::new(Self::compile(inner)?)),
        })
    }

    fn read(&self, memory: &Memory) -> Result<Scalar> {
        Ok(match self {
            Self::Constant(value) => *value,
            Self::Read(source) => memory.read(source)?,
            Self::Element(element) => memory.read(&element.resolve(memory, false)?)?,
            Self::ElementBit(element, bit) => memory.read(&element.resolve(memory, false)?.word_bit(*bit))?,
            Self::Not(value) => Scalar::Bool(!value.read(memory)?.bit()?),
            Self::Invert(value) => Scalar::Int(i64::from(!(value.read(memory)?.integer()? as u16))),
            Self::Equal(equal, left, right) => Scalar::Bool((left.read(memory)? == right.read(memory)?) == *equal),
            Self::Binary(op, left, right) => op.evaluate(left.read(memory)?, right.read(memory)?)?,
            Self::Real(op, left, right) => {
                let result = left.read(memory)?.real()?.binary(op, right.read(memory)?.real()?);
                Scalar::Float(result.map_err(|error| format!("cpu_real_result_overflow: {op}: {error}"))?)
            }
            Self::Convert(call, value) => call.evaluate(value.read(memory)?)?,
        })
    }
}

enum Operation {
    Assign(Arg, Expr),
    If(Expr, Program, Program),
    AssignElement(Element, Expr),
    AssignElementBit(Element, u8, Expr),
    For(Box<Loop>),
    Case(Expr, Vec<(Vec<(i16, i16)>, Program)>, Program),
    Exit,
    Interrupts(Expr, bool),
    ReadClock(Expr, Box<[Arg; 7]>),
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
            if self.body.run_nested(memory, Some(passes))? == Flow::Exit {
                return Ok(());
            }
            let control = memory.read(&self.control)?.integer()? as i16;
            let step = if self.step_kept { compared } else { self.step.read(memory)? };
            let step = step.integer()? as i16;
            memory.write(&self.control, Scalar::Int(control.wrapping_add(step).into()))?;
        }
        Err(format!("loop_limit: FOR {LOOP_LIMIT}"))
    }
}

#[derive(Debug, PartialEq)]
enum Flow {
    Next,
    /// An EXIT ran, and the innermost loop has not ended yet.
    Exit,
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
                    Step::AssignBit { target, value } if target.ty()? == Type::Bool && value.ty()? == Type::Bool => {
                        let value = Expr::compile(value)?;
                        match target {
                            Value::Bit(word, bit) => match word.as_ref() {
                                Value::Read(place) => Operation::Assign(operand(place, true)?.word_bit(*bit), value),
                                Value::Element(element) => {
                                    Operation::AssignElementBit(Element::compile(element)?, *bit, value)
                                }
                                _ => return Err("PLCopen XML: ビットの指定が不正です".into()),
                            },
                            _ => return Err("PLCopen XML: ビットの指定が不正です".into()),
                        }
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
                    Step::Exit => Operation::Exit,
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
                    Step::ReadClock { condition, words }
                        if condition.ty()? == Type::Bool
                            && words.iter().all(|word| matches!(word.ty, Type::Int | Type::Word)) =>
                    {
                        let words = words.iter().map(|word| operand(word, true)).collect::<Result<Vec<_>>>()?;
                        let words = words.try_into().map_err(|_| "PLCopen XML: DATERD には 7 ワードが必要です")?;
                        Operation::ReadClock(Expr::compile(condition)?, Box::new(words))
                    }
                    _ => return Err("PLCopen XML: 代入先または条件の型が不正です".into()),
                })
            })
            .collect::<Result<_>>()
            .map(Self)
    }

    pub fn run(&self, memory: &mut Memory) -> Result<()> {
        match self.run_nested(memory, None)? {
            Flow::Next => Ok(()),
            Flow::Exit => Err("PLCopen XML: FOR の外に EXIT があります".into()),
        }
    }

    /// `passes`: what is left for the loop this program is in.
    fn run_nested(&self, memory: &mut Memory, mut passes: Option<&mut usize>) -> Result<Flow> {
        for (index, operation) in self.0.iter().enumerate() {
            let result = match operation {
                Operation::Assign(target, value) => value
                    .read(memory)
                    .and_then(|value| memory.write(target, value))
                    .map(|()| Flow::Next),
                Operation::AssignElement(target, value) => value.read(memory).and_then(|value| {
                    let target = target.resolve(memory, true)?;
                    memory.write(&target, value).map(|()| Flow::Next)
                }),
                Operation::AssignElementBit(target, bit, value) => value.read(memory).and_then(|value| {
                    let target = target.resolve(memory, true)?.word_bit(*bit);
                    memory.write(&target, value).map(|()| Flow::Next)
                }),
                Operation::For(source) => match passes.as_deref_mut() {
                    Some(passes) => source.run(memory, passes),
                    None => source.run(memory, &mut { NEST_LIMIT }),
                }
                .map(|()| Flow::Next),
                Operation::Exit => Ok(Flow::Exit),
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
                Operation::ReadClock(condition, words) => {
                    condition.read(memory).and_then(Scalar::bit).and_then(|on| {
                        if on { memory.clock_transfer(true, words) } else { Ok(()) }
                    })
                    .map(|()| Flow::Next)
                }
                Operation::Interrupts(condition, enable) => {
                    condition.read(memory).and_then(Scalar::bit).map(|on| {
                        if on {
                            memory.interrupts_enabled = *enable;
                        }
                        Flow::Next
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
            match result {
                Ok(Flow::Next) => {}
                Ok(Flow::Exit) => return Ok(Flow::Exit),
                Err(error) => {
                    if !memory.skip_operation_error(&error, || {
                        format!("PLCopen XML 文{}: {error}", index + 1)
                    }) {
                        return Err(error);
                    }
                }
            }
        }
        Ok(Flow::Next)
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
            bits: false,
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
    fn an_exit_leaves_the_innermost_loop_and_keeps_its_control_variable() {
        let place = |row: i32| Place { name: format!("_lid/1/{row}"), ty: Type::Int };
        let read = |row| Box::new(Value::Read(place(row)));
        let count = |row| Step::Assign { target: place(row), value: Value::Binary(Binary::Add, read(row), Box::new(Value::Int(1))) };
        let exit_at = |row, value| Step::If {
            condition: Value::Binary(Binary::Equal, read(row), Box::new(Value::Int(value))),
            yes: vec![Step::Exit, count(9)],
            no: vec![],
        };
        let each = |row, last, body| Step::For {
            control: place(row),
            first: Value::Int(0),
            last: Value::Int(last),
            step: Value::Int(1),
            step_kept: false,
            body,
        };
        // The inner loop is left at 1 in all of the 3 outer passes, and the outer one runs to its end.
        let inner = each(2, 5, vec![count(3), exit_at(2, 1), count(4)]);
        let program = Program::compile(&[each(1, 2, vec![inner, count(5)]), count(6)]).unwrap();
        let mut memory = Memory::default();
        for row in 1..=9 {
            memory.write(&operand(&place(row), true).unwrap(), Scalar::Int(0)).unwrap();
        }
        program.run(&mut memory).unwrap();
        for (row, value) in [(1, 3), (2, 1), (3, 6), (4, 3), (5, 3), (6, 1), (9, 0)] {
            assert_eq!(memory.read(&operand(&place(row), false).unwrap()), Ok(Scalar::Int(value)), "{row}");
        }
        let error = Program::compile(&[Step::Exit]).unwrap().run(&mut memory).unwrap_err();
        assert!(error.contains("EXIT"), "{error}");
    }

    #[test]
    fn a_division_by_zero_can_be_skipped_and_a_lost_conversion_stops() {
        let place = |name: &str, ty| Place { name: name.into(), ty };
        let read = |name: &str, ty| Box::new(Value::Read(place(name, ty)));
        let divide = |op, ty| Value::Binary(op, read("D0", ty), read("D10", ty));
        let long = Box::new(Value::Dint(32768));
        for (ty, value, reason) in [
            (Type::Int, divide(Binary::Divide, Type::Int), "division_by_zero"),
            (Type::Word, divide(Binary::Divide, Type::Word), "division_by_zero"),
            (Type::Dint, divide(Binary::Divide, Type::Dint), "division_by_zero"),
            (Type::Real, divide(Binary::Divide, Type::Real), "division_by_zero"),
            (Type::Int, divide(Binary::Remainder, Type::Int), "division_by_zero"),
            (Type::Word, divide(Binary::Remainder, Type::Word), "division_by_zero"),
            (Type::Int, Value::Convert(Type::Int, long), "conversion_out_of_range"),
        ] {
            let program = Program::compile(&[
                Step::Assign { target: place("D20", ty), value },
                Step::Assign { target: place("D30", Type::Int), value: Value::Int(7) },
            ])
            .unwrap();
            let later = operand(&place("D30", Type::Int), false).unwrap();
            let mut memory = Memory::default();
            let error = program.run(&mut memory).unwrap_err();
            assert!(error.starts_with(reason), "{error}");
            assert_eq!(memory.read(&later).unwrap(), Scalar::Int(0));
            memory.skip_operation_errors = true;
            // As in the ST of a GX3.
            let skipped = reason == "division_by_zero";
            assert_eq!(program.run(&mut memory).is_ok(), skipped, "{reason}");
            assert_eq!(memory.read(&later).unwrap(), Scalar::Int(if skipped { 7 } else { 0 }));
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
