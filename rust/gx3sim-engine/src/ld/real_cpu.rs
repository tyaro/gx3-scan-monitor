//! Validated floating-point operations from the R08PCPU probe.
use super::{numeric_operand::NumericOperand, LabelShapes, Memory, Result};
use gx3sim_ir::Instruction;

pub(super) struct RealInstruction {
    op: String,
    first: NumericOperand,
    other: Option<NumericOperand>,
    inplace: bool,
    dest: NumericOperand,
    dest_type: String,
}
impl RealInstruction {
    pub(super) fn compile(i: &Instruction, types: &[&str], labels: &LabelShapes) -> Result<Self> {
        let ld = i.ld_operation.as_str();
        let mil = i.operation.as_str();
        let condition = i.condition.as_str();
        if !include!("real_forms.in") {
            return Err(format!("unsupported real signature: {ld}"));
        }
        let last = types.len() - 1;
        let arg = |n: usize, target| {
            NumericOperand::compile(
                &i.operands[n].operand,
                if types[n] == "Awad" { "Ar32" } else { types[n] },
                target,
                labels,
            )
        };
        let binary = matches!(mil, "AddOpe" | "SubOpe" | "MulOpe" | "DivOpe");
        Ok(Self {
            op: mil.into(),
            first: arg(0, false)?,
            other: if binary { Some(arg(1, false)?) } else { None },
            inplace: binary && last == 1,
            dest: arg(last, true)?,
            dest_type: types[last].into(),
        })
    }
    pub(super) fn run(&self, mem: &mut Memory) -> Result<()> {
        let x = self.first.value(mem)?;
        let op = self.op.as_str();
        let mut result = match op {
            "ESQRT" => x.sqrt(),
            // SH081226AG, section 11.1, writes the base as 2.71828, but the CPU simulator of GX Works3 uses e.
            "EXP" => x.exp(),
            "LOG" => x.ln(),
            "LOG10" => x.log10(),
            "RAD" => x.to_radians(),
            "DEG" => x.to_degrees(),
            "SIN" => x.sin(),
            "COS" => x.cos(),
            "TAN" => x.tan(),
            "ASIN" => x.asin(),
            "ACOS" => x.acos(),
            "ATAN" => x.atan(),
            "NEG" | "EDNEG" => -x,
            "INT2DBL" | "FLT2DBL" | "DBL2FLT" => x,
            "FLT2INT" | "DBL2INT" => {
                let (low, high) = match self.dest_type.as_str() {
                    "A16s" => (i16::MIN as f64, i16::MAX as f64),
                    "A16u" => (0.0, u16::MAX as f64),
                    "A32s" => (i32::MIN as f64, i32::MAX as f64),
                    "A32u" => (0.0, u32::MAX as f64),
                    _ => unreachable!(),
                };
                if x < low || x > high {
                    return Err(format!("cpu_conversion_out_of_range: {x}"));
                }
                x.round()
            }
            "INT2FLT" => integer_to_single(x as i64),
            _ => {
                let other = self
                    .other
                    .as_ref()
                    .ok_or("real source missing")?
                    .value(mem)?;
                let (a, b) = if self.inplace { (other, x) } else { (x, other) };
                match op {
                    "AddOpe" => a + b,
                    "SubOpe" => a - b,
                    "MulOpe" => a * b,
                    "DivOpe" if b == 0.0 => {
                        return Err(format!("division_by_zero: {}", self.dest_type))
                    }
                    "DivOpe" => a / b,
                    _ => unreachable!(),
                }
            }
        };
        if result.is_nan() || (matches!(op, "LOG" | "LOG10") && x == 0.0) {
            return Err(format!("cpu_real_domain: {op} {x}"));
        }
        if !result.is_finite() {
            return Err(format!("cpu_real_result_overflow: {result}"));
        }
        if self.dest_type == "Ar32" {
            result = if matches!(op, "AddOpe" | "SubOpe" | "MulOpe") {
                crate::real::Real32::half_away(result)
                    .map_err(|_| format!("cpu_real_result_overflow: {result}"))?
                    .as_f64()
            } else {
                f64::from(result as f32)
            };
        }
        if result.abs()
            < if self.dest_type == "Ar32" {
                f32::MIN_POSITIVE as f64
            } else {
                f64::MIN_POSITIVE
            }
        {
            result = 0.0;
        }
        self.dest.write(mem, result)
    }
}

/// SH081226AG specifies rounding the 25th significant bit up, including ties.
pub(super) fn integer_to_single(value: i64) -> f64 {
    let magnitude = value.unsigned_abs();
    let shift = magnitude.checked_ilog2().unwrap_or(0).saturating_sub(23);
    if shift == 0 {
        return value as f64;
    }
    let magnitude = ((magnitude + (1 << (shift - 1))) >> shift) << shift;
    (magnitude as f64).copysign(value as f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{Arg, Scalar};
    use crate::real::Real32;

    #[test]
    fn a_result_past_the_largest_real_is_an_operation_error() {
        let single = |name: &str, target| NumericOperand::Single(Arg::parse(name, "Ar32", target).unwrap());
        let real = |value| Scalar::Float(Real32::new(value).unwrap());
        let (first, other, dest) =
            (Arg::parse("D0", "Ar32", true).unwrap(), Arg::parse("D2", "Ar32", true).unwrap(), Arg::parse("D4", "Ar32", true).unwrap());
        let largest = f64::from(f32::MAX);
        for (op, a, b) in [("AddOpe", largest, largest), ("SubOpe", -largest, largest), ("MulOpe", largest, 2.0), ("DivOpe", largest, 0.5)] {
            let instruction = RealInstruction {
                op: op.into(),
                first: single("D0", false),
                other: Some(single("D2", false)),
                inplace: false,
                dest: single("D4", true),
                dest_type: "Ar32".into(),
            };
            let mut memory = Memory::default();
            memory.skip_operation_errors = true;
            memory.write(&first, real(a)).unwrap();
            memory.write(&other, real(b)).unwrap();
            memory.write(&dest, real(12.0)).unwrap();
            let error = instruction.run(&mut memory).unwrap_err();
            assert!(error.starts_with("cpu_real_result_overflow:"), "{op}: {error}");
            // The run goes on with 3403H in SD0 when operation errors are skipped.
            assert!(memory.skip_operation_error(&error, String::new), "{op}");
            assert_eq!(memory.read(&dest).unwrap(), real(12.0), "{op}");
        }
    }
}
