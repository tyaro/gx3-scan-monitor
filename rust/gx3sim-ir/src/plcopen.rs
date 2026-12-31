//! Executable source operations. PLCopen XML has no GX Works3 MIL.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub enum Type {
    Bool,
    Int,
    Word,
    Dint,
    Real,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Place {
    pub name: String,
    pub ty: Type,
}

/// An element whose place is worked out each time: consecutive rows of the label table `table`.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Element {
    /// As the source writes it, with `?` for each index in `indexes`.
    pub name: String,
    pub table: String,
    pub first_row: i64,
    /// A BOOL on a bit of a word: `first_row` and the strides count bits, 16 to each word.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bits: bool,
    pub ty: Type,
    pub indexes: Vec<Index>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Index {
    pub value: Value,
    pub lower: i32,
    pub count: u32,
    /// Rows from one element to the next.
    pub stride: i64,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Binary {
    Add,
    Subtract,
    Multiply,
    Divide,
    Remainder,
    And,
    Or,
    Xor,
    Equal,
    NotEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub enum Value {
    Bool(bool),
    Int(i16),
    Word(u16),
    Dint(i32),
    Real(f32),
    Read(Place),
    Element(Box<Element>),
    /// A bit, 0 to 15, of a `Read` or an `Element` of a word.
    Bit(Box<Value>, u8),
    Not(Box<Value>),
    Binary(Binary, Box<Value>, Box<Value>),
    /// `WORD_TO_INT(value)` and the like, to this type.
    Convert(Type, Box<Value>),
}

impl Value {
    pub fn ty(&self) -> Result<Type, String> {
        use Binary::*;
        match self {
            Self::Bool(_) => Ok(Type::Bool),
            Self::Int(_) => Ok(Type::Int),
            Self::Word(_) => Ok(Type::Word),
            Self::Dint(_) => Ok(Type::Dint),
            Self::Real(_) => Ok(Type::Real),
            Self::Read(place) => Ok(place.ty),
            Self::Element(element) => Ok(element.ty),
            Self::Bit(word, 0..=15)
                if matches!(**word, Self::Read(_) | Self::Element(_)) && matches!(word.ty()?, Type::Int | Type::Word) =>
            {
                Ok(Type::Bool)
            }
            Self::Bit(..) => Err("PLCopen XML: ビットの指定には INT か WORD の変数が必要です".into()),
            Self::Not(value) => match value.ty()? {
                ty @ (Type::Bool | Type::Word) => Ok(ty),
                _ => Err("PLCopen XML: NOT には BOOL か WORD が必要です".into()),
            },
            Self::Binary(op, left, right) => {
                let (ty, other) = (left.ty()?, right.ty()?);
                match (op, ty) {
                    _ if ty != other => {}
                    (Equal | NotEqual, _) => return Ok(Type::Bool),
                    (Less | LessEqual | Greater | GreaterEqual, _) if ty != Type::Bool => return Ok(Type::Bool),
                    (Add | Subtract | Multiply | Divide, _) if ty != Type::Bool => return Ok(ty),
                    (Remainder, Type::Int | Type::Word | Type::Dint) => return Ok(ty),
                    (And | Or | Xor, Type::Bool | Type::Word) => return Ok(ty),
                    _ => {}
                }
                Err(format!("PLCopen XML: {op:?} のオペランド型が不正です（{ty:?} と {other:?}）"))
            }
            Self::Convert(ty, value) => match (value.ty()?, ty) {
                (Type::Bool, Type::Int | Type::Word | Type::Dint)
                | (Type::Int, Type::Bool | Type::Word | Type::Dint)
                | (Type::Word, Type::Bool | Type::Int | Type::Dint)
                | (Type::Dint, Type::Bool | Type::Int | Type::Word) => Ok(*ty),
                (from, _) => Err(format!("PLCopen XML: {from:?} から {ty:?} への変換は未対応です")),
            },
        }
    }
}

/// The ranges of a CASE branch and its body.
pub type Arm = (Vec<(i16, i16)>, Vec<Step>);

#[derive(Deserialize, Serialize, Debug)]
pub enum Step {
    Assign {
        target: Place,
        value: Value,
    },
    If {
        condition: Value,
        yes: Vec<Step>,
        no: Vec<Step>,
    },
    AssignElement {
        target: Element,
        value: Value,
    },
    /// `target` is a `Value::Bit`. The other bits of the word stay.
    AssignBit {
        target: Value,
        value: Value,
    },
    /// `last` and `step` are read again for every pass. `step_kept`: the increment uses the step read
    /// before the body, not the one the body left.
    For {
        control: Place,
        first: Value,
        last: Value,
        step: Value,
        step_kept: bool,
        body: Vec<Step>,
    },
    /// Leaves the innermost `For`. Its control variable keeps the value of this pass.
    Exit,
    /// The first arm with a range that holds the selector runs. Both ends are included.
    Case {
        selector: Value,
        arms: Vec<Arm>,
        otherwise: Vec<Step>,
    },
    /// EI or DI, when the condition is TRUE.
    Interrupts {
        condition: Value,
        enable: bool,
    },
    /// DATERD: year, month, day, hour, minute, second and weekday, when the condition is TRUE.
    ReadClock {
        condition: Value,
        words: Vec<Place>,
    },
}

impl Step {
    /// Whether one of the steps, at any depth, is EI.
    pub fn enables_interrupts(steps: &[Step]) -> bool {
        steps.iter().any(|step| match step {
            Self::Interrupts { enable, .. } => *enable,
            Self::If { yes, no, .. } => Self::enables_interrupts(yes) || Self::enables_interrupts(no),
            Self::For { body, .. } => Self::enables_interrupts(body),
            Self::Case { arms, otherwise, .. } => {
                arms.iter().any(|(_, body)| Self::enables_interrupts(body)) || Self::enables_interrupts(otherwise)
            }
            Self::Assign { .. } | Self::AssignElement { .. } | Self::AssignBit { .. } | Self::ReadClock { .. } | Self::Exit => {
                false
            }
        })
    }
}

#[derive(Deserialize, Serialize, Debug)]
pub struct Sheet {
    pub key: crate::Key,
    pub steps: Vec<Step>,
}

/// The operand at a row of a table: a label table such as `_lid/1`, or a device area such as `D`,
/// whose rows are its device numbers.
pub fn row_name(table: &str, row: i64) -> String {
    match table {
        "X" | "Y" | "B" | "W" | "SB" | "SW" => format!("{table}{row:X}"),
        _ if table.starts_with('_') => format!("{table}/{row}"),
        _ => format!("{table}{row}"),
    }
}
