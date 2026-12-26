//! Executable source operations. PLCopen XML has no GX Works3 MIL.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub enum Type {
    Bool,
    Int,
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
    pub ty: Type,
    pub indexes: Vec<Index>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Index {
    pub value: Value,
    pub lower: i32,
    pub count: u32,
    /// Rows from one element to the next.
    pub stride: u32,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub enum Binary {
    Add,
    Subtract,
    Multiply,
    And,
    Or,
    Equal,
    Less,
    Greater,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub enum Value {
    Bool(bool),
    Int(i16),
    Dint(i32),
    Real(f32),
    Read(Place),
    Element(Box<Element>),
    Not(Box<Value>),
    Binary(Binary, Box<Value>, Box<Value>),
}

impl Value {
    pub fn ty(&self) -> Result<Type, String> {
        use Binary::*;
        match self {
            Self::Bool(_) => Ok(Type::Bool),
            Self::Int(_) => Ok(Type::Int),
            Self::Dint(_) => Ok(Type::Dint),
            Self::Real(_) => Ok(Type::Real),
            Self::Read(place) => Ok(place.ty),
            Self::Element(element) => Ok(element.ty),
            Self::Not(value) if value.ty()? == Type::Bool => Ok(Type::Bool),
            Self::Binary(op, left, right) => {
                let ty = left.ty()?;
                match (op, ty, right.ty()?) {
                    (Add | Subtract | Multiply, Type::Int | Type::Real, right) if ty == right => {
                        Ok(ty)
                    }
                    (Add, Type::Dint, Type::Dint) => Ok(Type::Dint),
                    (And | Or, Type::Bool, Type::Bool) | (Less | Greater, Type::Int, Type::Int) => {
                        Ok(Type::Bool)
                    }
                    (Equal, left, right) if left == right => Ok(Type::Bool),
                    _ => Err(format!("PLCopen XML: {op:?} のオペランド型が不正です")),
                }
            }
            Self::Not(_) => Err("PLCopen XML: NOT には BOOL が必要です".into()),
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
            Self::Assign { .. } | Self::AssignElement { .. } => false,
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
