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
}

#[derive(Deserialize, Serialize, Debug)]
pub struct Sheet {
    pub key: crate::Key,
    pub steps: Vec<Step>,
}
