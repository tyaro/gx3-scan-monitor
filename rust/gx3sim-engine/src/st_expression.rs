//! ST expressions whose source spans and MIL operand types were bound in the IR.
pub(crate) mod strings;
use crate::ethernet_socket::{Call as SocketCall, Instruction as SocketInstruction};
use crate::memory::{Arg, Code, Memory, Scalar, TransferValue, UnwrittenValue};
use crate::real::Real32;
use crate::st::{
    frame::{readable, Address, FunctionCall, Output, StMemory},
    order::{self, Slot, Step},
    Compiler,
};
use gx3sim_ir::st::{ActualSource, StArgumentBinding, StCallBinding, StNode, StOperatorBinding};
use std::collections::HashMap;

type Result<T> = std::result::Result<T, String>;
type Bindings<'a> = HashMap<(i64, i64), &'a StOperatorBinding>;
type Calls<'a> = HashMap<(i64, i64), &'a StCallBinding>;

pub(crate) enum Expression {
    /// Calls that may change what the value reads, in the saved order, and then the value.
    Ordered(Vec<Step>, Box<Expression>),
    /// The value a step of the order gave.
    Slot(Slot),
    WordString(Arg),
    StringLiteral(Vec<u8>),
    WideLiteral(Vec<u16>),
    StringCall(strings::Op, Vec<Expression>),
    Address(Address),
    Project(Box<FunctionCall>),
    CompiledProject {
        inputs: Vec<(Arg, Expression)>,
        body: std::sync::Arc<crate::fb::FunctionBody>,
        result: Arg,
        outputs: Vec<(Arg, Address)>,
        consumer: Code,
    },
    Literal(Scalar),
    Enabled {
        name: String,
        enable: Box<Expression>,
        eno: Address,
        call: Box<Expression>,
        /// EN also gates the move of the result: the destination keeps its value while EN is FALSE.
        gated: bool,
    },
    EnoCall(Box<Expression>, Box<EnoAction>),
    Mux(Box<[Expression; 4]>),
    Select(Box<[Expression; 3]>),
    SignedLimit(Box<[Expression; 3]>),
    SetBit(Box<[Expression; 2]>),
    CopyBit(Box<[Expression; 3]>),
    MoveValue(Box<Expression>),
    Unary(UnaryCall, Box<Expression>),
    Limit(Box<[Expression; 3]>),
    WordLimit(Box<[Expression; 3]>),
    Binary(BinaryOp, Box<Expression>, Box<Expression>),
}

pub(crate) enum EnoAction {
    Bin(Expression, Address),
    Exchange(Address, Address),
    Swap(Address),
    AddressR08en(Arg, Address),
    WideWords { source: Expression, length: Expression, target: Address },
    Socket {
        instruction: SocketInstruction,
        unit: Expression,
        connection: Expression,
        control: u32,
        data: Option<u32>,
        done: u32,
    },
}

pub(crate) enum BinaryOp {
    Add,
    Subtract,
    Multiply,
    Divide,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    DintAdd,
    DintSubtract,
    DintMultiply,
    DintDivide,
    Shift(Shift, u32),
    WordFun(WordFun),
    /// MAX or MIN of words whose declaration, and so the sign, is not known.
    AmbiguousExtreme { max: bool },
    GetBit,
    Exponent,
    TimeArithmetic(TimeArithmetic),
    IntAdd,
    IntSubtract,
    IntMultiply,
    IntDivide,
    IntRemainder,
    IntGreater,
    IntLess,
    IntLessEqual,
    IntEqual,
    IntNotEqual,
    RealLess,
    RealLessEqual,
    RealGreater,
    RealGreaterEqual,
    RealEqual,
    RealNotEqual,
    RealAdd,
    RealMultiply,
    RealSubtract,
    RealDivide,
    RealPower,
    Or,
    Xor,
    IntGreaterEqual,
    /// WORD operands, and DWORD ones.
    UnsignedWord(Unsigned),
    UnsignedDouble(Unsigned),
    And,
    BoolEqual,
    TextEqual,
    TextLess,
    TextGreater,
}

pub(crate) enum TimeArithmetic {
    Add,
    Subtract,
    Multiply,
    Divide,
}

pub(crate) enum Unsigned {
    Add,
    Subtract,
    Multiply,
    Divide,
    Remainder,
    And,
    Or,
    Xor,
}

pub(crate) enum WordFun {
    Add,
    And,
    Or,
    Xor,
    Max,
    Min,
    Multiply,
    Mod,
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
}

pub(crate) enum Shift {
    Left,
    Right,
    RotateRight,
    RotateLeft,
}

impl Unsigned {
    /// The low bits are right for narrower operands too, once the result is cut to their width.
    fn evaluate(&self, a: u32, b: u32) -> Result<u32> {
        Ok(match self {
            Self::Add => a.wrapping_add(b),
            Self::Subtract => a.wrapping_sub(b),
            Self::Multiply => a.wrapping_mul(b),
            Self::Divide => a.checked_div(b).ok_or("division_by_zero: StDivOp")?,
            Self::Remainder => a.checked_rem(b).ok_or("division_by_zero: StModOp")?,
            Self::And => a & b,
            Self::Or => a | b,
            Self::Xor => a ^ b,
        })
    }
}

impl BinaryOp {
    fn bound(binding: &StOperatorBinding) -> Result<Self> {
        if let [left, right, out] = binding.operand_types.as_slice() {
            if left == right {
                let operation = match (binding.result.as_str(), binding.operation.as_str()) {
                    ("condition", "GT")
                        if matches!(left.as_str(), "Ar32" | "Ar64" | "A16s" | "A16u" | "A32s" | "A32u") =>
                    {
                        "StGtOp"
                    }
                    ("condition", "LE") if matches!(left.as_str(), "Ar32" | "A16s" | "A16u" | "A32s" | "A32u") => "StLeOp",
                    ("condition", "LT") if matches!(left.as_str(), "Ar32" | "A16s" | "A16u" | "A32s" | "A32u") => "StLtOp",
                    ("condition", "GE") if matches!(left.as_str(), "Ar32" | "Ar64" | "A16s" | "A16u" | "A32s" | "A32u") => "StGeOp",
                    ("condition", "EQ") if matches!(left.as_str(), "Ar32" | "A16s" | "A16u" | "A32s" | "A32u") => "StEqOp",
                    ("condition", "NE") if matches!(left.as_str(), "Ar32" | "A16s" | "A16u" | "A32s" | "A32u") => "StNeOp",
                    ("condition", "AND_CONTACTS") if left == "Abl" => "BitAndOp",
                    ("condition", "OR_CONTACTS") if left == "Abl" => "BitOrOp",
                    (_, operation) => operation,
                };
                let key = (
                    left.as_str(),
                    out.as_str(),
                    binding.operator.as_str(),
                    operation,
                );
                match key {
                    ("Ar64", "Ar64", "+", "StAddOp") => return Ok(Self::Add),
                    ("Ar64", "Ar64", "-", "StSubOp") => return Ok(Self::Subtract),
                    ("Ar64", "Ar64", "*", "StMulOp") => return Ok(Self::Multiply),
                    ("Ar64", "Ar64", "/", "StDivOp") => return Ok(Self::Divide),
                    ("Ar64", "Abl", "<", "StLtOp") => return Ok(Self::Less),
                    ("Ar64", "Abl", "<=", "StLeOp") => return Ok(Self::LessEqual),
                    ("Ar64", "Abl", ">", "StGtOp") => return Ok(Self::Greater),
                    ("Ar64", "Abl", ">=", "StGeOp") => return Ok(Self::GreaterEqual),
                    ("Ar32", "Ar32", "-", "StSubOp") => return Ok(Self::RealSubtract),
                    ("Ar32", "Ar32", "/", "StDivOp") => return Ok(Self::RealDivide),
                    ("Ar32", "Ar32", "+", "StAddOp") => return Ok(Self::RealAdd),
                    ("Ar32", "Ar32", "*", "StMulOp") => return Ok(Self::RealMultiply),
                    ("Ar32", "Ar32", "**", "StPowerOp") => return Ok(Self::RealPower),
                    ("Ar32", "Abl", ">", "StGtOp") => return Ok(Self::RealGreater),
                    ("Ar32", "Abl", ">=", "StGeOp") => return Ok(Self::RealGreaterEqual),
                    ("Ar32", "Abl", "<", "StLtOp") => return Ok(Self::RealLess),
                    ("Ar32", "Abl", "<=", "StLeOp") => return Ok(Self::RealLessEqual),
                    ("Ar32", "Abl", "=", "StEqOp") => return Ok(Self::RealEqual),
                    ("Ar32", "Abl", "<>", "StNeOp") => return Ok(Self::RealNotEqual),
                    ("A32s", "A32s", "+", "StAddOp") => return Ok(Self::DintAdd),
                    ("A32s", "A32s", "-", "StSubOp") => return Ok(Self::DintSubtract),
                    ("A32s", "A32s", "*", "StMulOp") => return Ok(Self::DintMultiply),
                    ("A32s", "A32s", "/", "StDivOp") => return Ok(Self::DintDivide),
                    ("A32s", "A32s", "MOD", "StModOp") => return Ok(Self::IntRemainder),
                    ("A16s", "A16s", "+", "StAddOp") => return Ok(Self::IntAdd),
                    ("A16s", "A16s", "-", "StSubOp") => return Ok(Self::IntSubtract),
                    ("A16s", "A16s", "*", "StMulOp") => return Ok(Self::IntMultiply),
                    ("A16s", "A16s", "/", "StDivOp") => return Ok(Self::IntDivide),
                    ("A16s", "A16s", "MOD", "StModOp") => return Ok(Self::IntRemainder),
                    ("A16u", "A16u", "+", "StAddOp") => return Ok(Self::UnsignedWord(Unsigned::Add)),
                    ("A16u", "A16u", "-", "StSubOp") => return Ok(Self::UnsignedWord(Unsigned::Subtract)),
                    ("A16u", "A16u", "*", "StMulOp") => return Ok(Self::UnsignedWord(Unsigned::Multiply)),
                    ("A16u", "A16u", "/", "StDivOp") => return Ok(Self::UnsignedWord(Unsigned::Divide)),
                    ("A16u", "A16u", "MOD", "StModOp") => return Ok(Self::UnsignedWord(Unsigned::Remainder)),
                    ("A16u", "A16u", "AND" | "&", "BitAndOp") => return Ok(Self::UnsignedWord(Unsigned::And)),
                    ("A16u", "A16u", "OR", "BitOrOp") => return Ok(Self::UnsignedWord(Unsigned::Or)),
                    ("A16u", "A16u", "XOR", "BitXorOp") => return Ok(Self::UnsignedWord(Unsigned::Xor)),
                    ("A32u", "A32u", "+", "StAddOp") => return Ok(Self::UnsignedDouble(Unsigned::Add)),
                    ("A32u", "A32u", "-", "StSubOp") => return Ok(Self::UnsignedDouble(Unsigned::Subtract)),
                    ("A32u", "A32u", "*", "StMulOp") => return Ok(Self::UnsignedDouble(Unsigned::Multiply)),
                    ("A32u", "A32u", "/", "StDivOp") => return Ok(Self::UnsignedDouble(Unsigned::Divide)),
                    ("A32u", "A32u", "MOD", "StModOp") => return Ok(Self::UnsignedDouble(Unsigned::Remainder)),
                    ("A32u", "A32u", "AND" | "&", "BitAndOp") => return Ok(Self::UnsignedDouble(Unsigned::And)),
                    ("A32u", "A32u", "OR", "BitOrOp") => return Ok(Self::UnsignedDouble(Unsigned::Or)),
                    ("A32u", "A32u", "XOR", "BitXorOp") => return Ok(Self::UnsignedDouble(Unsigned::Xor)),
                    ("A16s" | "A16u" | "A32s" | "A32u", "Abl", ">", "StGtOp") => return Ok(Self::IntGreater),
                    ("A16s" | "A16u" | "A32s" | "A32u", "Abl", "<", "StLtOp") => return Ok(Self::IntLess),
                    ("A16s" | "A16u" | "A32s" | "A32u", "Abl", "<=", "StLeOp") => return Ok(Self::IntLessEqual),
                    ("A16s" | "A16u" | "A32s" | "A32u", "Abl", "<>", "StNeOp") => return Ok(Self::IntNotEqual),
                    ("A16s" | "A16u" | "A32s" | "A32u", "Abl", "=", "StEqOp") => return Ok(Self::IntEqual),
                    ("A16s" | "A16u" | "A32s" | "A32u", "Abl", ">=", "StGeOp") => return Ok(Self::IntGreaterEqual),
                    ("Abl", "Abl", "OR", "BitOrOp") => return Ok(Self::Or),
                    ("Abl", "Abl", "XOR", "BitXorOp") => return Ok(Self::Xor),
                    ("Abl", "Abl", "<>", "StNeOp") => return Ok(Self::Xor),
                    ("Abl", "Abl", "AND" | "&", "BitAndOp") => return Ok(Self::And),
                    ("Abl", "Abl", "=", "StEqOp") => return Ok(Self::BoolEqual),
                    ("Ass", "Abl", "=", "StEqOp") => return Ok(Self::TextEqual),
                    ("Ass", "Abl", "<", "StLtOp") => return Ok(Self::TextLess),
                    ("Ass", "Abl", ">", "StGtOp") => return Ok(Self::TextGreater),
                    _ => {}
                }
            }
        }
        Err(format!(
            "unregistered ST operator {} {} {:?}",
            binding.operator, binding.operation, binding.operand_types
        ))
    }

    pub(crate) fn evaluate(&self, left: Scalar, right: Scalar) -> Result<Scalar> {
        Ok(match self {
            Self::TimeArithmetic(operation) => {
                let left = left.integer()? as i32;
                let right = right.integer()?;
                let result = match operation {
                    TimeArithmetic::Add => left.wrapping_add(right as i32),
                    TimeArithmetic::Subtract => left.wrapping_sub(right as i32),
                    TimeArithmetic::Multiply => left.wrapping_mul(i32::from(right as i16)),
                    TimeArithmetic::Divide => {
                        let divisor = i32::from(right as i16);
                        if divisor == 0 {
                            return Err("division_by_zero: StDivOp".into());
                        }
                        left.wrapping_div(divisor)
                    }
                };
                Scalar::Int(i64::from(result as u32))
            }
            Self::AmbiguousExtreme { max } => {
                let (a, b) = (left.integer()? as u16, right.integer()? as u16);
                // Both readings order the two alike exactly when the signs are equal.
                if (a ^ b) & 0x8000 != 0 {
                    return Err(format!("signedness_unresolved: {}", if *max { "MAX" } else { "MIN" }));
                }
                Scalar::Int(i64::from(if *max { a.max(b) } else { a.min(b) }))
            }
            Self::WordFun(op) => {
                let a = left.integer()? as i16;
                let b = right.integer()? as i16;
                match op {
                    WordFun::Eq => Scalar::Bool(a == b),
                    WordFun::Ne => Scalar::Bool(a != b),
                    WordFun::Lt => Scalar::Bool(a < b),
                    WordFun::Le => Scalar::Bool(a <= b),
                    WordFun::Gt => Scalar::Bool(a > b),
                    WordFun::Ge => Scalar::Bool(a >= b),
                    other => {
                        let value = match other {
                            WordFun::And => a & b,
                            WordFun::Or => a | b,
                            WordFun::Xor => a ^ b,
                            WordFun::Max => a.max(b),
                            WordFun::Min => a.min(b),
                            WordFun::Add => a.wrapping_add(b),
                            WordFun::Multiply => a.wrapping_mul(b),
                            WordFun::Mod if b != 0 => a.wrapping_rem(b),
                            WordFun::Mod => return Err("division_by_zero: StModOp".into()),
                            _ => unreachable!(),
                        };
                        Scalar::Int(i64::from(value as u16))
                    }
                }
            }
            Self::GetBit => {
                let position = right.integer()?;
                if !(0..16).contains(&position) {
                    return Err(format!("bit_index_range: {position}"));
                }
                Scalar::Bool(left.integer()? & (1 << position) != 0)
            }
            Self::Shift(operation, width) => {
                let value = left.integer()? as u32;
                let count = right.integer()? as u32 & (width - 1);
                let mask = u32::MAX >> (32 - width);
                let result = match operation {
                    Shift::Left => value << count,
                    Shift::Right => value >> count,
                    Shift::RotateLeft => (value << count) | value.wrapping_shr(width - count),
                    Shift::RotateRight => (value >> count) | value.wrapping_shl(width - count),
                };
                Scalar::Int(i64::from(result & mask))
            }
            Self::Exponent => {
                let base = left.real()?.as_f64();
                let exponent = right.integer()? as i16;
                if base.to_bits() == (-0.0_f64).to_bits() || (base as f32).is_subnormal() {
                    return Err(format!("real_operand_invalid: {base:?}"));
                }
                if base == 0.0 && exponent < 0 {
                    return Err(format!("real_domain: EXPT {base:?}"));
                }
                let result = base.powf(f64::from(exponent));
                if !result.is_finite() {
                    return Err(format!("real_overflow: EXPT {base:?}"));
                }
                Scalar::Float(Real32::new(
                    if result.abs() < f64::from(f32::MIN_POSITIVE) {
                        0.0
                    } else {
                        result
                    },
                )?)
            }
            Self::UnsignedWord(op) => {
                let (a, b) = (left.integer()? as u16, right.integer()? as u16);
                Scalar::Int(i64::from(op.evaluate(a.into(), b.into())? as u16))
            }
            Self::UnsignedDouble(op) => {
                Scalar::Int(i64::from(op.evaluate(left.integer()? as u32, right.integer()? as u32)?))
            }
            Self::IntGreaterEqual => Scalar::Bool(left.integer()? >= right.integer()?),
            Self::Or => Scalar::Bool(left.bit()? | right.bit()?),
            Self::Xor => Scalar::Bool(left.bit()? ^ right.bit()?),
            Self::And => Scalar::Bool(left.bit()? & right.bit()?),
            Self::BoolEqual => Scalar::Bool(left.bit()? == right.bit()?),
            Self::TextEqual | Self::TextLess | Self::TextGreater => return Err("ST STRING comparison requires text operands".into()),
            Self::DintAdd => Scalar::Int(i64::from(
                (left.integer()? as i32).wrapping_add(right.integer()? as i32),
            )),
            Self::DintSubtract => Scalar::Int(i64::from(
                (left.integer()? as i32).wrapping_sub(right.integer()? as i32),
            )),
            Self::DintMultiply => Scalar::Int(i64::from(
                (left.integer()? as i32).wrapping_mul(right.integer()? as i32),
            )),
            Self::DintDivide => {
                let divisor = right.integer()? as i32;
                if divisor == 0 {
                    return Err("division_by_zero: StDivOp".into());
                }
                Scalar::Int(i64::from((left.integer()? as i32).wrapping_div(divisor)))
            }
            Self::IntAdd => Scalar::Int(i64::from(
                (left.integer()? as i16).wrapping_add(right.integer()? as i16),
            )),
            Self::IntSubtract => Scalar::Int(i64::from(
                (left.integer()? as i16).wrapping_sub(right.integer()? as i16),
            )),
            Self::IntMultiply => Scalar::Int(i64::from(
                (left.integer()? as i16).wrapping_mul(right.integer()? as i16),
            )),
            Self::IntDivide => {
                let divisor = right.integer()? as i16;
                if divisor == 0 {
                    return Err("division_by_zero: StDivOp".into());
                }
                Scalar::Int(i64::from((left.integer()? as i16).wrapping_div(divisor)))
            }
            Self::IntRemainder => {
                let divisor = right.integer()?;
                if divisor == 0 {
                    return Err("division_by_zero: StModOp".into());
                }
                Scalar::Int(left.integer()? % divisor)
            }
            Self::IntGreater => Scalar::Bool(left.integer()? > right.integer()?),
            Self::IntLess => Scalar::Bool(left.integer()? < right.integer()?),
            Self::IntLessEqual => Scalar::Bool(left.integer()? <= right.integer()?),
            Self::IntNotEqual => Scalar::Bool(left.integer()? != right.integer()?),
            Self::IntEqual => Scalar::Bool(left.integer()? == right.integer()?),
            Self::RealLess => Scalar::Bool(left.real()? < right.real()?),
            Self::RealLessEqual => Scalar::Bool(left.real()? <= right.real()?),
            Self::RealGreater => Scalar::Bool(left.real()? > right.real()?),
            Self::RealGreaterEqual => Scalar::Bool(left.real()? >= right.real()?),
            Self::RealEqual => Scalar::Bool(left.real()? == right.real()?),
            Self::RealNotEqual => Scalar::Bool(left.real()? != right.real()?),
            Self::RealAdd => Scalar::Float(left.real()?.binary("AddOpe", right.real()?)?),
            Self::RealSubtract => Scalar::Float(left.real()?.binary("SubOpe", right.real()?)?),
            Self::RealDivide => {
                let (a, b) = (left.real()?, right.real()?);
                if b.as_f64() == 0.0 {
                    return Err("division_by_zero: StDivOp".into());
                }
                Scalar::Float(Real32::new(a.as_f64() / b.as_f64())?)
            }
            Self::RealMultiply => Scalar::Float(left.real()?.binary("MulOpe", right.real()?)?),
            Self::RealPower => {
                // ST ** preserves subnormals. FBD POW has different operand
                // and underflow rules. Python uses math.pow, then rounds once.
                let a = left.real()?.as_f64();
                let b = right.real()?.as_f64();
                let result = a.powf(b);
                if !result.is_finite() {
                    return Err(format!("power_domain: {a:?} ** {b:?}"));
                }
                Scalar::Float(Real32::new(result)?)
            }
            Self::Add => finite(left.long_real()? + right.long_real()?)?,
            Self::Subtract => finite(left.long_real()? - right.long_real()?)?,
            Self::Multiply => finite(left.long_real()? * right.long_real()?)?,
            Self::Divide => {
                let (a, b) = (left.long_real()?, right.long_real()?);
                if b == 0.0 {
                    return Err("division_by_zero: StDivOp".into());
                }
                finite(a / b)?
            }
            Self::Less => Scalar::Bool(left.long_real()? < right.long_real()?),
            Self::LessEqual => Scalar::Bool(left.long_real()? <= right.long_real()?),
            Self::Greater => Scalar::Bool(left.long_real()? > right.long_real()?),
            Self::GreaterEqual => Scalar::Bool(left.long_real()? >= right.long_real()?),
        })
    }
}

pub(crate) enum UnaryCall {
    NegateReal,
    NegateLongReal,
    NegateWord,
    NegateDouble,
    NotBool,
    BoolToInteger,
    IntegerToBool,
    LowWord,
    SignedLowWord,
    SignExtendWord(Code),
    FromSignedWord,
    FromSignedDoubleWord,
    RealToInt,
    Widen,
    Narrow,
    LongRealToDint { signed_read: bool },
    SquareRoot,
    RealFunction(RealFunction),
    DintToInt(bool),
    Identity,
    NotWord,
    NotDouble,
    /// A 32-bit result of a call, as an operand of a signed or an unsigned operation.
    AsDouble(Code),
    /// Whether the result is an operand of a signed operation.
    AbsWord(bool),
    /// The same for a DINT.
    AbsDouble(bool),
    AbsReal,
    AbsLongReal,
    SignedToLreal(Code),
    RealToInteger { wide: bool, result: Code },
    CheckedReal(Code),
    ToBcd { source: Code, digits: usize },
    FromBcd { digits: usize },
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum RealFunction {
    Ln,
    Log,
    Exp,
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
}

impl RealFunction {
    fn evaluate(self, source: Real32) -> Result<Scalar> {
        let value = source.as_f64();
        let minimum = f64::from(f32::MIN_POSITIVE);
        if (value == 0.0 && value.is_sign_negative())
            || (matches!(self, Self::Log | Self::Exp) && value != 0.0 && value.abs() < minimum)
        {
            return Err(format!("real_operand_invalid: {value:?}"));
        }
        let result = match self {
            // SH081226AG writes the base as 2.71828, but the CPU simulator of GX Works3 uses e.
            Self::Ln => value.ln(),
            Self::Log => value.log10(),
            Self::Exp => value.exp(),
            Self::Sin => value.sin(),
            Self::Cos => value.cos(),
            Self::Tan => value.tan(),
            Self::Asin => value.asin(),
            Self::Acos => value.acos(),
            Self::Atan => value.atan(),
        };
        if result.is_nan() || (matches!(self, Self::Ln | Self::Log) && value <= 0.0) {
            let name = format!("{self:?}").to_uppercase();
            return Err(format!("real_domain: {name} {value:?}"));
        }
        if !result.is_finite() {
            return Err(format!("real_overflow: EXP {value:?}"));
        }
        Ok(Scalar::Float(Real32::new(if result.abs() < minimum {
            0.0
        } else {
            result
        })?))
    }
}

fn checked_real_operand(value: f64, wide: bool) -> Result<()> {
    let minimum = if wide {
        f64::MIN_POSITIVE
    } else {
        f64::from(f32::MIN_POSITIVE)
    };
    if value.to_bits() == (-0.0f64).to_bits() || (value != 0.0 && value.abs() < minimum) {
        return Err(format!("real_operand_invalid: {value:?}"));
    }
    Ok(())
}

impl UnaryCall {
    pub(crate) fn evaluate(&self, source: Scalar) -> Result<Scalar> {
        Ok(match self {
            // -(0.0) is 0.0 without a sign, as the CPU simulator of GX Works3 shows for a REAL.
            Self::NegateReal => Scalar::Float(Real32::new(0.0 - source.real()?.as_f64())?),
            Self::NegateLongReal => Scalar::LongReal(0.0 - source.long_real()?),
            Self::NegateWord => {
                // -(-32768) stays -32768, as the CPU simulator of GX Works3 shows.
                Scalar::Int(i64::from((source.integer()? as i16).wrapping_neg()))
            }
            Self::NegateDouble => Scalar::Int(i64::from((source.integer()? as i32).wrapping_neg())),
            Self::NotBool => Scalar::Bool(!source.bit()?),
            Self::BoolToInteger => Scalar::Int(i64::from(source.bit()?)),
            Self::IntegerToBool => Scalar::Bool(source.integer()? != 0),
            Self::LowWord => Scalar::Int(i64::from(source.integer()? as u16)),
            Self::SignedLowWord => Scalar::Int(i64::from(source.integer()? as i16)),
            Self::FromSignedWord => {
                Scalar::Float(Real32::new(f64::from(source.integer()? as i16))?)
            }
            Self::FromSignedDoubleWord => {
                Scalar::Float(Real32::new(f64::from(source.integer()? as i32))?)
            }
            Self::SignExtendWord(consumer) => {
                consumer.normalize(Scalar::Int(i64::from(source.integer()? as i16)))?
            }
            Self::RealToInt => Scalar::Int(source.real()?.to_signed("A16s")?),
            Self::Widen => Scalar::LongReal(source.real()?.as_f64()),
            Self::Narrow => Scalar::Float(Real32::new(source.long_real()?)?),
            Self::LongRealToDint { signed_read } => {
                let value = source.long_real()?;
                let rounded = value.round();
                if !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&rounded) {
                    return Err(format!("conversion_out_of_range: {value} to A32"));
                }
                let signed = rounded as i32;
                Scalar::Int(if *signed_read {
                    i64::from(signed)
                } else {
                    i64::from(signed as u32)
                })
            }
            Self::RealFunction(op) => op.evaluate(source.real()?)?,
            Self::ToBcd {
                source: signed,
                digits,
            } => {
                let n = signed.normalize(source)?.integer()?;
                if !(0..10_i64.pow(*digits as u32)).contains(&n) {
                    return Err(format!("conversion_out_of_range: {n} to BCD{digits}"));
                }
                Scalar::Int(i64::from_str_radix(&n.to_string(), 16).map_err(|e| e.to_string())?)
            }
            Self::FromBcd { digits } => {
                let digits = format!("{:0digits$X}", source.integer()?);
                Scalar::Int(
                    digits
                        .parse()
                        .map_err(|_| format!("bcd_digit_invalid: {digits}H"))?,
                )
            }
            Self::SignedToLreal(code) => {
                Scalar::LongReal(code.normalize(source)?.integer()? as f64)
            }
            Self::RealToInteger { wide, result } => {
                let value = if *wide {
                    source.long_real()?
                } else {
                    source.real()?.as_f64()
                };
                checked_real_operand(value, *wide)?;
                let (lo, hi, width) = if matches!(result, Code::Word | Code::Signed16) {
                    (i16::MIN as f64, i16::MAX as f64, 16)
                } else {
                    (i32::MIN as f64, i32::MAX as f64, 32)
                };
                if value < lo || value > hi {
                    return Err(format!("conversion_out_of_range: {value:?} to INT{width}"));
                }
                result.normalize(Scalar::Int(value.round() as i64))?
            }
            Self::CheckedReal(result) => {
                let wide = matches!(result, Code::Real32);
                let value = if wide {
                    source.long_real()?
                } else {
                    source.real()?.as_f64()
                };
                checked_real_operand(value, wide)?;
                result.normalize(source)?
            }
            Self::Identity => source,
            Self::NotWord => Scalar::Int(i64::from(!(source.integer()? as u16))),
            Self::AsDouble(code) => code.normalize(source)?,
            Self::NotDouble => Scalar::Int(i64::from(!(source.integer()? as u32))),
            Self::AbsWord(signed_result) => {
                let word = (source.integer()? as i16).wrapping_abs();
                Scalar::Int(if *signed_result { i64::from(word) } else { i64::from(word as u16) })
            }
            Self::AbsDouble(signed_result) => {
                // The smallest DINT stays as it is, as the CPU simulator of GX Works3 shows.
                let double = (source.integer()? as i32).wrapping_abs();
                Scalar::Int(if *signed_result { i64::from(double) } else { i64::from(double as u32) })
            }
            Self::AbsReal => Scalar::Float(Real32::new(source.real()?.as_f64().abs())?),
            Self::AbsLongReal => Scalar::LongReal(source.long_real()?.abs()),
            Self::DintToInt(signed_result) => {
                let signed = source.integer()? as i32;
                let word = i16::try_from(signed)
                    .map_err(|_| format!("conversion_out_of_range: {signed} to INT16"))?;
                Scalar::Int(if *signed_result { i64::from(word) } else { i64::from(word as u16) })
            }
            Self::SquareRoot => {
                let value = source.real()?.as_f64();
                if value < 0.0 {
                    return Err(format!("sqrt_domain: {value}"));
                }
                Scalar::Float(Real32::new(value.sqrt())?)
            }
        })
    }
}

fn finite(value: f64) -> Result<Scalar> {
    if value.is_nan() {
        return Err("real_nan: Ar64".into());
    }
    if !value.is_finite() {
        return Err("real_overflow: Ar64".into());
    }
    Ok(Scalar::LongReal(value))
}

pub(crate) fn strip_parens(mut node: &StNode) -> Result<&StNode> {
    while node.kind == "paren" {
        let [inner] = node.children.as_slice() else {
            return Err("invalid ST parentheses".into());
        };
        node = inner;
    }
    Ok(node)
}

/// Whether the saved span of a writer names the value of this argument: the value itself, or the whole argument with
/// the parentheses around it, as gx3sim up to v0.3.0 exported it.
pub(crate) fn names_value(saved: (i64, i64), argument: &StNode, value: &StNode) -> bool {
    saved == (value.start, value.end) || saved == (argument.start, argument.end)
}

impl Expression {
    /// The address of a reference that has members after an index, or calculated indexes.
    pub(crate) fn indexed(
        node: &StNode,
        code: &str,
        bindings: &mut Bindings<'_>,
        calls: &mut Calls<'_>,
        scope: &Compiler<'_>,
    ) -> Result<Option<Address>> {
        let chained = crate::st::chained::index_nodes(node);
        let written = match (&chained, node.kind.as_str(), node.children.as_slice()) {
            (Some(indexes), ..) => indexes.clone(),
            (None, "index", [_, index]) if !matches!(index.kind.as_str(), "number" | "name") => {
                vec![index]
            }
            _ => return Ok(None),
        };
        let mut indexes = Self::indexes(written, bindings, calls, scope)?;
        if chained.is_some() {
            return Ok(Some(scope.chained_address(node, code, indexes)?));
        }
        let index = indexes.pop().ok_or("missing ST index")?;
        Ok(Some(scope.calculated_element(&node.children[0], code, index)?))
    }

    /// The values of the written indexes.
    pub(crate) fn indexes(
        written: Vec<&StNode>,
        bindings: &mut Bindings<'_>,
        calls: &mut Calls<'_>,
        scope: &Compiler<'_>,
    ) -> Result<Vec<Self>> {
        let mut indexes = Vec::with_capacity(written.len());
        for index in written {
            if crate::st::chained::is_reference(index) {
                let code = scope.index_code(index)?;
                indexes.push(Self::Address(match Self::indexed(index, code, bindings, calls, scope)? {
                    Some(address) => address,
                    None => scope.address(index, code, false, None)?.0,
                }));
                continue;
            }
            indexes.push(match scope.plain_index(index)? {
                Some(index) => index,
                None => {
                    let written = strip_parens(index)?;
                    let long = bindings
                        .get(&(written.start, written.end))
                        .and_then(|operator| operator.operand_types.last())
                        .is_some_and(|code| code == "A32s");
                    let code = if long { "A32s" } else { "A16s" };
                    Self::compile(index, code, "temporary", None, bindings, calls, scope)?
                }
            });
        }
        Ok(indexes)
    }

    pub fn compile(
        node: &StNode,
        code: &str,
        source_kind: &str,
        writer: Option<i64>,
        bindings: &mut Bindings<'_>,
        calls: &mut Calls<'_>,
        scope: &Compiler<'_>,
    ) -> Result<Self> {
        let node = strip_parens(node)?;
        let place = if scope.ordering() {
            let span = (node.start, node.end);
            match (bindings.get(&span), calls.get(&span)) {
                (Some(operator), _) => Some((operator.position, operator.position)),
                (_, Some(call)) => Some((call.frame_start, call.funcall_position)),
                _ => None,
            }
            .filter(|(start, _)| *start > 0)
        } else {
            None
        };
        let value = Self::compile_unordered(node, code, source_kind, writer, bindings, calls, scope)?;
        match place {
            Some(place) => scope.in_order(node, place, code, value),
            None => Ok(value),
        }
    }

    fn compile_unordered(
        node: &StNode,
        code: &str,
        source_kind: &str,
        writer: Option<i64>,
        bindings: &mut Bindings<'_>,
        calls: &mut Calls<'_>,
        scope: &Compiler<'_>,
    ) -> Result<Self> {
        if source_kind == "label" && writer.is_none() {
            if let Some(address) = Self::indexed(node, code, bindings, calls, scope)? {
                return Ok(Self::Address(address));
            }
        }
        if node.kind == "unary"
            && node.value == "-"
            && source_kind == "constant"
            && matches!(code, "Ar32" | "Ar64")
            && writer.is_none()
        {
            let [literal] = node.children.as_slice() else {
                return Err("invalid folded ST literal".into());
            };
            let binding = bindings
                .remove(&(node.start, node.end))
                .ok_or("ST operator_unbound")?;
            if binding.status != "constant_folded"
                || binding.arity != 1
                || binding.operator != "-"
                || binding.position != 0
                || !binding.operation.is_empty()
                || !matches!(literal.kind.as_str(), "number" | "melsec_constant")
            {
                return Err("invalid folded ST literal binding".into());
            }
            return match Self::compile(literal, code, "constant", None, bindings, calls, scope)? {
                Self::Literal(Scalar::Float(x)) => {
                    Ok(Self::Literal(Scalar::Float(Real32::new(-x.as_f64())?)))
                }
                Self::Literal(Scalar::LongReal(x)) => Ok(Self::Literal(Scalar::LongReal(-x))),
                _ => Err("invalid folded ST literal type".into()),
            };
        }
        // A MOV to an FB input or a function argument does not tell whether the value is signed.
        let code = match bindings.get(&(node.start, node.end)).and_then(|b| b.operand_types.last()) {
            Some(ty) if node.kind == "unary" && node.value.eq_ignore_ascii_case("NOT") => {
                match (code, ty.as_str()) {
                    ("A16", "A16u") => "A16u",
                    ("A32", "A32u") => "A32u",
                    _ => code,
                }
            }
            Some(ty) if node.kind == "unary" && node.value == "-" => match (code, ty.as_str()) {
                ("A16", "A16s") => "A16s",
                ("A32", "A32s") => "A32s",
                _ => code,
            },
            _ => code,
        };
        let unary = match (node.kind.as_str(), node.value.as_str(), code, source_kind) {
            ("unary", "-", "Ar32", "temporary" | "assignment_target") => Some(UnaryCall::NegateReal),
            ("unary", "-", "Ar64", "temporary" | "assignment_target") => Some(UnaryCall::NegateLongReal),
            ("unary", "-", "A32s", "temporary" | "assignment_target") => Some(UnaryCall::NegateDouble),
            ("unary", "-", "A16s", "temporary" | "assignment_target") => Some(UnaryCall::NegateWord),
            ("unary", "NOT", "Abl", "temporary" | "assignment_target" | "condition") => {
                Some(UnaryCall::NotBool)
            }
            ("unary", "NOT", "A16u", "temporary" | "assignment_target") => {
                Some(UnaryCall::NotWord)
            }
            ("unary", "NOT", "A32u", "temporary" | "assignment_target") => {
                Some(UnaryCall::NotDouble)
            }
            _ => None,
        };
        if let Some(unary) = unary {
            let [input] = node.children.as_slice() else {
                return Err("invalid ST negation".into());
            };
            let binding = bindings
                .remove(&(node.start, node.end))
                .ok_or("missing ST negation binding")?;
            if binding.status != "bound"
                || binding.arity != 1
                || !binding.operator.eq_ignore_ascii_case(&node.value)
                || binding.operation
                    != if source_kind == "condition" {
                        "NOT_CONTACT"
                    } else {
                        "StNotOp"
                    }
                || binding.result != source_kind
                || binding.position <= 0
                || writer.is_some_and(|p| p != binding.position)
                || binding.operand_types != [code, code]
                || bindings
                    .get(&(strip_parens(input)?.start, strip_parens(input)?.end))
                    .is_some_and(|operand| operand.position >= binding.position)
            {
                return Err("invalid ST negation binding".into());
            }
            let [operand_kind] = binding.operand_kinds.as_slice() else {
                return Err("invalid ST negation operand".into());
            };
            if operand_kind != "label"
                && !(matches!(unary, UnaryCall::NotBool | UnaryCall::NotWord | UnaryCall::NotDouble | UnaryCall::NegateWord
                        | UnaryCall::NegateDouble | UnaryCall::NegateReal | UnaryCall::NegateLongReal)
                    && (matches!(operand_kind.as_str(), "device" | "temporary")
                        || source_kind == "condition"))
                && !(matches!(unary, UnaryCall::NotWord | UnaryCall::NotDouble) && operand_kind == "constant")
            {
                return Err("invalid ST negation operand".into());
            }
            let value = Self::compile(input, code, operand_kind, None, bindings, calls, scope)?;
            return Ok(Self::Unary(unary, Box::new(value)));
        }
        if node.kind == "binary" {
            let binding = bindings
                .remove(&(node.start, node.end))
                .ok_or("ST operator_unbound")?;
            let [left, right] = node.children.as_slice() else {
                return Err("invalid ST binary expression".into());
            };
            let [left_kind, right_kind] = binding.operand_kinds.as_slice() else {
                return Err("invalid ST binary operand kinds".into());
            };
            if binding.status != "bound"
                || binding.arity != 2
                || !node.value.eq_ignore_ascii_case(&binding.operator)
                || binding.position <= 0
                || writer.is_some_and(|p| p != binding.position)
                || !matches!(source_kind, "temporary" | "assignment_target" | "condition")
                || binding.result != source_kind
                || !binding.operand_types.last().is_some_and(|actual| actual == code
                    || source_kind == "temporary" && matches!((actual.as_str(), code), ("A16s" | "A16u", "A16") | ("A32s" | "A32u", "A32")))
            {
                return Err(format!(
                    "invalid ST operator binding at {}..{}",
                    node.start, node.end
                ));
            }
            let op = BinaryOp::bound(binding)?;
            let mut input = |side: usize, child: &StNode, ty: &str, kind: &str| {
                let child = strip_parens(child)?;
                if bindings.get(&(child.start, child.end)).is_some_and(|b| {
                    b.position > binding.position
                        || (b.position == binding.position
                            && !(source_kind == "condition" && kind == "condition")
                            // Terms joined by one operator are saved in another grouping than the source
                            // has; all of its operators are done at the last saved one.
                            && !(b.operation == binding.operation
                                && matches!(b.operation.as_str(), "BitAndOp" | "BitOrOp" | "BitXorOp")))
                }) {
                    return Err("ST operator input written after its consumer".into());
                }
                if let Some(call) = calls.get(&(child.start, child.end)) {
                    if !matches!(call.result_uses.as_slice(), [(position, op, _, _)]
                        if *position == binding.position && op == &binding.operation)
                    {
                        return Err("ST call result use differs from its consumer".into());
                    }
                }
                let value = Self::compile(child, ty, kind, None, bindings, calls, scope)?;
                match binding.read_positions.get(side) {
                    Some(&read) if read > 0 && scope.ordering() => scope.in_order(child, (read, read), ty, value),
                    _ => Ok(value),
                }
            };
            return Ok(Self::Binary(
                op,
                Box::new(input(0, left, &binding.operand_types[0], left_kind)?),
                Box::new(input(1, right, &binding.operand_types[1], right_kind)?),
            ));
        }
        if node.kind == "call" {
            return Self::call(node, code, source_kind, writer, bindings, calls, scope);
        }
        if (!matches!(node.kind.as_str(), "index" | "member" | "device_type")
            && !node.children.is_empty())
            || writer.is_some_and(|p| p != 0)
        {
            return Err(format!(
                "unsupported ST expression at {}..{}",
                node.start, node.end
            ));
        }
        match (node.kind.as_str(), code, source_kind) {
            ("hex_word", "A16" | "A16u", "constant") => {
                let value = u16::from_str_radix(&node.value, 16)
                    .map_err(|_| "invalid ST hexadecimal word")?;
                Ok(Self::Literal(Scalar::Int(i64::from(value))))
            }
            ("string", "Ass", "constant") => {
                Ok(Self::StringLiteral(strings::literal(&node.value)?))
            }
            ("bool", "Abl", "bool_device" | "constant") => {
                let value = match node.value.to_ascii_uppercase().as_str() {
                    "TRUE" => true,
                    "FALSE" => false,
                    _ => return Err("invalid ST BOOL literal".into()),
                };
                Ok(Self::Literal(Scalar::Bool(value)))
            }
            ("number", "Abl", "bool_device") if matches!(node.value.as_str(), "0" | "1") => {
                Ok(Self::Literal(Scalar::Bool(node.value == "1")))
            }
            ("number" | "melsec_constant", "A16" | "A16s" | "A16u" | "A32s" | "A32u", "constant") => {
                let raw = if node.kind == "melsec_constant" {
                    node.value
                        .strip_prefix(['K', 'k'])
                        .ok_or("unsupported ST INT literal")?
                } else {
                    node.value.as_str()
                };
                let value = raw
                    .replace('_', "")
                    .parse::<i64>()
                    .map_err(|_| format!("invalid ST INT literal {}", node.value))?;
                let limits = match code {
                    "A16" => -32768..=65535,
                    "A16s" => -32768..=32767,
                    "A16u" => 0..=65535,
                    "A32u" => 0..=i64::from(u32::MAX),
                    _ => i64::from(i32::MIN)..=i64::from(i32::MAX),
                };
                if !limits.contains(&value) {
                    return Err(format!("literal_out_of_range: {raw} as {code}"));
                }
                Ok(Self::Literal(
                    Code::parse(code)?.normalize(Scalar::Int(value))?,
                ))
            }
            ("number" | "melsec_constant", "A32", "constant") => {
                let raw = if node.kind == "melsec_constant" {
                    node.value
                        .strip_prefix(['K', 'k'])
                        .ok_or("unsupported ST integer literal")?
                } else {
                    node.value.as_str()
                };
                let value = raw.replace('_', "").parse::<i64>()
                    .ok().filter(|v| (i64::from(i32::MIN)..=i64::from(u32::MAX)).contains(v))
                    .ok_or_else(|| format!("literal_out_of_range: {raw} as A32"))?;
                Ok(Self::Literal(Code::Double.normalize(Scalar::Int(value))?))
            }
            ("number" | "melsec_constant", "Ar32" | "Ar64", "constant") => {
                let raw = if node.kind == "melsec_constant" {
                    node.value
                        .strip_prefix(['E', 'e'])
                        .ok_or("unsupported ST REAL literal")?
                } else {
                    node.value.as_str()
                };
                let raw = raw.replace('_', "");
                let value = raw.parse().map_err(|_| format!("invalid ST real literal {}", node.value))?;
                Ok(Self::Literal(if code == "Ar32" {
                    Real32::new(value)?;
                    let value = gx3sim_ir::real_constant(&raw)
                        .ok_or_else(|| format!("ST real literal {} is out of range", node.value))?;
                    Scalar::Float(Real32::new(f64::from(value))?)
                } else {
                    finite(value)?;
                    let value = gx3sim_ir::long_real_constant(&raw)
                        .ok_or_else(|| format!("ST long real literal {} is out of range", node.value))?;
                    finite(value)?
                }))
            }
            ("name", _, "label" | "device")
            | ("device_type", _, "device")
            | ("member", _, "label")
            | ("index", "Abl" | "Ar32" | "Ar64" | "A32" | "A32s" | "A32u" | "A16" | "A16s" | "A16u" | "Ass", "label") => {
                let (arg, kind) = scope.address(node, code, false, None)?;
                if kind != source_kind {
                    return Err(format!(
                        "ST source kind {source_kind} differs from {kind} at {}..{}",
                        node.start, node.end
                    ));
                }
                Ok(Self::Address(arg))
            }
            _ => Err(format!(
                "unsupported ST expression {} as {code} ({source_kind})",
                node.kind
            )),
        }
    }

    fn call(
        node: &StNode,
        code: &str,
        source_kind: &str,
        writer: Option<i64>,
        bindings: &mut Bindings<'_>,
        calls: &mut Calls<'_>,
        scope: &Compiler<'_>,
    ) -> Result<Self> {
        if code == "A32u" {
            let value = Self::call(node, "A32", source_kind, writer, bindings, calls, scope)?;
            return Ok(Self::Unary(UnaryCall::AsDouble(Code::Unsigned32), Box::new(value)));
        }
        let call = calls
            .remove(&(node.start, node.end))
            .ok_or("ST call_unbound")?;
        if !call.eno_reads.is_empty() && call.result_reads.is_empty() {
            return Self::eno_call(
                node,
                (code, source_kind, writer),
                call,
                bindings,
                calls,
                scope,
            )
            .inspect(|_| debug_assert!(crate::support::st_instruction(&call.callee), "{}", call.callee));
        }
        let ([callee, arguments @ ..], [(read, temporary)], [result_types]) = (
            node.children.as_slice(),
            call.result_reads.as_slice(),
            call.result_types.as_slice(),
        ) else {
            return Err("unsupported ST expression call frame".into());
        };
        if call.status != "bound"
            || callee.kind != "name"
            || !callee.children.is_empty()
            || !callee.value.eq_ignore_ascii_case(&call.callee)
            || !matches!(source_kind, "temporary" | "call_result")
            || writer.is_some_and(|position| position != *read)
            || (source_kind == "temporary") != temporary.starts_with("tl{")
            || !call.eno_reads.is_empty()
            || !call.eno_types.is_empty()
            || call.arguments.len() != arguments.len()
            || call.formal_rows.len() != arguments.len()
            || !(0 < call.frame_start
                && call.frame_start < call.funcall_position
                && call.funcall_position < *read
                && *read < call.frame_end)
            || !(if source_kind == "call_result" {
                call.result_uses.is_empty()
            } else {
                matches!(call.result_uses.as_slice(), [(position, _, _, _)] if *position > call.frame_end)
            })
        {
            return Err("invalid ST expression call binding".into());
        }
        if call.callee_origin == "project" {
            let [result, moved] = result_types.as_slice() else {
                return Err("ST function result_types".into());
            };
            let (saved, consumer) = (Code::parse(result)?, Code::parse(code)?);
            if result != moved || !readable(saved, consumer) || saved == Code::Unsigned16 {
                return Err("ST function result_types".into());
            }
            let mut ordered: Vec<_> = call.arguments.iter().enumerate().collect();
            ordered.sort_unstable_by_key(|(_, arg)| arg.move_position);
            let mut previous_move = call.frame_start;
            let mut seen = std::collections::HashSet::new();
            let compiled = scope.compiled_function(&call.callee_pou);
            let mut compiled_inputs = Vec::new();
            let mut inputs = Vec::with_capacity(ordered.len());
            let mut wholes = Vec::new();
            let (mut outputs, mut compiled_outputs) = (Vec::new(), Vec::new());
            for (index, arg) in ordered {
                let syntax = &arguments[index];
                let ([input], [src, dest]) =
                    (syntax.children.as_slice(), arg.move_types.as_slice())
                else {
                    return Err("invalid ST project function argument".into());
                };
                let whole = crate::st::whole::is_whole(src);
                let ty = if src == "Asd" || whole { None } else { Some(Code::parse(src)?) };
                let output = arg.direction == "output";
                if arg.index != index as i64
                    || call.formal_rows[index] != arg.formal_row
                    || arg.formal_row <= 0
                    || !seen.insert(arg.formal_row)
                    || arg.formal_class != if output { "VAR_OUTPUT" } else { "VAR_INPUT" }
                    || !matches!(arg.direction.as_str(), "input" | "output")
                    || arg.kind != syntax.kind
                    || (arg.start, arg.end) != (syntax.start, syntax.end)
                    || previous_move >= arg.move_position
                    || !(if output {
                        call.funcall_position < arg.move_position
                            && arg.move_position < *read
                            && matches!(arg.actual_source, ActualSource::Empty(_))
                    } else {
                        arg.move_position < call.funcall_position
                    })
                    || ty == Some(Code::Unsigned16)
                    || src != dest
                    || !match arg.kind.as_str() {
                        "argument" => arg.formal_name_written.is_empty(),
                        "input_argument" | "output_argument" => {
                            output == (arg.kind == "output_argument")
                                && syntax.value == arg.formal_name_written
                                && syntax.value.eq_ignore_ascii_case(&arg.formal_name)
                        }
                        _ => false,
                    }
                {
                    return Err("invalid ST project function argument binding".into());
                }
                previous_move = arg.move_position;
                if output {
                    let input = strip_parens(input)?;
                    let code = ty.ok_or("unsupported ST project function output")?;
                    let target = match Self::indexed(input, src, bindings, calls, scope)? {
                        Some(address) => address,
                        None => scope.address(input, src, true, Some(&arg.actual_operand))?.0,
                    };
                    if compiled.is_some() {
                        if code == Code::Text {
                            return Err("unsupported ST STRING output of a function also called from FBD/LD".into());
                        }
                        let from = format!("_lid/{}/{}", call.callee_table, arg.formal_row);
                        compiled_outputs.push((Arg::parse(&from, src, false)?, target));
                    } else {
                        let capacity = if code == Code::Text {
                            let label = if input.kind == "index" { &input.children[0] } else { input };
                            scope.string_capacity(scope.name_binding(label)?.0).ok_or("unknown STRING capacity")?
                        } else {
                            0
                        };
                        outputs.push(Output { row: arg.formal_row, code, target, capacity });
                    }
                    continue;
                }
                if whole {
                    if compiled.is_some() {
                        return Err("unsupported ST array argument of a function also called from FBD/LD".into());
                    }
                    let input = strip_parens(input)?;
                    let written = crate::st::chained::all_index_nodes(input).ok_or("unsupported ST array argument")?;
                    let address = if written.is_empty() {
                        None
                    } else {
                        let indexes = Self::indexes(written, bindings, calls, scope)?;
                        Some(scope.chained_address(input, "A16", indexes)?)
                    };
                    let formal = format!("_lid/{}/{}", call.callee_table, arg.formal_row);
                    wholes.push((arg.formal_row, scope.whole_argument(input, &arg.actual_operand, &formal, src, address)?));
                    continue;
                }
                let source = Self::call_input(input, src, arg, bindings, calls, scope)?;
                if compiled.is_some() {
                    let target = format!("_lid/{}/{}", call.callee_table, arg.formal_row);
                    compiled_inputs.push((Arg::parse(&target, dest, true)?, source));
                } else {
                    let target = ty.map_or(Address::WideRow(arg.formal_row), |code| Address::Row(arg.formal_row, code));
                    inputs.push((target, source));
                }
            }
            if let Some((table, body)) = compiled {
                if table != &call.callee_table {
                    return Err("project function table differs".into());
                }
                return Ok(Self::CompiledProject {
                    inputs: compiled_inputs,
                    body: body.clone(),
                    result: Arg::parse(&format!("_lid/{table}/-1"), result, false)?,
                    outputs: compiled_outputs,
                    consumer,
                });
            }
            return Ok(Self::Project(Box::new(FunctionCall {
                function: scope.project_function(call)?,
                inputs,
                wholes,
                outputs,
                result: saved,
                consumer,
                site: format!("ST · 文字位置 {}", call.start + 1),
            })));
        }
        let name = call.callee.to_ascii_uppercase();
        let base = name.strip_suffix("_E").unwrap_or(&name);
        let (enable, offset) = if name != base {
            if arguments.len() < 2 || call.formal_rows[..2] != [-2, -3] {
                return Err("invalid ST EN/ENO signature".into());
            }
            let (en, eno) = (&call.arguments[0], &call.arguments[1]);
            for (index, arg, row, formal, direction) in
                [(0, en, -2, "EN", "input"), (1, eno, -3, "ENO", "output")]
            {
                let syntax = &arguments[index];
                if arg.index != index as i64
                    || arg.formal_row != row
                    || arg.formal_name != formal
                    || arg.direction != direction
                    || !arg.formal_class.is_empty()
                    || arg.kind != "argument"
                    || syntax.kind != arg.kind
                    || !arg.formal_name_written.is_empty()
                    || (syntax.start, syntax.end) != (arg.start, arg.end)
                    || syntax.children.len() != 1
                    || arg.move_types.as_slice() != ["Abl", "Abl"]
                {
                    return Err("invalid ST EN/ENO argument binding".into());
                }
            }
            if !(call.frame_start < en.move_position
                && en.move_position < call.funcall_position
                && call.funcall_position < eno.move_position
                && eno.move_position < *read)
                || !matches!(&eno.actual_source, ActualSource::Empty(_))
            {
                return Err("invalid ST EN/ENO move order".into());
            }
            let enable =
                Self::call_input(&arguments[0].children[0], "Abl", en, bindings, calls, scope)?;
            let (target, _) = scope.address(
                &arguments[1].children[0],
                "Abl",
                true,
                Some(&eno.actual_operand),
            )?;
            (Some((enable, target)), 2)
        } else {
            (None, 0)
        };
        let gated = enable.is_some() && call.arguments[0].gates_result;
        if let Some(op) = strings::Op::named(base, code, &call.arguments[offset..]) {
            let expression =
                op.compile(code, call, &arguments[offset..], bindings, calls, scope)?;
            return Ok(Self::with_enable(expression, name, enable, gated));
        }
        let wide = |types: &[String]| types.first().is_some_and(|code| code == "A32");
        let Signature { binary, conversion, src, dest, formals } = signature(
            base,
            code,
            enable.is_some(),
            source_kind,
            wide(result_types),
            call.arguments[offset..].first().is_some_and(|arg| wide(&arg.move_types)),
        )?
        .ok_or_else(|| format!("unsupported ST expression call {}", call.callee))?;
        let count = arguments.len() - offset;
        if call.callee_origin != "external"
            || !accepts(&call.callee, code, dest)
            || result_types.as_slice() != [dest, dest]
            || count != formals.len() && !(count > formals.len() && takes_more(base, dest))
        {
            return Err(format!("invalid ST expression call signature: {} ({code}, result {result_types:?}, {} arguments)", call.callee, arguments.len()));
        }
        let mut previous_move = if offset == 0 {
            call.frame_start
        } else {
            call.arguments[0].move_position
        };
        let mut inputs = Vec::with_capacity(count);
        for (index, (syntax, arg)) in arguments[offset..]
            .iter()
            .zip(&call.arguments[offset..])
            .enumerate()
        {
            let [input] = syntax.children.as_slice() else {
                return Err("invalid ST call argument".into());
            };
            let src = input_type(base, src, index);
            if enable.is_some()
                && matches!(
                    base,
                    "MAX" | "MIN" | "LIMIT" | "MOD" | "GT" | "GE" | "LE" | "LT"
                )
                // The saved call does not say INT or WORD. The declaration of a label does.
                && !arg.signed
                && !(arg.actual_operand.starts_with("c{s=K_") && call.arguments[offset..].iter().any(|other| other.signed))
                && !arg
                    .actual_operand
                    .strip_prefix('D')
                    .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            {
                return Err("ST signed device FUN requires INT labels or bare D inputs".into());
            }
            let row = index as i64 + 1;
            if arg.index != (offset + index) as i64
                || arg.formal_row != row
                || call.formal_rows[offset + index] != row
                || !formals.get(index).map_or_else(|| arg.formal_name == format!("IN{row}"), |formal| arg.formal_name == *formal)
                || arg.formal_class != "VAR_INPUT"
                || arg.direction != "input"
                || arg.kind != "argument"
                || !arg.formal_name_written.is_empty()
                || syntax.kind != arg.kind
                || (arg.start, arg.end) != (syntax.start, syntax.end)
                || arg.move_types.as_slice() != [src, src]
                || !(previous_move < arg.move_position && arg.move_position < call.funcall_position)
            {
                return Err("invalid ST expression argument binding".into());
            }
            previous_move = arg.move_position;
            inputs.push(Self::call_input(input, src, arg, bindings, calls, scope)?);
        }
        let signed = src == "A16" && call.arguments[offset..].iter().any(|arg| arg.signed);
        let expression = if let Some(op) = binary {
            let op = match op {
                BinaryOp::AmbiguousExtreme { max } if signed => BinaryOp::WordFun(if max { WordFun::Max } else { WordFun::Min }),
                op => op,
            };
            let mut inputs = inputs.into_iter();
            let (Some(left), Some(right)) = (inputs.next(), inputs.next()) else {
                return Err("invalid ST binary call arity".into());
            };
            let mut value = Self::Binary(op, Box::new(left), Box::new(right));
            for next in inputs {
                // Two operations of one signature are the same.
                let op = signature(base, code, false, source_kind, false, false)?.and_then(|found| found.binary);
                value = Self::Binary(op.ok_or("invalid ST binary call arity")?, Box::new(value), Box::new(next));
            }
            value
        } else if let Some(op) = conversion {
            let [input] = <[_; 1]>::try_from(inputs).map_err(|_| "invalid ST conversion arity")?;
            if base == "MOVE" {
                Self::MoveValue(Box::new(input))
            } else {
                Self::Unary(op, Box::new(input))
            }
        } else if base == "SET_BIT_OF_INT" {
            Self::SetBit(Box::new(
                inputs.try_into().map_err(|_| "invalid SET_BIT arity")?,
            ))
        } else if base == "CPY_BIT_OF_INT" {
            Self::CopyBit(Box::new(
                inputs.try_into().map_err(|_| "invalid CPY_BIT arity")?,
            ))
        } else if base == "SEL" {
            Self::Select(Box::new(
                inputs.try_into().map_err(|_| "invalid SEL arity")?,
            ))
        } else if base == "MUX" {
            Self::Mux(Box::new(
                inputs.try_into().map_err(|_| "invalid ST MUX arity")?,
            ))
        } else {
            let inputs = Box::new(inputs.try_into().map_err(|_| "invalid ST LIMIT arity")?);
            if signed || src == "A16" && enable.is_some() {
                Self::SignedLimit(inputs)
            } else if src == "A16" {
                Self::WordLimit(inputs)
            } else {
                Self::Limit(inputs)
            }
        };
        Ok(Self::with_enable(expression.with_sign(code), name, enable, gated))
    }

    /// An operation of INT or DINT reads the result of a function with its sign.
    fn with_sign(self, code: &str) -> Self {
        let sign = match code {
            "A16s" => UnaryCall::SignedLowWord,
            "A32s" => UnaryCall::AsDouble(Code::Signed32),
            _ => return self,
        };
        Self::Unary(sign, Box::new(self))
    }

    fn eno_call(
        node: &StNode,
        (code, source_kind, writer): (&str, &str, Option<i64>),
        call: &StCallBinding,
        bindings: &mut Bindings<'_>,
        calls: &mut Calls<'_>,
        scope: &Compiler<'_>,
    ) -> Result<Self> {
        let ([callee, syntax @ ..], [(read, temp)], [types]) = (
            node.children.as_slice(),
            call.eno_reads.as_slice(),
            call.eno_types.as_slice(),
        ) else {
            return Err("invalid ST ENO frame".into());
        };
        if code != "Abl"
            || source_kind != "temporary"
            || writer.is_some_and(|w| w != *read)
            || types.as_slice() != ["Abl", "Abl"]
            || !temp.starts_with("tl{")
            || call.status != "bound"
            || call.callee_origin != "external"
            || !call.result_types.is_empty()
            || callee.kind != "name"
            || !callee.children.is_empty()
            || !callee.value.eq_ignore_ascii_case(&call.callee)
            || !(0 < call.frame_start
                && call.frame_start < call.funcall_position
                && call.funcall_position < *read
                && *read < call.frame_end)
            || !matches!(call.result_uses.as_slice(), [(pos, _, _, _)] if *pos > call.frame_end)
        {
            return Err("invalid ST ENO result binding".into());
        }
        let name = call.callee.to_ascii_uppercase();
        if name == "BMOV" {
            let ([enable, source, length, target], [en, src, len, dest]) = (syntax, call.arguments.as_slice())
            else { return Err("invalid ST WSTRING BMOV arguments".into()); };
            if call.formal_rows.as_slice() != [-2, 1, 2, 3]
                || ![
                    (enable, en, -2, "EN", "Abl", "input"),
                    (source, src, 1, "s", "Asd", "input"),
                    (length, len, 2, "n", "A16", "input"),
                    (target, dest, 3, "d", "A16", "output"),
                ].into_iter().enumerate().all(|(index, (node, arg, row, name, ty, direction))|
                    node.kind == "argument" && node.children.len() == 1 && arg.index == index as i64
                    && arg.formal_row == row && arg.formal_name == name && arg.direction == direction
                    && arg.move_types.as_slice() == [ty, ty] && (arg.start, arg.end) == (node.start, node.end))
                || !(call.frame_start < en.move_position && en.move_position < src.move_position
                    && src.move_position < len.move_position && len.move_position < call.funcall_position
                    && call.funcall_position < dest.move_position && dest.move_position < *read)
            {
                return Err("unsupported ST WSTRING BMOV binding".into());
            }
            let enable = Self::call_input(&enable.children[0], "Abl", en, bindings, calls, scope)?;
            let source = Self::call_input(&source.children[0], "Asd", src, bindings, calls, scope)?;
            let length = Self::call_input(&length.children[0], "A16", len, bindings, calls, scope)?;
            let (target, _) = scope.address(&target.children[0], "A16", true, Some(&dest.actual_operand))?;
            if !(scope.in_function() && matches!(target, Address::Indexed { code: "A16", .. })) {
                return Err("ST WSTRING BMOV requires a private WORD array".into());
            }
            return Ok(Self::EnoCall(Box::new(enable), Box::new(EnoAction::WideWords { source, length, target })));
        }
        if name == "ADRSET" {
            let ([enable, device, destination], [a, b, c]) = (syntax, call.arguments.as_slice())
            else {
                return Err("invalid ADRSET arguments".into());
            };
            if call.formal_rows.as_slice() != [-2, 1, 2]
                || ![
                    (enable, a, -2, "EN", "Abl", "input"),
                    (device, b, 1, "s", "A16", "input"),
                    (destination, c, 2, "d", "A32", "output"),
                ]
                .into_iter()
                .enumerate()
                .all(|(i, (syntax, arg, row, name, code, direction))| {
                    syntax.kind == "argument"
                        && syntax.children.len() == 1
                        && arg.index == i as i64
                        && arg.formal_row == row
                        && arg.formal_name == name
                        && arg.direction == direction
                        && arg.move_types.as_slice() == [code, code]
                        && (arg.start, arg.end) == (syntax.start, syntax.end)
                })
            {
                return Err("invalid ADRSET binding".into());
            }
            let enabled = Self::call_input(&enable.children[0], "Abl", a, bindings, calls, scope)?;
            let (Address::Shared(source), _) =
                scope.address(&device.children[0], "A16", false, Some(&b.actual_operand))?
            else {
                return Err("ADRSET source must be a shared device or alias".into());
            };
            let (target, _) = scope.address(
                &destination.children[0],
                "A32",
                true,
                Some(&c.actual_operand),
            )?;
            return Ok(Self::EnoCall(
                Box::new(enabled),
                Box::new(EnoAction::AddressR08en(source, target)),
            ));
        }
        let socket = match name.as_str() {
            "GP_CONOPEN" => Some(SocketInstruction::Open),
            "GP_CONCLOSE" => Some(SocketInstruction::Close),
            "GP_SOCSND" => Some(SocketInstruction::Send),
            "GP_SOCRCV" => Some(SocketInstruction::Receive),
            _ => None,
        };
        if let Some(instruction) = socket {
            let has_data = matches!(
                instruction,
                SocketInstruction::Send | SocketInstruction::Receive
            );
            let arity = if has_data { 6 } else { 5 };
            if [syntax.len(), call.arguments.len(), call.formal_rows.len()] != [arity; 3] {
                return Err(format!("invalid ST Ethernet call arity: {name}"));
            }
            for (index, (syntax, arg)) in syntax.iter().zip(&call.arguments).enumerate() {
                let row = if index == 0 { -2 } else { index as i64 };
                let (formal, code, output) = match index {
                    0 => ("EN", "Abl", false),
                    1 => ("Un", "A16", false),
                    2 => ("s1", "A16", false),
                    3 => ("s2", "A16", false),
                    4 if matches!(instruction, SocketInstruction::Send) => ("s3", "A16", false),
                    4 if matches!(instruction, SocketInstruction::Receive) => ("d1", "A16", true),
                    _ if matches!(instruction, SocketInstruction::Receive) => ("d2", "Aba", true),
                    _ => ("d", "Aba", true),
                };
                if syntax.kind != "argument"
                    || syntax.children.len() != 1
                    || arg.index != index as i64
                    || arg.formal_row != row
                    || call.formal_rows[index] != row
                    || arg.formal_name != formal
                    || arg.move_types.as_slice() != [code, code]
                    || arg.direction != if output { "output" } else { "input" }
                    || (arg.start, arg.end) != (syntax.start, syntax.end)
                {
                    return Err(format!("invalid ST Ethernet argument binding: {name}"));
                }
            }
            let device = |index: usize, prefix: char, bound: u32| -> Result<u32> {
                let arg = &call.arguments[index];
                let value = &syntax[index].children[0];
                let number = value
                    .value
                    .to_ascii_uppercase()
                    .strip_prefix(prefix)
                    .and_then(|number| number.parse::<u32>().ok())
                    .filter(|number| *number <= bound);
                if value.kind != "name" || !value.value.eq_ignore_ascii_case(&arg.actual_operand) {
                    return Err(format!(
                        "invalid Ethernet device binding: {name}, operand {index}"
                    ));
                }
                number.ok_or_else(|| {
                    format!("unsupported Ethernet device range: {name}, operand {index}")
                })
            };
            let mut input = |index: usize, code: &str| {
                Self::call_input(
                    &syntax[index].children[0],
                    code,
                    &call.arguments[index],
                    bindings,
                    calls,
                    scope,
                )
            };
            let enable = input(0, "Abl")?;
            let unit = input(1, "A16")?;
            let connection = input(2, "A16")?;
            return Ok(Self::EnoCall(
                Box::new(enable),
                Box::new(EnoAction::Socket {
                    instruction,
                    unit,
                    connection,
                    control: device(3, 'D', 64_998)?,
                    data: has_data.then(|| device(4, 'D', 63_975)).transpose()?,
                    done: device(arity - 1, 'M', 32_766)?,
                }),
            ));
        }
        let formals: &[(&str, bool)] = match name.as_str() {
            "BIN" => &[("EN", false), ("s", false), ("d", true)],
            "XCH" => &[("EN", false), ("d1", true), ("d2", true)],
            "SWAP" => &[("EN", false), ("d", true)],
            _ => return Err(format!("unsupported ST ENO call {name}")),
        };
        if [syntax.len(), call.arguments.len(), call.formal_rows.len()] != [formals.len(); 3] {
            return Err("invalid ST ENO call arity".into());
        }
        let mut previous = call.frame_start;
        for (i, &(formal, output)) in formals.iter().enumerate() {
            let arg = &call.arguments[i];
            let row = if i == 0 { -2 } else { i as i64 };
            let ty = if i == 0 { "Abl" } else { "A16" };
            if arg.index != i as i64
                || arg.formal_row != row
                || call.formal_rows[i] != row
                || arg.formal_name != formal
                || arg.formal_class
                    != (if i == 0 {
                        ""
                    } else if output {
                        "VAR_OUTPUT"
                    } else {
                        "VAR_INPUT"
                    })
                || arg.direction != (if output { "output" } else { "input" })
                || arg.kind != "argument"
                || syntax[i].kind != arg.kind
                || !arg.formal_name_written.is_empty()
                || syntax[i].children.len() != 1
                || (arg.start, arg.end) != (syntax[i].start, syntax[i].end)
                || arg.move_types.as_slice() != [ty, ty]
                || arg.move_position <= previous
                || !(if output {
                    matches!(arg.actual_source, ActualSource::Empty(_))
                        && call.funcall_position < arg.move_position
                        && arg.move_position < *read
                } else {
                    arg.move_position < call.funcall_position
                })
            {
                return Err("invalid ST ENO argument binding".into());
            }
            previous = arg.move_position;
        }
        let enable = Self::call_input(
            &syntax[0].children[0],
            "Abl",
            &call.arguments[0],
            bindings,
            calls,
            scope,
        )?;
        let output = |i: usize| {
            scope
                .address(
                    &syntax[i].children[0],
                    "A16",
                    true,
                    Some(&call.arguments[i].actual_operand),
                )
                .map(|v| v.0)
        };
        let action = match name.as_str() {
            "BIN" => EnoAction::Bin(
                Self::call_input(
                    &syntax[1].children[0],
                    "A16",
                    &call.arguments[1],
                    bindings,
                    calls,
                    scope,
                )?,
                output(2)?,
            ),
            "XCH" => EnoAction::Exchange(output(1)?, output(2)?),
            "SWAP" => EnoAction::Swap(output(1)?),
            _ => unreachable!(),
        };
        Ok(Self::EnoCall(Box::new(enable), Box::new(action)))
    }

    fn with_enable(expression: Self, name: String, enable: Option<(Self, Address)>, gated: bool) -> Self {
        if let Some((enable, eno)) = enable {
            Self::Enabled {
                name,
                enable: Box::new(enable),
                eno,
                call: Box::new(expression),
                gated,
            }
        } else {
            expression
        }
    }

    pub(crate) fn call_input(
        input: &StNode,
        src: &str,
        arg: &StArgumentBinding,
        bindings: &mut Bindings<'_>,
        calls: &mut Calls<'_>,
        scope: &Compiler<'_>,
    ) -> Result<Self> {
        let input = strip_parens(input)?;
        match &arg.actual_source {
            ActualSource::Empty(_) if src == "Abl" && input.kind == "bool" => {
                let expected = match input.value.to_ascii_uppercase().as_str() {
                    "TRUE" => "SM400",
                    "FALSE" => "SM401",
                    _ => return Err("invalid ST BOOL call literal".into()),
                };
                if arg.actual_operand != expected {
                    return Err("ST BOOL call literal differs from MIL".into());
                }
                Self::compile(input, src, "constant", None, bindings, calls, scope)
            }
            ActualSource::Empty(_) if src == "A16" && input.kind == "hex_word" => {
                let literal = Self::compile(input, src, "constant", None, bindings, calls, scope)?;
                let saved = Arg::parse(&arg.actual_operand, src, false)?;
                let mut memory = Memory::default();
                if memory.read(&saved)? != literal.read(&mut memory)? {
                    return Err("ST hexadecimal call literal differs from MIL".into());
                }
                Ok(literal)
            }
            ActualSource::Empty(_) if src == "Ass" && input.kind == "string" => {
                let digits = input
                    .value
                    .strip_prefix("'")
                    .and_then(|s| s.strip_suffix("'"))
                    .ok_or("invalid ST STRING literal")?;
                if arg.actual_operand != format!("c{{s=String:v={digits}}}") {
                    return Err("ST STRING literal differs from MIL".into());
                }
                Ok(Self::StringLiteral(strings::literal(&input.value)?))
            }
            ActualSource::Empty(_) if src == "Asd" && input.kind == "wide_string" => {
                if input.value.contains('\0') || arg.actual_operand != format!("c{{s=String:v={}}}", input.value) {
                    return Err("ST WSTRING literal differs from MIL".into());
                }
                Ok(Self::WideLiteral(input.value.encode_utf16().collect()))
            }
            ActualSource::Empty(_) if src == "Awa" && input.kind == "name" => {
                let (Address::Shared(base), "device") =
                    scope.address(input, "A16", false, Some(&arg.actual_operand))?
                else {
                    return Err("invalid ST word string device".into());
                };
                base.word_at(0)?;
                Ok(Self::WordString(base))
            }
            ActualSource::Empty(_) if src == "Ar32" && arg.actual_operand.starts_with("c{") => {
                let literal = Self::compile(input, src, "constant", None, bindings, calls, scope)?;
                let Self::Literal(Scalar::Float(expected)) = literal else {
                    return Err("invalid ST REAL call literal".into());
                };
                let saved = Arg::parse(&arg.actual_operand, src, false)?;
                if Memory::default().read(&saved)?.real()?.bits() != expected.bits() {
                    return Err("ST REAL call literal differs from MIL".into());
                }
                Ok(literal)
            }
            ActualSource::Empty(_) if src == "Ar64" && arg.actual_operand.starts_with("c{") => {
                let literal = Self::compile(input, src, "constant", None, bindings, calls, scope)?;
                let expected = literal.read(&mut Memory::default())?.long_real()?.to_bits();
                let saved = arg.actual_operand.strip_prefix("c{s=E_4n:v=")
                    .or_else(|| arg.actual_operand.strip_prefix("c{s=E_4e:v="))
                    .and_then(|raw| raw.strip_suffix('}'))
                    .and_then(|hex| u64::from_str_radix(hex, 16).ok());
                if saved != Some(expected) {
                    return Err("ST LREAL call literal differs from MIL".into());
                }
                Ok(literal)
            }
            ActualSource::Empty(_) if matches!(src, "A16" | "A32") && arg.actual_operand.starts_with("c{") => {
                let literal = Self::compile(input, src, "constant", None, bindings, calls, scope)?;
                let saved = Arg::parse(&arg.actual_operand, src, false)?;
                let mut memory = Memory::default();
                if memory.read(&saved)? != literal.read(&mut memory)? {
                    return Err("ST numeric call literal differs from MIL".into());
                }
                Ok(literal)
            }
            ActualSource::Empty(_)
                if matches!(
                    input.kind.as_str(),
                    "name" | "index" | "device_type" | "member"
                ) =>
            {
                if let Some(address) = Self::indexed(input, src, bindings, calls, scope)? {
                    return Ok(Self::Address(address));
                }
                let (arg, kind) = scope.address(input, src, false, Some(&arg.actual_operand))?;
                if !matches!(kind, "label" | "device" | "member") {
                    return Err(format!("unsupported ST call input source: {} ({kind}, {src})", input.value));
                }
                Ok(Self::Address(arg))
            }
            ActualSource::Writer((position, op, start, end))
                if *position < arg.move_position && arg.actual_operand.starts_with("tl{") =>
            {
                let span = (input.start, input.end);
                let bound = if let Some(nested) = calls.get(&span) {
                    input
                        .children
                        .first()
                        .is_some_and(|callee| (callee.start, callee.end) == (*start, *end))
                        && op == "MOV"
                        && matches!(nested.result_reads.as_slice(), [(read, temp)] if read == position && temp == &arg.actual_operand)
                        && matches!(nested.result_uses.as_slice(), [(used, operation, a, b)] if *used == arg.move_position && operation == "MOV" && (*a,*b) == (arg.start,arg.end))
                } else {
                    (*start, *end) == span
                        && bindings.get(&span).is_some_and(|b| &b.operation == op)
                };
                if !bound {
                    return Err("ST call input differs from its writer".into());
                }
                let expression_type = if src == "A16"
                    && bindings.get(&span).is_some_and(|binding| {
                        binding.operand_types.last().is_some_and(|ty| ty == "A16s")
                    }) {
                    "A16s"
                } else if src == "A16"
                    && bindings.get(&span).is_some_and(|binding| {
                        binding.operand_types.last().is_some_and(|ty| ty == "A16u")
                    }) {
                    "A16u"
                } else if src == "A32"
                    && bindings.get(&span).is_some_and(|binding| {
                        binding.operand_types.last().is_some_and(|ty| ty == "A32u")
                    }) {
                    "A32u"
                } else {
                    src
                };
                Self::compile(
                    input,
                    expression_type,
                    "temporary",
                    Some(*position),
                    bindings,
                    calls,
                    scope,
                )
            }
            _ => Err(format!("unsupported ST call input source: {} {} as {src}", input.kind, arg.actual_operand)),
        }
    }

    pub fn read_transfer(&self, mem: &mut impl StMemory) -> Result<TransferValue> {
        self.assignment_value(mem, None)
    }

    pub fn assign(&self, mem: &mut impl StMemory, destination: &Address) -> Result<()> {
        if let Self::Ordered(steps, value) = self {
            order::run(steps, mem)?;
            return value.assign(mem, destination);
        }
        if let Self::Enabled {
            enable, eno, call, gated, ..
        } = self
        {
            if *gated || matches!(call.as_ref(), Self::SetBit(_) | Self::CopyBit(_)) {
                // EN gates the MOV of the result in these frames.
                if !enable.read(mem)?.bit()? {
                    return mem.store(eno, Scalar::Bool(false));
                }
                let (value, normal) = call.call_result(mem, Some(destination))?;
                mem.store(eno, Scalar::Bool(normal))?;
                return mem.store_transfer(destination, value);
            }
        }
        let value = self.assignment_value(mem, Some(destination))?;
        mem.store_transfer(destination, value)
    }

    pub(crate) fn assignment_value(
        &self,
        mem: &mut impl StMemory,
        destination: Option<&Address>,
    ) -> Result<TransferValue> {
        match self {
            Self::Enabled {
                name,
                enable,
                eno,
                call,
                ..
            } => {
                let (value, normal) = if enable.read(mem)?.bit()? {
                    call.call_result(mem, destination)?
                } else {
                    (
                        TransferValue::Unknown(UnwrittenValue::whole(format!(
                            "{name} EN is FALSE"
                        ))),
                        false,
                    )
                };
                mem.store(eno, Scalar::Bool(normal))?;
                Ok(value)
            }
            Self::Ordered(steps, value) => {
                order::run(steps, mem)?;
                value.assignment_value(mem, destination)
            }
            Self::Slot(slot) => slot.value(),
            Self::Address(addr) => mem.load_transfer(addr),
            Self::MoveValue(input) => input.read_transfer(mem),
            Self::Mux(_) | Self::Select(_) | Self::SetBit(_) | Self::CopyBit(_) => {
                Ok(self.call_result(mem, destination)?.0)
            }
            _ => Ok(TransferValue::Scalar(self.read(mem)?)),
        }
    }

    fn call_result(
        &self,
        mem: &mut impl StMemory,
        destination: Option<&Address>,
    ) -> Result<(TransferValue, bool)> {
        match self {
            Self::SetBit(_) | Self::CopyBit(_) => {
                let mask = |position: i64| {
                    if (0..16).contains(&position) {
                        Ok(1u16 << position)
                    } else {
                        Err(format!("bit_index_range: {position}"))
                    }
                };
                let (bit, position) = match self {
                    Self::SetBit(args) => {
                        let [source, pos] = args.as_ref();
                        (source.read(mem)?.bit()?, mask(pos.read(mem)?.integer()?)?)
                    }
                    Self::CopyBit(args) => {
                        let [source, from, to] = args.as_ref();
                        let value = source.read(mem)?.integer()? as u16;
                        let source_mask = mask(from.read(mem)?.integer()?)?;
                        (value & source_mask != 0, mask(to.read(mem)?.integer()?)?)
                    }
                    _ => unreachable!(),
                };
                let previous = mem
                    .load(destination.ok_or("call_destination_missing")?)?
                    .integer()? as u16;
                Ok((
                    TransferValue::Scalar(Scalar::Int(i64::from(
                        (previous & !position) | if bit { position } else { 0 },
                    ))),
                    true,
                ))
            }
            Self::Mux(inputs) => {
                let [selector, a, b, c] = inputs.as_ref();
                let select = selector.read(mem)?.integer()?;
                let values = [
                    a.read_transfer(mem)?,
                    b.read_transfer(mem)?,
                    c.read_transfer(mem)?,
                ];
                Ok(
                    match usize::try_from(select).ok().and_then(|i| values.get(i)) {
                        Some(value) => (value.clone(), true),
                        None => (
                            TransferValue::Unknown(UnwrittenValue::whole(
                                "MUX selector out of range",
                            )),
                            false,
                        ),
                    },
                )
            }
            Self::Select(inputs) => {
                let [gate, a, b] = inputs.as_ref();
                let select = gate.read(mem)?.bit()?;
                let a = a.read_transfer(mem)?;
                let b = b.read_transfer(mem)?;
                Ok((if select { b } else { a }, true))
            }
            _ => Ok((self.read_transfer(mem)?, true)),
        }
    }

    pub fn read(&self, mem: &mut impl StMemory) -> Result<Scalar> {
        match self {
            Self::StringLiteral(_) | Self::WideLiteral(_) | Self::WordString(_) => {
                Err("type_mismatch: word string as scalar".into())
            }
            Self::StringCall(op, args) => op.number(args, mem),
            Self::Enabled { .. }
            | Self::Ordered(..)
            | Self::Slot(_)
            | Self::Mux(_)
            | Self::Select(_)
            | Self::MoveValue(_)
            | Self::SetBit(_)
            | Self::CopyBit(_) => self.read_transfer(mem)?.scalar(),
            Self::Address(arg) => mem.load(arg),
            Self::EnoCall(enable, action) => {
                let enabled = enable.read(mem)?.bit()?;
                match action.as_ref() {
                    EnoAction::Bin(input, output) => {
                        let value = input.read(mem)?;
                        if enabled {
                            mem.store(output, UnaryCall::FromBcd { digits: 4 }.evaluate(value)?)?;
                        }
                    }
                    EnoAction::Exchange(a, b) => {
                        let (left, right) = (mem.load(a)?, mem.load(b)?);
                        if enabled {
                            mem.store(a, right)?;
                            mem.store(b, left)?;
                        }
                    }
                    EnoAction::Swap(output) => {
                        let value = mem.load(output)?.integer()? as u16;
                        if enabled {
                            mem.store(output, Scalar::Int(i64::from(value.swap_bytes())))?;
                        }
                    }
                    EnoAction::AddressR08en(source, target) if enabled => {
                        let memory = mem.shared_memory()?;
                        let (area, word, _) = memory
                            .referenced_devices(source)
                            .ok_or("ADRSET source has no device address")?;
                        if !memory.r08en_address_layout || area != "D" || word > 200 {
                            return Err(
                                "ST ADRSET address range is unverified for this model".into()
                            );
                        }
                        // Measured on the R08ENCPU: D0=03FF5F80h, D100 and D200 at unit stride.
                        mem.store(target, Scalar::Int(0x03ff_5f80 + i64::from(word)))?;
                    }
                    EnoAction::AddressR08en(..) => {}
                    EnoAction::WideWords { source, length, target } if enabled => {
                        let source = source.wide(mem)?;
                        let length = length.read(mem)?.integer()?;
                        mem.write_word_block(target, &source, length)?;
                    }
                    EnoAction::WideWords { .. } => {}
                    EnoAction::Socket {
                        instruction,
                        unit,
                        connection,
                        control,
                        data,
                        done,
                    } if enabled => {
                        let unit = u32::try_from(unit.read(mem)?.integer()?)
                            .map_err(|_| "invalid Ethernet module number")?;
                        let connection = u16::try_from(connection.read(mem)?.integer()?)
                            .map_err(|_| "invalid Ethernet connection number")?;
                        SocketCall {
                            instruction: *instruction,
                            unit,
                            connection,
                            control: *control,
                            data: *data,
                            done: *done,
                        }
                        .stage(mem.shared_memory()?)?;
                    }
                    EnoAction::Socket { .. } => {}
                }
                Ok(Scalar::Bool(enabled))
            }
            Self::Project(call) => call.read(mem),
            Self::CompiledProject {
                inputs,
                body,
                result,
                outputs,
                consumer,
            } => {
                let memory = mem.shared_memory()?;
                let (result, values) = memory.with_function_scope(|memory| {
                    for (target, source) in inputs {
                        let value = source.read(memory)?;
                        memory.write(target, value)?;
                    }
                    body.run(memory, &mut [])?;
                    let values = outputs.iter().map(|(from, _)| memory.read_transfer(from)).collect::<Result<Vec<_>>>()?;
                    Ok::<_, String>((consumer.normalize(memory.read(result)?)?, values))
                })?;
                for ((_, target), value) in outputs.iter().zip(values) {
                    memory.store_transfer(target, value)?;
                }
                Ok(result)
            }
            Self::Literal(value) => Ok(*value),
            Self::SignedLimit(inputs) => {
                let [lo, value, hi] = inputs.as_ref();
                let lo = lo.read(mem)?.integer()? as i16;
                let value = value.read(mem)?.integer()? as i16;
                let hi = hi.read(mem)?.integer()? as i16;
                if lo > hi {
                    return Err(format!("limit_bounds_inverted: {lo} > {hi}"));
                }
                Ok(Scalar::Int(i64::from(value.clamp(lo, hi) as u16)))
            }
            Self::WordLimit(inputs) => {
                let [low, value, high] = inputs.as_ref();
                word_limit(
                    low.read(mem)?.integer()? as u16,
                    value.read(mem)?.integer()? as u16,
                    high.read(mem)?.integer()? as u16,
                )
            }
            Self::Limit(inputs) => {
                let [low, value, high] = inputs.as_ref();
                let low = low.read(mem)?.real()?;
                let value = value.read(mem)?.real()?;
                let high = high.read(mem)?.real()?;
                if low > high {
                    return Err(format!(
                        "limit_bounds_inverted: {} > {}",
                        low.as_f64(),
                        high.as_f64()
                    ));
                }
                // Ties keep the input's sign of zero, as Python min/max do.
                Ok(Scalar::Float(if value < low {
                    low
                } else if value > high {
                    high
                } else {
                    value
                }))
            }
            Self::Unary(call, input) => call.evaluate(input.read(mem)?),
            Self::Binary(BinaryOp::TextEqual, left, right) => Ok(Scalar::Bool(left.text(mem)? == right.text(mem)?)),
            Self::Binary(BinaryOp::TextLess, left, right) => Ok(Scalar::Bool(left.text(mem)? < right.text(mem)?)),
            Self::Binary(BinaryOp::TextGreater, left, right) => Ok(Scalar::Bool(left.text(mem)? > right.text(mem)?)),
            Self::Binary(op, left, right) => op.evaluate(left.read(mem)?, right.read(mem)?),
        }
    }
}

pub(crate) fn word_limit(low: u16, value: u16, high: u16) -> Result<Scalar> {
    let [signed_low, signed_value, signed_high] = [low, value, high].map(|n| n as i16);
    if low > high || signed_low > signed_high {
        return Err("limit_bounds_inverted: LIMIT".into());
    }
    let unsigned = value.clamp(low, high);
    let signed = signed_value.clamp(signed_low, signed_high) as u16;
    if signed != unsigned {
        return Err("signedness_unresolved: LIMIT".into());
    }
    Ok(Scalar::Int(i64::from(unsigned)))
}

/// Whether a value of `code` can be read from a function that returns `dest`.
fn accepts(name: &str, code: &str, dest: &str) -> bool {
    code == dest
        || dest == "A32" && code == "A32s"
        || matches!(
            (name, code),
            ("DINT_TO_INT" | "WORD_TO_INT" | "BOOL_TO_INT" | "REAL_TO_INT" | "ABS" | "ADD" | "MUL", "A16s") | ("INT_TO_WORD" | "BOOL_TO_WORD", "A16u")
        )
}

/// Whether a function takes more inputs than its formal names say. They are added or multiplied from the left, and the
/// CPU simulator of GX Works3 shows a REAL rounded after each.
fn takes_more(base: &str, dest: &str) -> bool {
    matches!(base, "ADD" | "MUL") && matches!(dest, "A16" | "A32" | "Ar32" | "Ar64")
}

fn input_type(base: &str, src: &'static str, index: usize) -> &'static str {
    match (base, index) {
        ("EXPT" | "MUL_TIME" | "DIV_TIME", 1) => "A16",
        ("SEL" | "SET_BIT_OF_INT", 0) => "Abl",
        _ => src,
    }
}

/// The input types and the result type of each registered form of a library
/// function, found by asking the function the trial uses.
pub(crate) fn library_forms(name: &str) -> Vec<(Vec<&'static str>, &'static str)> {
    let base = name.strip_suffix("_E").unwrap_or(name);
    let mut forms = std::collections::BTreeSet::new();
    for code in ["Abl", "A16", "A16s", "A16u", "A32", "A32s", "Ar32", "Ar64", "Ass", "Awa"] {
        for (wide_result, wide_input) in [(false, false), (false, true), (true, false), (true, true)] {
            if let Ok(Some(found)) = signature(base, code, base != name, "call_result", wide_result, wide_input) {
                // A result of A32 is what makes the wide result.
                if accepts(name, code, found.dest) && (found.dest == "A32" || !wide_result) {
                    let inputs = (0..found.formals.len()).map(|index| input_type(base, found.src, index)).collect();
                    forms.insert((inputs, found.dest));
                }
            }
        }
        forms.extend(strings::forms(base, code));
    }
    forms.extend(crate::st::bit_array::signature(name).map(|(src, dest, _)| {
        (if name.starts_with("GET_") { vec![src] } else { vec![src, "A16"] }, dest)
    }));
    forms.into_iter().collect()
}

/// The types and the operation of a library function called in ST.
struct Signature {
    binary: Option<BinaryOp>,
    conversion: Option<UnaryCall>,
    src: &'static str,
    dest: &'static str,
    formals: &'static [&'static str],
}

/// `None` when the function is not registered with these types. The support
/// table asks this function too, so the table and the trial cannot differ.
fn signature(
    base: &str,
    code: &str,
    enabled: bool,
    source_kind: &str,
    wide_result: bool,
    wide_input: bool,
) -> Result<Option<Signature>> {
    let mut binary = None;
    let (conversion, src, dest, formals): (_, _, _, &'static [&'static str]) = match base {
        "BOOL_TO_INT" | "BOOL_TO_WORD" => {
            (Some(UnaryCall::BoolToInteger), "Abl", "A16", &["IN"])
        }
        "BOOL_TO_DINT" | "BOOL_TO_DWORD" | "BOOL_TO_TIME" => {
            (Some(UnaryCall::BoolToInteger), "Abl", "A32", &["IN"])
        }
        "WORD_TO_DWORD" | "WORD_TO_DINT" | "INT_TO_DWORD" | "WORD_TO_TIME" => {
            (Some(UnaryCall::LowWord), "A16", "A32", &["IN"])
        }
        "DWORD_TO_INT" if code == "A16s" => (Some(UnaryCall::SignedLowWord), "A32", "A16", &["IN"]),
        "DWORD_TO_WORD" | "DWORD_TO_INT" | "DINT_TO_WORD" | "TIME_TO_INT" | "TIME_TO_WORD" => {
            (Some(UnaryCall::LowWord), "A32", "A16", &["IN"])
        }
        "DWORD_TO_BOOL" | "DINT_TO_BOOL" | "TIME_TO_BOOL" => {
            (Some(UnaryCall::IntegerToBool), "A32", "Abl", &["IN"])
        }
        "GET_INT_ADDR" | "GET_WORD_ADDR" => (Some(UnaryCall::LowWord), "A32", "A16", &["s"]),
        // As an operand of an INT operation the result is the signed value.
        "WORD_TO_INT" if code == "A16s" => (Some(UnaryCall::SignedLowWord), "A16", "A16", &["IN"]),
        "WORD_TO_INT" | "INT_TO_WORD" => (Some(UnaryCall::LowWord), "A16", "A16", &["IN"]),
        "INT_TO_DINT" | "INT_TO_TIME" => (
            Some(UnaryCall::SignExtendWord(Code::parse(code)?)),
            "A16",
            "A32",
            &["IN"],
        ),
        "WORD_TO_BOOL" | "INT_TO_BOOL" => {
            (Some(UnaryCall::IntegerToBool), "A16", "Abl", &["IN"])
        }
        "INT_TO_REAL" => (Some(UnaryCall::FromSignedWord), "A16", "Ar32", &["IN"]),
        "DINT_TO_REAL" => (
            Some(UnaryCall::FromSignedDoubleWord),
            "A32",
            "Ar32",
            &["IN"],
        ),
        "INT_TO_LREAL" => (
            Some(UnaryCall::SignedToLreal(Code::Signed16)),
            "A16",
            "Ar64",
            &["IN"],
        ),
        "DINT_TO_LREAL" => (
            Some(UnaryCall::SignedToLreal(Code::Signed32)),
            "A32",
            "Ar64",
            &["IN"],
        ),
        "LREAL_TO_INT" => (
            Some(UnaryCall::RealToInteger {
                wide: true,
                result: Code::parse(code)?,
            }),
            "Ar64",
            "A16",
            &["IN"],
        ),
        name @ ("REAL_TO_INT" | "REAL_TO_DINT" | "LREAL_TO_DINT") if enabled || name == "REAL_TO_DINT" => {
            let wide = base == "LREAL_TO_DINT";
            (
                Some(UnaryCall::RealToInteger {
                    wide,
                    result: Code::parse(code)?,
                }),
                if wide { "Ar64" } else { "Ar32" },
                if base == "REAL_TO_INT" { "A16" } else { "A32" },
                &["IN"],
            )
        }
        "REAL_TO_LREAL" | "LREAL_TO_REAL" if enabled => {
            let wide = base == "REAL_TO_LREAL";
            (
                Some(UnaryCall::CheckedReal(Code::parse(code)?)),
                if wide { "Ar32" } else { "Ar64" },
                if wide { "Ar64" } else { "Ar32" },
                &["IN"],
            )
        }
        "DWORD_TO_DINT" if enabled => {
            (Some(UnaryCall::Identity), "A32", "A32", &["IN"])
        }
        "REAL_TO_INT" => (Some(UnaryCall::RealToInt), "Ar32", "A16", &["IN"]),
        "REAL_TO_LREAL" => (Some(UnaryCall::Widen), "Ar32", "Ar64", &["IN"]),
        "LREAL_TO_REAL" => (Some(UnaryCall::Narrow), "Ar64", "Ar32", &["IN"]),
        "LREAL_TO_DINT" => (
            Some(UnaryCall::LongRealToDint {
                signed_read: code == "A32s",
            }),
            "Ar64",
            "A32",
            &["IN"],
        ),
        name @ ("LN" | "LOG" | "EXP" | "SIN" | "COS" | "TAN" | "ASIN" | "ACOS" | "ATAN") => {
            let op = match name {
                "LN" => RealFunction::Ln,
                "LOG" => RealFunction::Log,
                "EXP" => RealFunction::Exp,
                "SIN" => RealFunction::Sin,
                "COS" => RealFunction::Cos,
                "TAN" => RealFunction::Tan,
                "ASIN" => RealFunction::Asin,
                "ACOS" => RealFunction::Acos,
                _ => RealFunction::Atan,
            };
            (Some(UnaryCall::RealFunction(op)), "Ar32", "Ar32", &["IN"])
        }
        "DINT_TO_DWORD" | "DWORD_TO_TIME" | "TIME_TO_DWORD" | "DINT_TO_TIME"
        | "TIME_TO_DINT" => (Some(UnaryCall::Identity), "A32", "A32", &["IN"]),
        name @ ("ADD_TIME" | "SUB_TIME" | "MUL_TIME" | "DIV_TIME") => {
            let op = match name {
                "ADD_TIME" => TimeArithmetic::Add,
                "SUB_TIME" => TimeArithmetic::Subtract,
                "MUL_TIME" => TimeArithmetic::Multiply,
                _ => TimeArithmetic::Divide,
            };
            binary = Some(BinaryOp::TimeArithmetic(op));
            (None, "A32", "A32", &["IN1", "IN2"])
        }
        name @ ("INT_TO_BCD" | "DINT_TO_BCD") => {
            let (src, signed) = if name == "INT_TO_BCD" {
                ("A16", Code::Signed16)
            } else {
                ("A32", Code::Signed32)
            };
            let dest =
                if name == "DINT_TO_BCD" && wide_result {
                    "A32"
                } else {
                    "A16"
                };
            (
                Some(UnaryCall::ToBcd {
                    source: signed,
                    digits: if dest == "A32" { 8 } else { 4 },
                }),
                src,
                dest,
                &["IN"],
            )
        }
        name @ ("BCD_TO_INT" | "BCD_TO_DINT") => {
            let wide = name == "BCD_TO_DINT"
                && wide_input;
            (
                Some(UnaryCall::FromBcd {
                    digits: if wide { 8 } else { 4 },
                }),
                if wide { "A32" } else { "A16" },
                if name == "BCD_TO_INT" { "A16" } else { "A32" },
                &["IN"],
            )
        }
        name @ ("AND" | "OR" | "XOR" | "MAX" | "MIN" | "MOD" | "GT" | "GE" | "LT"
        | "LE" | "EQ" | "NE")
            if enabled =>
        {
            let comp = matches!(name, "GT" | "GE" | "LT" | "LE" | "EQ" | "NE");
            let op = match name {
                "AND" => WordFun::And,
                "OR" => WordFun::Or,
                "XOR" => WordFun::Xor,
                "MAX" => WordFun::Max,
                "MIN" => WordFun::Min,
                "MOD" => WordFun::Mod,
                "GT" => WordFun::Gt,
                "GE" => WordFun::Ge,
                "LT" => WordFun::Lt,
                "LE" => WordFun::Le,
                "EQ" => WordFun::Eq,
                _ => WordFun::Ne,
            };
            binary = Some(BinaryOp::WordFun(op));
            (
                None,
                "A16",
                if comp { "Abl" } else { "A16" },
                &["IN1", "IN2"],
            )
        }
        // With EN only a result that is stored has been compared with GX Works3, and not with LREAL.
        "ADD" | "MUL"
            if matches!(code, "A16" | "A32" | "Ar32") || !enabled && matches!(code, "A16s" | "A32s" | "Ar64") =>
        {
            let add = base == "ADD";
            let (op, code) = match code {
                // The codes with a sign are for an operation that reads the result with it.
                "A16s" => (if add { BinaryOp::IntAdd } else { BinaryOp::IntMultiply }, "A16"),
                "A32s" => (if add { BinaryOp::DintAdd } else { BinaryOp::DintMultiply }, "A32"),
                "A32" => (BinaryOp::UnsignedDouble(if add { Unsigned::Add } else { Unsigned::Multiply }), "A32"),
                "Ar32" => (if add { BinaryOp::RealAdd } else { BinaryOp::RealMultiply }, "Ar32"),
                "Ar64" => (if add { BinaryOp::Add } else { BinaryOp::Multiply }, "Ar64"),
                _ => (BinaryOp::WordFun(if add { WordFun::Add } else { WordFun::Multiply }), "A16"),
            };
            binary = Some(op);
            (None, code, code, &["IN1", "IN2"])
        }
        "NOT" if enabled => (Some(UnaryCall::NotWord), "A16", "A16", &["IN"]),
        "SEL" => (None, "A16", "A16", &["G", "IN0", "IN1"]),
        "SET_BIT_OF_INT" if source_kind == "call_result" => (None, "A16", "A16", &["s", "n"]),
        "CPY_BIT_OF_INT" if source_kind == "call_result" => {
            (None, "A16", "A16", &["s", "n1", "n2"])
        }
        "MUX" => (None, "A16", "A16", &["K", "IN0", "IN1", "IN2"]),
        "MAX" | "MIN" => {
            binary = Some(BinaryOp::AmbiguousExtreme { max: base == "MAX" });
            (None, "A16", "A16", &["IN1", "IN2"])
        }
        "ABS" if code == "Ar64" => (Some(UnaryCall::AbsLongReal), "Ar64", "Ar64", &["IN"]),
        "ABS" if code == "A32" || !enabled && code == "A32s" => {
            (Some(UnaryCall::AbsDouble(code == "A32s")), "A32", "A32", &["IN"])
        }
        "ABS" if code == "Ar32" => (Some(UnaryCall::AbsReal), "Ar32", "Ar32", &["IN"]),
        "ABS" => (Some(UnaryCall::AbsWord(code == "A16s")), "A16", "A16", &["IN"]),
        "MOVE" => (Some(UnaryCall::Identity), "A16", "A16", &["IN"]),
        name @ ("SHL" | "SHR" | "ROR" | "ROL")
            if matches!(code, "A16" | "A32") && (name != "ROL" || enabled) =>
        {
            let operation = match name {
                "SHL" => Shift::Left,
                "SHR" => Shift::Right,
                "ROL" => Shift::RotateLeft,
                _ => Shift::RotateRight,
            };
            binary = Some(BinaryOp::Shift(
                operation,
                if code == "A16" { 16 } else { 32 },
            ));
            let code = if code == "A16" { "A16" } else { "A32" };
            (None, code, code, &["IN", "N"])
        }
        "GET_BIT_OF_INT" => {
            binary = Some(BinaryOp::GetBit);
            (None, "A16", "Abl", &["s", "n"])
        }
        "EXPT" => {
            binary = Some(BinaryOp::Exponent);
            (None, "Ar32", "Ar32", &["IN1", "IN2"])
        }
        // The bits stay; an operation of DINT reads them signed.
        "DWORD_TO_DINT" if code == "A32s" => (Some(UnaryCall::AsDouble(Code::Signed32)), "A32", "A32", &["IN"]),
        "DWORD_TO_DINT" => (Some(UnaryCall::Identity), "A32", "A32", &["IN"]),
        "DINT_TO_INT" => (Some(UnaryCall::DintToInt(code == "A16s")), "A32", "A16", &["IN"]),
        "SQRT" => (Some(UnaryCall::SquareRoot), "Ar32", "Ar32", &["IN"]),
        "LIMIT" if code == "A16" => (None, "A16", "A16", &["MN", "IN", "MX"]),
        "LIMIT" if !enabled => (None, "Ar32", "Ar32", &["MN", "IN", "MX"]),
        _ => return Ok(None),
    };
    Ok(Some(Signature { binary, conversion, src, dest, formals }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsigned_operations_wrap_at_the_width_of_their_operands() {
        let word = |op, a, b| BinaryOp::UnsignedWord(op).evaluate(Scalar::Int(a), Scalar::Int(b));
        let double = |op, a, b| BinaryOp::UnsignedDouble(op).evaluate(Scalar::Int(a), Scalar::Int(b));
        assert_eq!(word(Unsigned::Add, 0xFFFF, 2), Ok(Scalar::Int(1)));
        assert_eq!(word(Unsigned::Subtract, 1, 2), Ok(Scalar::Int(0xFFFF)));
        assert_eq!(word(Unsigned::Multiply, 0xFFFF, 0xFFFF), Ok(Scalar::Int(1)));
        assert_eq!(double(Unsigned::Add, 0xFFFF, 2), Ok(Scalar::Int(0x1_0001)));
        assert_eq!(double(Unsigned::Subtract, 1, 2), Ok(Scalar::Int(0xFFFF_FFFF)));
        assert_eq!(double(Unsigned::Multiply, 0xFFFF_FFFF, 0xFFFF_FFFF), Ok(Scalar::Int(1)));
        assert_eq!(double(Unsigned::Divide, 0xF000_0005, 3), Ok(Scalar::Int(0x5000_0001)));
        assert_eq!(double(Unsigned::Divide, 1, 0), Err("division_by_zero: StDivOp".into()));
        assert_eq!(double(Unsigned::Remainder, 1, 0), Err("division_by_zero: StModOp".into()));
    }

    #[test]
    fn natural_exponential_and_logarithm_use_the_base_e() {
        let apply = |op: RealFunction, x: f32| {
            let source = Real32::from_bits(x.to_bits()).unwrap();
            f32::from_bits(op.evaluate(source).unwrap().real().unwrap().bits())
        };
        // Read from the CPU simulator of GX Works3 1.130. The base 2.71828 gives other values.
        for (x, y) in [(0.5, 1.648_721_2), (1.0, 2.718_281_7), (-1.0, 0.367_879_45), (10.0, 22_026.465), (80.0, 5.540_622_5e34)] {
            assert_eq!(apply(RealFunction::Exp, x), y);
        }
        for (x, y) in [(0.5, -0.693_147_2), (1.0, 0.0), (2.5, 0.916_290_76), (10.0, 2.302_585_1), (80.0, 4.382_026_7)] {
            assert_eq!(apply(RealFunction::Ln, x), y);
        }
    }

    #[test]
    fn real_function_domain_and_underflow_match_the_captured_model() {
        let apply = |op: RealFunction, bits| op.evaluate(Real32::from_bits(bits).unwrap());
        for op in [RealFunction::Ln, RealFunction::Sin, RealFunction::Exp] {
            assert!(apply(op, (-0.0f32).to_bits())
                .unwrap_err()
                .starts_with("real_operand_invalid:"));
        }
        assert!(apply(RealFunction::Log, 1)
            .unwrap_err()
            .starts_with("real_operand_invalid:"));
        assert_eq!(
            apply(RealFunction::Sin, 1).unwrap().real().unwrap().bits(),
            0
        );
        assert!(apply(RealFunction::Asin, 2.0f32.to_bits())
            .unwrap_err()
            .starts_with("real_domain: ASIN"));
        assert!(apply(RealFunction::Ln, 0)
            .unwrap_err()
            .starts_with("real_domain: LN"));
    }

    #[test]
    fn decimal_conversion_checks_all_digits_and_target_width() {
        let word = UnaryCall::ToBcd {
            source: Code::Signed32,
            digits: 4,
        };
        for value in [-1, 10_000] {
            assert_eq!(
                word.evaluate(Scalar::Int(value)).unwrap_err(),
                format!("conversion_out_of_range: {value} to BCD4")
            );
        }
        assert_eq!(
            word.evaluate(Scalar::Int(9999)).unwrap(),
            Scalar::Int(0x9999)
        );
        assert_eq!(
            UnaryCall::FromBcd { digits: 8 }
                .evaluate(Scalar::Int(0x123a))
                .unwrap_err(),
            "bcd_digit_invalid: 0000123AH"
        );
    }

    #[test]
    fn time_division_wraps_and_truncates_toward_zero() {
        let divide = |a, b| {
            BinaryOp::TimeArithmetic(TimeArithmetic::Divide)
                .evaluate(Scalar::Int(a), Scalar::Int(b))
        };
        assert_eq!(divide(0xfffffff9, 2).unwrap(), Scalar::Int(0xfffffffd));
        assert_eq!(divide(0x80000000, 0xffff).unwrap(), Scalar::Int(0x80000000));
        assert_eq!(divide(2, 0).unwrap_err(), "division_by_zero: StDivOp");
    }

    #[test]
    fn signed_word_subtraction_wraps_and_remainder_follows_the_dividend() {
        let int = Scalar::Int;
        assert_eq!(
            BinaryOp::IntSubtract.evaluate(int(-32768), int(1)).unwrap(),
            int(32767)
        );
        assert_eq!(
            BinaryOp::IntAdd.evaluate(int(32767), int(1)).unwrap(),
            int(-32768)
        );
        for (left, right, expected) in [(-5, 3, -2), (5, -3, 2), (-32768, -1, 0)] {
            assert_eq!(
                BinaryOp::IntRemainder
                    .evaluate(int(left), int(right))
                    .unwrap(),
                int(expected)
            );
        }
        assert_eq!(
            BinaryOp::IntRemainder.evaluate(int(1), int(0)).unwrap_err(),
            "division_by_zero: StModOp"
        );
    }

    #[test]
    fn st_power_preserves_subnormals_and_signed_zero() {
        let pow = |a, b| {
            BinaryOp::RealPower.evaluate(
                Scalar::Float(Real32::new(a).unwrap()),
                Scalar::Float(Real32::new(b).unwrap()),
            )
        };
        let bits = |value: Scalar| value.real().unwrap().bits();
        assert_eq!(bits(pow(2.0, -149.0).unwrap()), 1);
        assert_eq!(bits(pow(-0.0, 3.0).unwrap()), 0x8000_0000);
        assert!(pow(0.0, -1.0).unwrap_err().starts_with("power_domain:"));
        assert!(pow(-2.0, 0.5).unwrap_err().starts_with("power_domain:"));
        assert!(pow(10.0, 50.0).unwrap_err().starts_with("real_overflow:"));
    }

    #[test]
    fn expression_conversions_use_signed_int_and_round_at_real_boundaries() {
        let int = UnaryCall::FromSignedWord
            .evaluate(Scalar::Int(0xffff))
            .unwrap();
        assert_eq!(int.real().unwrap().as_f64(), -1.0);
        let double_word = UnaryCall::FromSignedDoubleWord
            .evaluate(Scalar::Int(0x8000_0000))
            .unwrap();
        assert_eq!(double_word.real().unwrap().as_f64(), f64::from(i32::MIN));
        let narrowed = UnaryCall::Narrow
            .evaluate(Scalar::LongReal(16_777_217.0))
            .unwrap();
        let widened = UnaryCall::Widen.evaluate(narrowed).unwrap();
        assert_eq!(widened.long_real().unwrap(), 16_777_216.0);
    }

    #[test]
    fn lreal_to_dint_rounds_at_binary64_precision_and_checks_signed_range() {
        let convert = |value, signed_read| {
            UnaryCall::LongRealToDint { signed_read }.evaluate(Scalar::LongReal(value))
        };
        assert_eq!(
            convert(16_777_216.5, true).unwrap(),
            Scalar::Int(16_777_217)
        );
        assert_eq!(convert(-1.5, true).unwrap(), Scalar::Int(-2));
        assert_eq!(convert(-1.5, false).unwrap(), Scalar::Int(0xffff_fffe));
        assert_eq!(
            convert(-2_147_483_648.0, true).unwrap(),
            Scalar::Int(-2_147_483_648)
        );
        for value in [2_147_483_647.5, -2_147_483_648.5] {
            assert!(convert(value, true)
                .unwrap_err()
                .starts_with("conversion_out_of_range:"));
        }
        let sum = BinaryOp::DintAdd
            .evaluate(Scalar::Int(i32::MAX.into()), Scalar::Int(1))
            .unwrap();
        assert_eq!(sum, Scalar::Int(i32::MIN.into()));
    }

    #[test]
    fn word_limit_checks_both_saved_word_interpretations() {
        assert_eq!(word_limit(0, 24, 23).unwrap(), Scalar::Int(23));
        assert_eq!(
            word_limit(0, 0xffff, 23).unwrap_err(),
            "signedness_unresolved: LIMIT"
        );
        assert_eq!(
            word_limit(0, 0, 0xffff).unwrap_err(),
            "limit_bounds_inverted: LIMIT"
        );
    }

    #[test]
    fn real_limit_checks_bounds_and_preserves_equal_zero_bits() {
        let limit = |low, value, high| {
            let values = [low, value, high]
                .map(|n| Expression::Literal(Scalar::Float(Real32::new(n).unwrap())));
            Expression::Limit(Box::new(values)).read(&mut Memory::default())
        };
        for (value, expected) in [
            (-1.0, 0.0_f32),
            (321.5, 321.5),
            (40000.0, 32000.0),
            (-0.0, -0.0),
        ] {
            assert_eq!(
                limit(0.0, value, 32000.0).unwrap().real().unwrap().bits(),
                expected.to_bits()
            );
        }
        assert!(limit(1.0, 0.0, -1.0)
            .unwrap_err()
            .starts_with("limit_bounds_inverted:"));
    }

    #[test]
    fn lreal_division_rejects_zero_and_overflow_at_double_precision() {
        let value = Scalar::LongReal(1.0 + f64::EPSILON);
        assert_eq!(
            BinaryOp::Divide
                .evaluate(value, Scalar::LongReal(1.0))
                .unwrap(),
            value
        );
        assert_eq!(
            BinaryOp::Divide
                .evaluate(value, Scalar::LongReal(-0.0))
                .unwrap_err(),
            "division_by_zero: StDivOp"
        );
        assert_eq!(
            BinaryOp::Multiply
                .evaluate(Scalar::LongReal(f64::MAX), Scalar::LongReal(2.0))
                .unwrap_err(),
            "real_overflow: Ar64"
        );
    }

    #[test]
    fn an_int_is_negated_as_a_signed_word() {
        for (value, expected) in [(5, -5), (0xffff, 1), (0, 0), (0x8000, -0x8000)] {
            assert_eq!(UnaryCall::NegateWord.evaluate(Scalar::Int(value)).unwrap(), Scalar::Int(expected));
        }
    }

    #[test]
    fn a_negated_dint_wraps_and_a_negated_zero_has_no_sign() {
        for (value, expected) in [(5, -5), (-5, 5), (-2147483648, -2147483648)] {
            assert_eq!(UnaryCall::NegateDouble.evaluate(Scalar::Int(value)).unwrap(), Scalar::Int(expected));
        }
        for (value, expected) in [(1.5, -1.5), (0.0, 0.0)] {
            let real = UnaryCall::NegateReal.evaluate(Scalar::Float(Real32::new(value).unwrap())).unwrap();
            assert_eq!(real.real().unwrap().as_f64().to_bits(), f64::to_bits(expected));
            let long = UnaryCall::NegateLongReal.evaluate(Scalar::LongReal(value)).unwrap();
            assert_eq!(long.long_real().unwrap().to_bits(), f64::to_bits(expected));
        }
    }

    #[test]
    fn the_absolute_value_of_an_int_is_signed_for_a_signed_operation() {
        for (value, signed, expected) in [(-7, true, 7), (7, true, 7), (-32768, true, -32768), (-32768, false, 32768)] {
            assert_eq!(UnaryCall::AbsWord(signed).evaluate(Scalar::Int(value)).unwrap(), Scalar::Int(expected));
        }
    }

    #[test]
    fn the_absolute_value_of_a_dint_and_of_a_real() {
        let apply = |code: &str, value| {
            let found = signature("ABS", code, false, "call_result", false, false).unwrap().unwrap();
            assert!(accepts("ABS", code, found.dest));
            found.conversion.unwrap().evaluate(value)
        };
        for code in ["A32", "A32s"] {
            assert_eq!(apply(code, Scalar::Int(0xFFFF_FFF9)), Ok(Scalar::Int(7)));
            let smallest = if code == "A32" { 0x8000_0000 } else { -0x8000_0000 };
            assert_eq!(apply(code, Scalar::Int(0x8000_0000)), Ok(Scalar::Int(smallest)));
        }
        let real = |x| Scalar::Float(Real32::new(x).unwrap());
        assert_eq!(apply("Ar32", real(-2.25)), Ok(real(2.25)));
    }

    #[test]
    fn add_and_mul_take_int_dint_and_real() {
        let apply = |name: &str, code: &str, a, b| {
            let found = signature(name, code, false, "call_result", false, false).unwrap().unwrap();
            let saved = code.trim_end_matches('s');
            assert_eq!((found.src, found.dest, found.formals), (saved, saved, &["IN1", "IN2"][..]));
            assert!(accepts(name, code, found.dest));
            found.binary.unwrap().evaluate(a, b).unwrap()
        };
        let value = |name: &str, code: &str, a, b| apply(name, code, Scalar::Int(a), Scalar::Int(b));
        // The CPU simulator of GX Works3 shows these two for ADD(D100, F) and MUL(D100, F).
        assert_eq!(value("ADD", "A16", 11, 11), Scalar::Int(22));
        assert_eq!(value("MUL", "A16", 11, 11), Scalar::Int(121));
        // A word is kept without a sign, and an operation of INT reads the result with it.
        assert_eq!(value("ADD", "A16", 0xFFFE, 1), Scalar::Int(0xFFFF));
        assert_eq!(value("ADD", "A16s", 0xFFFE, 1), Scalar::Int(-1));
        assert_eq!(value("MUL", "A16", 0xFFFE, 3), Scalar::Int(0xFFFA));
        assert_eq!(value("MUL", "A16s", 0xFFFE, 3), Scalar::Int(-6));
        // The simulator shows 1410065408 for MUL(100000, 100000) of DINT.
        assert_eq!(value("MUL", "A32", 100_000, 100_000), Scalar::Int(1_410_065_408));
        assert_eq!(value("ADD", "A32", 0xFFFF_FFFE, 1), Scalar::Int(0xFFFF_FFFF));
        assert_eq!(value("ADD", "A32s", 0xFFFF_FFFE, 1), Scalar::Int(-1));
        assert_eq!(value("MUL", "A32s", 0xFFFF_FFFE, 3), Scalar::Int(-6));
        let real = |x| Scalar::Float(Real32::new(x).unwrap());
        assert_eq!(apply("ADD", "Ar32", real(1.5), real(-2.25)), real(-0.75));
        assert_eq!(apply("MUL", "Ar32", real(1.5), real(-2.25)), real(-3.375));
        for name in ["ADD", "MUL"] {
            assert!(signature(name, "A16u", false, "call_result", false, false).unwrap().is_none(), "{name} as A16u");
            assert!(["A16", "A32", "Ar32", "Ar64"].iter().all(|code| takes_more(name, code)));
            for (code, known) in [("A16", true), ("A32", true), ("Ar32", true), ("A16s", false), ("A32s", false), ("Ar64", false)] {
                let found = signature(name, code, true, "call_result", false, false).unwrap();
                assert_eq!(found.is_some(), known, "{name}_E as {code}");
            }
        }
        assert_eq!(apply("ADD", "Ar64", Scalar::LongReal(1.5), Scalar::LongReal(-2.25)), Scalar::LongReal(-0.75));
        assert_eq!(apply("MUL", "Ar64", Scalar::LongReal(1.5), Scalar::LongReal(-2.25)), Scalar::LongReal(-3.375));
    }

    #[test]
    fn a_result_gated_by_en_stays_while_en_is_false() {
        let place = |raw: &str, code| Address::Shared(crate::memory::Arg::parse(raw, code, true).unwrap());
        let call = |value| Expression::Enabled {
            name: "MOVE_E".into(),
            enable: Box::new(Expression::Address(place("M0", "Abl"))),
            eno: place("M1", "Abl"),
            call: Box::new(value),
            gated: true,
        };
        let (number, target) = (call(Expression::Literal(Scalar::Int(5))), place("D0", "A16s"));
        let (text, label) = (call(Expression::StringLiteral(b"new".to_vec())), place("l{id=_lid/1/1}", "Ass"));
        let mut memory = Memory::default();
        memory.store(&target, Scalar::Int(7)).unwrap();
        memory.write_text(&label, b"old".to_vec(), 32).unwrap();
        for (en, expected, expected_text) in [(false, 7, b"old"), (true, 5, b"new"), (false, 5, b"new")] {
            memory.store(&place("M0", "Abl"), Scalar::Bool(en)).unwrap();
            number.assign(&mut memory, &target).unwrap();
            text.store_text(&label, &mut memory, 32).unwrap();
            assert_eq!(memory.load(&target).unwrap(), Scalar::Int(expected));
            assert_eq!(memory.load_text(&label).unwrap(), expected_text);
            assert_eq!(memory.load(&place("M1", "Abl")).unwrap(), Scalar::Bool(en));
        }
    }
}
