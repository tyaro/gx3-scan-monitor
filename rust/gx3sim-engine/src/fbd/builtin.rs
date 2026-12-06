//! Scalar built-ins compiled from saved FBD function frames.

use super::Result;
use crate::memory::{Arg, Code, Memory, Scalar};
use crate::real::Real32;
use gx3sim_ir::fbd::FunctionFrame;
use gx3sim_ir::LabelShapes;

enum Builtin {
    Add,
    Subtract,
    Multiply,
    And,
    Or,
    Not,
    Max,
    Min,
    Xor,
    Move,
    Constant(Scalar),
    Equal,
    NotEqual,
    Divide,
    Modulo,
    RealAbs,
    RotateLeft,
    Compare(OrderedComparison),
    RealLimit,
    WordLimit,
    DwordLimit,
    LowWord,
    Select,
    ToReal,
    ToInt,
    Power,
}
enum OrderedComparison {
    Greater,
    GreaterOrEqual,
    Less,
    LessOrEqual,
}

impl OrderedComparison {
    fn test<T: PartialOrd>(&self, left: T, right: T) -> bool {
        match self {
            Self::Greater => left > right,
            Self::GreaterOrEqual => left >= right,
            Self::Less => left < right,
            Self::LessOrEqual => left <= right,
        }
    }
}

pub(super) struct Function {
    kind: Builtin,
    inputs: Vec<Arg>,
    result: Arg,
}

impl Function {
    pub(super) fn bind_labels(&mut self, compiler: &mut crate::fb::Compiler<'_>) {
        self.inputs
            .iter_mut()
            .for_each(|arg| compiler.bind_arg(arg));
        compiler.bind_arg(&mut self.result);
    }

    pub(super) fn compile(frame: &FunctionFrame, labels: &LabelShapes) -> Result<Self> {
        let model = frame
            .model
            .as_ref()
            .ok_or("unsupported FBD function body")?;
        let [(result_row, result_type)] = model.outputs.as_slice() else {
            return Err(format!("unsupported FBD function frame: {}", model.name));
        };
        let valid = frame.stop.is_none()
            && !model.bound
            && model.edge.is_none()
            && model.version == "fbd-mil-provisional-1"
            && frame
                .writes
                .iter()
                .filter(|(row, _)| *row > 0)
                .eq(model.inputs.iter())
            && frame
                .reads
                .iter()
                .filter(|(row, _)| *row != -3 || *result_row == -3)
                .eq(model.outputs.iter());
        let inputs: Vec<_> = model.inputs.iter().map(|(_, t)| t.as_str()).collect();
        let same = inputs.iter().all(|&t| t == result_type);
        let numeric = matches!(result_type.as_str(), "A16" | "A32" | "Ar32");
        let transferable = numeric || result_type == "Abl";
        let eno = frame.reads.iter().find(|(row, _)| *row == -3);
        let eno_valid = eno.map_or_else(
            || matches!(model.name.as_str(), "SUB_E" | "DIV_E") && frame.reads == model.outputs,
            |(_, ty)| ty == "Abl",
        );
        if !valid
            || !model
                .inputs
                .iter()
                .enumerate()
                .all(|(i, (row, _))| *row == i as i64 + 1)
            || (!model.enable && *result_row != -1)
            || (model.enable
                && (!frame.writes.iter().any(|(row, t)| *row == -2 && t == "Abl")
                    || !frame.writes.iter().any(|(row, t)| *row == -3 && t == "Abl")
                    || !eno_valid))
        {
            return Err(format!("unsupported FBD function frame: {}", model.name));
        }
        let kind = match (
            model.name.as_str(),
            model.kind.as_str(),
            model.enable,
            inputs.as_slice(),
        ) {
            ("AND", "and", false, ["Abl", "Abl", ..]) if same => Builtin::And,
            ("XOR", "xor", false, ["Abl", "Abl"]) if same => Builtin::Xor,
            ("OR", "or", false, ["Abl", "Abl", ..]) if same => Builtin::Or,
            ("NOT", "not", false, ["Abl"]) if same => Builtin::Not,
            ("SET", "set", true, []) if *result_row == 1 && result_type == "Abl" => {
                Builtin::Constant(Scalar::Bool(true))
            }
            ("RST", "rst", true, []) if *result_row == 1 && result_type == "Abl" => {
                Builtin::Constant(Scalar::Bool(false))
            }
            ("RST", "word_reset", true, [])
                if *result_row == 1 && matches!(result_type.as_str(), "A16" | "A32") =>
            {
                Builtin::Constant(Scalar::Int(0))
            }
            ("EQ", "eq", false, [a, b]) | ("NE", "ne", false, [a, b])
                if a == b && matches!(*a, "A16" | "A32" | "Ar32") && result_type == "Abl" =>
            {
                if model.kind == "eq" {
                    Builtin::Equal
                } else {
                    Builtin::NotEqual
                }
            }
            ("AND_NE", "serial_ne", true, ["A16", "A16"])
                if *result_row == -3 && result_type == "Abl" =>
            {
                Builtin::NotEqual
            }
            ("MIN", "min", false, [_, _, ..]) if numeric && same => Builtin::Min,
            ("MAX", "max", false, [_, _, ..]) if numeric && same => Builtin::Max,
            ("ADD", "add", false, [_, _, ..]) if numeric && same => Builtin::Add,
            ("SUB", "sub", false, [_, _]) if numeric && same => Builtin::Subtract,
            ("MUL", "mul", false, [_, _, ..]) if numeric && same => Builtin::Multiply,
            ("ADD_E", "add", true, ["A16" | "A32", _]) if same && *result_row == -1 => Builtin::Add,
            ("SUB_E", "sub", true, ["A32", "A32"] | ["Ar32", "Ar32"])
                if same && *result_row == -1 =>
            {
                Builtin::Subtract
            }
            ("DIV", "div", false, [_, _]) if numeric && same => Builtin::Divide,
            ("DIV_E", "div", true, ["Ar32", "Ar32"]) if same && *result_row == -1 => {
                Builtin::Divide
            }
            ("POW", "pow", true, ["Ar32", "Ar32"]) if same && *result_row == 3 => Builtin::Power,
            ("MOD", "mod", false, ["A32", "A32"]) if same => Builtin::Modulo,
            ("ABS", "abs", false, ["Ar32"]) if same => Builtin::RealAbs,
            ("ROL", "rotate_left", false, ["A32", "A32"]) if same => Builtin::RotateLeft,
            ("GE", "ge", false, [a, b])
                if a == b && matches!(*a, "A16" | "A32" | "Ar32") && result_type == "Abl" =>
            {
                Builtin::Compare(OrderedComparison::GreaterOrEqual)
            }
            ("LE", "le", false, [a, b])
                if a == b && matches!(*a, "A16" | "A32" | "Ar32") && result_type == "Abl" =>
            {
                Builtin::Compare(OrderedComparison::LessOrEqual)
            }
            ("GT", "gt", false, [a, b])
                if a == b && matches!(*a, "A16" | "A32" | "Ar32") && result_type == "Abl" =>
            {
                Builtin::Compare(OrderedComparison::Greater)
            }
            ("LT", "lt", false, [a, b])
                if a == b && matches!(*a, "A16" | "A32" | "Ar32") && result_type == "Abl" =>
            {
                Builtin::Compare(OrderedComparison::Less)
            }
            ("LIMIT", "limit", false, ["A32", "A32", "A32"]) if same => Builtin::DwordLimit,
            ("LIMIT", "limit", false, ["A16", "A16", "A16"]) if same => Builtin::WordLimit,
            ("LIMIT", "limit", false, ["Ar32", "Ar32", "Ar32"]) if same => Builtin::RealLimit,
            ("DWORD_TO_INT", "low_word", false, ["A32"]) if result_type == "A16" => {
                Builtin::LowWord
            }
            ("DWORD_TO_DINT", "move", false, ["A32"]) if same => Builtin::Move,
            ("MOV", "move", true, ["A16"])
            | ("DMOV", "move", true, ["A32"])
            | ("EMOV", "move", true, ["Ar32"])
            | ("MOVB", "move", true, ["Abl"])
                if same && *result_row == 2 =>
            {
                Builtin::Move
            }
            ("MOVE_E", "move", true, [_]) if same && transferable && *result_row == -1 => {
                Builtin::Move
            }
            ("SEL", "sel", false, ["Abl", a, b]) if a == b && a == result_type && transferable => {
                Builtin::Select
            }
            ("INT_TO_REAL", "convert", false, ["A16"])
            | ("DINT_TO_REAL", "convert", false, ["A32"])
                if result_type == "Ar32" =>
            {
                Builtin::ToReal
            }
            ("REAL_TO_INT", "convert", false, ["Ar32"]) if result_type == "A16" => Builtin::ToInt,
            ("FLT2INT", "convert", true, ["Ar32"]) if result_type == "A16" && *result_row == 2 => {
                Builtin::ToInt
            }
            ("REAL_TO_DINT", "convert", false, ["Ar32"]) if result_type == "A32" => Builtin::ToInt,
            _ => {
                return Err(format!(
                    "unregistered FBD function: {} {inputs:?}",
                    model.name
                ))
            }
        };
        let formal = |row, code: &str, dest| {
            Arg::for_ld(&format!("_lid/{}/{row}", frame.table), code, dest, labels)
        };
        Ok(Self {
            kind,
            inputs: model
                .inputs
                .iter()
                .map(|(row, code)| formal(*row, code, false))
                .collect::<Result<_>>()?,
            result: formal(*result_row, result_type, true)?,
        })
    }
    pub(super) fn run(&self, mem: &mut Memory) -> Result<()> {
        let value = match (&self.kind, self.result.code) {
            (Builtin::Constant(value), _) => *value,
            (Builtin::Equal | Builtin::NotEqual, _) => {
                let same = mem.read(&self.inputs[0])? == mem.read(&self.inputs[1])?;
                Scalar::Bool(same == matches!(self.kind, Builtin::Equal))
            }
            (Builtin::And, _) => {
                let mut all = true;
                for arg in &self.inputs {
                    all &= mem.read(arg)?.bit()?;
                }
                Scalar::Bool(all)
            }
            (Builtin::Or, _) => {
                let mut any = false;
                for arg in &self.inputs {
                    any |= mem.read(arg)?.bit()?;
                }
                Scalar::Bool(any)
            }
            (Builtin::Xor, _) => {
                Scalar::Bool(mem.read(&self.inputs[0])?.bit()? ^ mem.read(&self.inputs[1])?.bit()?)
            }
            (Builtin::Not, _) => Scalar::Bool(!mem.read(&self.inputs[0])?.bit()?),
            (Builtin::Compare(order), _) => {
                let left = mem.read(&self.inputs[0])?;
                let right = mem.read(&self.inputs[1])?;
                if self.inputs[0].code == Code::Real32 {
                    Scalar::Bool(order.test(left.real()?, right.real()?))
                } else {
                    let left = left.integer()?;
                    let right = right.integer()?;
                    // Signed and unsigned order disagree exactly when the signs differ.
                    let sign_bit = if self.inputs[0].code == Code::Word {
                        1 << 15
                    } else {
                        1 << 31
                    };
                    if (left ^ right) & sign_bit != 0 {
                        let name = match order {
                            OrderedComparison::Greater => "GT",
                            OrderedComparison::GreaterOrEqual => "GE",
                            OrderedComparison::Less => "LT",
                            OrderedComparison::LessOrEqual => "LE",
                        };
                        return Err(format!("signedness_unresolved: {name}"));
                    }
                    Scalar::Bool(order.test(left, right))
                }
            }
            (Builtin::WordLimit, _) => {
                let [low, value, high] = [0, 1, 2].map(|i| mem.read(&self.inputs[i])?.integer());
                crate::st_expression::word_limit(low? as u16, value? as u16, high? as u16)?
            }
            (Builtin::DwordLimit, _) => {
                let [low, value, high] =
                    [0, 1, 2].map(|i| mem.read(&self.inputs[i])?.integer().map(|n| n as u32));
                let (lo, n, hi) = (low?, value?, high?);
                let (slo, sn, shi) = (lo as i32, n as i32, hi as i32);
                if slo > shi {
                    return Err(format!("limit_bounds_inverted: {slo} > {shi}"));
                }
                if lo > hi {
                    return Err(format!("limit_bounds_inverted: {lo} > {hi}"));
                }
                let clamped = n.clamp(lo, hi);
                if sn.clamp(slo, shi) as u32 != clamped {
                    return Err("signedness_unresolved: LIMIT".into());
                }
                Scalar::Int(i64::from(clamped))
            }
            (Builtin::RealLimit, _) => {
                let low = mem.read(&self.inputs[0])?.real()?.as_f64();
                let value = mem.read(&self.inputs[1])?.real()?.as_f64();
                let high = mem.read(&self.inputs[2])?.real()?.as_f64();
                if low > high {
                    return Err("limit_bounds_inverted: LIMIT".into());
                }
                Scalar::Float(Real32::new(value.clamp(low, high))?)
            }
            (Builtin::Move | Builtin::LowWord, _) => mem.read(&self.inputs[0])?,
            (Builtin::RealAbs, _) => {
                let value = mem.read(&self.inputs[0])?.real()?.as_f64();
                Scalar::Float(Real32::new(value.abs())?)
            }
            (Builtin::RotateLeft, _) => {
                let value = mem.read(&self.inputs[0])?.integer()? as u32;
                let count = mem.read(&self.inputs[1])?.integer()? as u32;
                Scalar::Int(i64::from(value.rotate_left(count)))
            }
            (Builtin::Select, _) => {
                let select = mem.read(&self.inputs[0])?.bit()?;
                mem.read(&self.inputs[if select { 2 } else { 1 }])?
            }
            (Builtin::ToReal, _) => {
                let value = mem.read(&self.inputs[0])?.integer()?;
                let signed = if self.inputs[0].code == Code::Word {
                    i64::from(value as i16)
                } else {
                    i64::from(value as i32)
                };
                Scalar::Float(Real32::new(signed as f64)?)
            }
            (Builtin::ToInt, code) => {
                let code = if code == Code::Word { "A16s" } else { "A32s" };
                Scalar::Int(mem.read(&self.inputs[0])?.real()?.to_signed(code)?)
            }
            (Builtin::Divide, Code::Real32) => Scalar::Float(
                mem.read(&self.inputs[0])?
                    .real()?
                    .binary("DivOpe", mem.read(&self.inputs[1])?.real()?)?,
            ),
            (Builtin::Power, _) => Scalar::Float(
                mem.read(&self.inputs[0])?
                    .real()?
                    .power(mem.read(&self.inputs[1])?.real()?)?,
            ),
            (Builtin::Divide | Builtin::Modulo, code) => {
                let left = mem.read(&self.inputs[0])?.integer()?;
                let right = mem.read(&self.inputs[1])?.integer()?;
                if right == 0 {
                    return Err("division_by_zero: FBD".into());
                }
                let narrow = code == Code::Word;
                let signed = |v| {
                    if narrow {
                        i64::from(v as i16)
                    } else {
                        i64::from(v as i32)
                    }
                };
                if matches!(self.kind, Builtin::Modulo) {
                    Scalar::Int(signed(left) % signed(right))
                } else {
                    let mask = if narrow { 0xffff } else { 0xffff_ffff };
                    let quotient = (signed(left) / signed(right)) & mask;
                    if quotient != (left / right) & mask {
                        return Err("signedness_unresolved: DIV".into());
                    }
                    Scalar::Int(quotient)
                }
            }
            (
                Builtin::Add | Builtin::Subtract | Builtin::Multiply | Builtin::Max | Builtin::Min,
                Code::Real32,
            ) => {
                let mut value = mem.read(&self.inputs[0])?.real()?.as_f64();
                for arg in &self.inputs[1..] {
                    let n = mem.read(arg)?.real()?.as_f64();
                    match self.kind {
                        Builtin::Add => value += n,
                        Builtin::Subtract => value -= n,
                        Builtin::Multiply => value *= n,
                        Builtin::Max if n > value => value = n,
                        Builtin::Min if n < value => value = n,
                        _ => {}
                    }
                }
                Scalar::Float(Real32::new(value)?)
            }
            (Builtin::Add | Builtin::Subtract | Builtin::Multiply, _) => {
                let mut total = mem.read(&self.inputs[0])?.integer()?;
                for arg in &self.inputs[1..] {
                    let n = mem.read(arg)?.integer()?;
                    total = match self.kind {
                        Builtin::Add => total.wrapping_add(n),
                        Builtin::Subtract => total.wrapping_sub(n),
                        Builtin::Multiply => total.wrapping_mul(n),
                        _ => unreachable!(),
                    };
                }
                Scalar::Int(total)
            }
            (Builtin::Max | Builtin::Min, code) => {
                let sign_bit = if code == Code::Word { 1 << 15 } else { 1 << 31 };
                let first = mem.read(&self.inputs[0])?.integer()?;
                let mut result = first;
                let minimum = matches!(self.kind, Builtin::Min);
                let mut ambiguous = false;
                for arg in &self.inputs[1..] {
                    let n = mem.read(arg)?.integer()?;
                    ambiguous |= ((first ^ n) & sign_bit) != 0;
                    result = if minimum {
                        result.min(n)
                    } else {
                        result.max(n)
                    };
                }
                if ambiguous {
                    let name = if minimum { "MIN" } else { "MAX" };
                    return Err(format!("signedness_unresolved: {name}"));
                }
                Scalar::Int(result)
            }
        };
        mem.write(&self.result, value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scalar_function_frames_agree_with_python_on_dword_and_boolean_inputs() {
        use gx3sim_ir::fbd::FunctionModel;
        let run =
            |name: &str, code: &str, values: &[Scalar], result_type: &str| -> Result<Scalar> {
                let inputs: Vec<_> = values
                    .iter()
                    .enumerate()
                    .map(|(index, _)| (index as i64 + 1, code.to_owned()))
                    .collect();
                let outputs = vec![(-1, result_type.to_owned())];
                let frame = FunctionFrame {
                    position: 1,
                    pou_id: "1".into(),
                    table: "2".into(),
                    writes: inputs.clone(),
                    reads: outputs.clone(),
                    sources: vec![],
                    targets: vec![],
                    stop: None,
                    model: Some(FunctionModel {
                        name: name.into(),
                        kind: name.to_lowercase(),
                        version: "fbd-mil-provisional-1".into(),
                        enable: false,
                        bound: false,
                        edge: None,
                        inputs,
                        outputs,
                    }),
                };
                let fun = Function::compile(
                    &frame,
                    &LabelShapes {
                        declarations: Default::default(),
                        fb_tables: vec![],
                        member_locations: vec![],
                        member_at: vec![],
                    },
                )?;
                let mut mem = Memory::default();
                for (port, value) in fun.inputs.iter().zip(values) {
                    mem.write(port, *value)?;
                }
                fun.run(&mut mem)?;
                mem.read(&fun.result)
            };
        let n = Scalar::Int;
        let b = Scalar::Bool;
        assert_eq!(run("XOR", "Abl", &[b(true), b(false)], "Abl"), Ok(b(true)));
        assert_eq!(run("NE", "A32", &[n(0xffffffff), n(0)], "Abl"), Ok(b(true)));
        assert_eq!(
            run("MIN", "A32", &[n(0xfffffffe), n(0xffffffff)], "A32"),
            Ok(n(0xfffffffe))
        );
        assert_eq!(
            run("MIN", "A32", &[n(1), n(0xffffffff)], "A32").unwrap_err(),
            "signedness_unresolved: MIN"
        );
        assert_eq!(
            run(
                "LIMIT",
                "A32",
                &[n(0xfffffffc), n(0xffffffff), n(0xfffffffe)],
                "A32"
            ),
            Ok(n(0xfffffffe))
        );
        assert_eq!(
            run("LIMIT", "A32", &[n(0), n(0xffffffff), n(4)], "A32").unwrap_err(),
            "signedness_unresolved: LIMIT"
        );
        assert_eq!(
            run("LIMIT", "A32", &[n(0), n(0x80000000), n(0xffffffff)], "A32").unwrap_err(),
            "limit_bounds_inverted: 0 > -1"
        );
    }

    #[test]
    fn integer_order_requires_signed_and_unsigned_readings_to_agree() {
        let mut memory = Memory::default();
        for (code, sign) in [("A16", 1 << 15), ("A32", 1_i64 << 31)] {
            let left = Arg::parse("D0", code, true).unwrap();
            let right = Arg::parse("D2", code, true).unwrap();
            let result = Arg::parse("M0", "Abl", true).unwrap();
            let op = Function {
                kind: Builtin::Compare(if code == "A16" {
                    OrderedComparison::Greater
                } else {
                    OrderedComparison::Less
                }),
                inputs: vec![left.clone(), right.clone()],
                result: result.clone(),
            };
            memory.write(&left, Scalar::Int(sign)).unwrap();
            memory.write(&right, Scalar::Int(sign + 1)).unwrap();
            op.run(&mut memory).unwrap();
            assert_eq!(memory.read(&result).unwrap(), Scalar::Bool(code == "A32"));
            memory.write(&right, Scalar::Int(1)).unwrap();
            assert!(op
                .run(&mut memory)
                .unwrap_err()
                .starts_with("signedness_unresolved:"));
        }
    }
    #[test]
    fn dword_rotate_uses_only_low_five_count_bits() {
        let arg = |raw| Arg::parse(raw, "A32", true).unwrap();
        let function = Function {
            kind: Builtin::RotateLeft,
            inputs: vec![arg("D0"), arg("D2")],
            result: arg("D4"),
        };
        let mut mem = Memory::default();
        mem.write(&arg("D0"), Scalar::Int(0x8000_0001)).unwrap();
        for (count, expected) in [
            (0, 0x8000_0001),
            (31, 0xc000_0000),
            (32, 0x8000_0001),
            (33, 3),
        ] {
            mem.write(&arg("D2"), Scalar::Int(count)).unwrap();
            function.run(&mut mem).unwrap();
            assert_eq!(mem.read(&arg("D4")).unwrap(), Scalar::Int(expected));
        }
    }
}
