use super::{Arg, LabelShapes, Memory, Real32, Result, Scalar};
pub(super) enum NumericOperand {
    Integer(Arg),
    Single(Arg),
    Double(Arg),
    DoubleConstant(f64),
}

impl NumericOperand {
    pub(super) fn compile(
        raw: &str,
        code: &str,
        target: bool,
        labels: &LabelShapes,
    ) -> Result<Self> {
        if code == "Ar64" && !target {
            if let Some(hex) = raw
                .strip_prefix("c{s=E_4n:v=")
                .and_then(|s| s.strip_suffix('}'))
            {
                let hex = hex.split(':').next().unwrap();
                if hex.len() > 16 {
                    return Err("constant_type_mismatch".into());
                }
                let bits = if hex.is_empty() {
                    0
                } else {
                    u64::from_str_radix(hex, 16).map_err(|_| "constant_unreadable")?
                };
                return Ok(Self::DoubleConstant(f64::from_bits(bits)));
            }
        }
        match code {
            "Ar64" => Ok(Self::Double(Arg::for_ld(raw, code, target, labels)?)),
            "Ar32" => Ok(Self::Single(Arg::for_ld(raw, code, target, labels)?)),
            _ => Ok(Self::Integer(Arg::for_ld(raw, code, target, labels)?)),
        }
    }
    pub(super) fn value(&self, mem: &Memory) -> Result<f64> {
        let invalid = |error: String| {
            if error.starts_with("non_finite_real:") {
                format!("cpu_real_operand_invalid: {error}")
            } else {
                error
            }
        };
        let (value, minimum) = match self {
            Self::Integer(arg) => return Ok(mem.read(arg)?.integer()? as f64),
            Self::Single(arg) => (
                mem.read(arg).map_err(invalid)?.real()?.as_f64(),
                f32::MIN_POSITIVE as f64,
            ),
            Self::Double(arg) => (
                mem.read(arg).and_then(Scalar::long_real).map_err(invalid)?,
                f64::MIN_POSITIVE,
            ),
            Self::DoubleConstant(value) => (*value, f64::MIN_POSITIVE),
        };
        if !value.is_finite()
            || (value == 0.0 && value.is_sign_negative())
            || (value != 0.0 && value.abs() < minimum)
        {
            return Err(format!("cpu_real_operand_invalid: {value}"));
        }
        Ok(value)
    }

    pub(super) fn write(&self, mem: &mut Memory, value: f64) -> Result<()> {
        match self {
            Self::DoubleConstant(_) => Err("constant_target".into()),
            Self::Integer(arg) => mem.write(arg, Scalar::Int(value as i64)),
            Self::Single(arg) => mem.write(
                arg,
                Scalar::Float(
                    Real32::new(value).map_err(|_| format!("cpu_real_result_overflow: {value}"))?,
                ),
            ),
            Self::Double(arg) => mem.write(arg, Scalar::LongReal(value)),
        }
    }
}
