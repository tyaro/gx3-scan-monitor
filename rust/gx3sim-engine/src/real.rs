//! The finite single-precision REAL used by the executors (Ar32).
//! Operations use the Python reference's binary64 intermediate, then round once
//! to binary32. Device words carry the IEEE pattern with the low word first.

type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Copy, Debug, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize)]
pub(crate) struct Real32(f32);

/// The LREAL constant saved in MIL, `c{s=E_4n:v=...}` or with an exponent `c{s=E_4e:v=...}`, or None when `raw` is something else.
pub(crate) fn long_constant(raw: &str) -> Option<Result<f64>> {
    let raw = raw.strip_prefix("c{s=E_4n:v=").or_else(|| raw.strip_prefix("c{s=E_4e:v="))?;
    let hex = raw.strip_suffix('}')?.split(':').next()?;
    if hex.len() > 16 {
        return Some(Err("constant_type_mismatch".into()));
    }
    if hex.is_empty() {
        return Some(Ok(0.0));
    }
    Some(u64::from_str_radix(hex, 16).map(f64::from_bits).map_err(|_| "constant_unreadable".into()))
}

impl Real32 {
    pub fn new(value: f64) -> Result<Self> {
        if !value.is_finite() {
            return Err(format!("non_finite_real: {value}"));
        }
        let rounded = value as f32;
        if !rounded.is_finite() {
            return Err(format!("real_overflow: {value}"));
        }
        Ok(Self(rounded))
    }

    /// A halfway value goes away from zero, as the CPU simulator of GX Works3 shows for the sum, the difference and the
    /// product of two REAL values in ST and in ladders.
    pub fn half_away(value: f64) -> Result<Self> {
        let even = Self::new(value)?;
        let other = if value.abs() > even.as_f64().abs() {
            f32::from_bits(even.bits() + 1)
        } else {
            return Ok(even);
        };
        let halfway = (f64::from(other) - value).abs() == (value - even.as_f64()).abs();
        if halfway { Self::new(f64::from(other)) } else { Ok(even) }
    }

    pub fn from_bits(bits: u32) -> Result<Self> {
        Self::new(f64::from(f32::from_bits(bits)))
    }

    /// The two observed E encodings both give big-endian hexadecimal IEEE bits.
    /// A short value is left-padded with zeroes, as in Python ld_constant.
    pub fn from_constant(kind: &str, text: &str) -> Result<Self> {
        if !matches!(kind, "E_2e" | "E_2n") {
            return Err(format!("constant_unsupported: {kind}"));
        }
        if text.len() > 8 {
            return Err(format!("constant_type_mismatch: {text} as Ar32"));
        }
        if !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("constant_unreadable: {text}"));
        }
        let bits = if text.is_empty() {
            0
        } else {
            u32::from_str_radix(text, 16).map_err(|_| format!("constant_unreadable: {text}"))?
        };
        Self::from_bits(bits)
    }

    pub fn bits(self) -> u32 {
        self.0.to_bits()
    }

    pub fn as_f64(self) -> f64 {
        f64::from(self.0)
    }

    pub fn binary(self, mil: &str, right: Self) -> Result<Self> {
        let a = self.as_f64();
        let b = right.as_f64();
        match mil {
            "AddOpe" => Self::half_away(a + b),
            "SubOpe" => Self::half_away(a - b),
            "MulOpe" => Self::half_away(a * b),
            "DivOpe" if b == 0.0 => Err("division_by_zero: Ar32".into()),
            "DivOpe" => Self::new(a / b),
            _ => Err(format!("unsupported REAL operation: {mil}")),
        }
    }

    /// FBD POW rejects negative zero and subnormal operands, and flushes an
    /// underflowed result to positive zero before rounding to single precision.
    pub fn power(self, exponent: Self) -> Result<Self> {
        for value in [self.0, exponent.0] {
            if value.is_subnormal() || (value == 0.0 && value.is_sign_negative()) {
                return Err(format!("real_operand_invalid: {value:?}"));
            }
        }
        let base = self.as_f64();
        let exponent = exponent.as_f64();
        let result = base.powf(exponent);
        if !result.is_finite() {
            return Err(format!("pow_out_of_range: {base:?} ** {exponent:?}"));
        }
        if result.abs() < f64::from(f32::MIN_POSITIVE) {
            return Ok(Self(0.0));
        }
        Self::new(result)
    }

    pub fn to_signed(self, code: &str) -> Result<i64> {
        let (min, max) = match code {
            "A16s" => (f64::from(i16::MIN), f64::from(i16::MAX)),
            "A32s" => (f64::from(i32::MIN), f64::from(i32::MAX)),
            _ => return Err(format!("unsupported conversion target: {code}")),
        };
        // MELSEC FLT2INT rounds the halfway value away from zero.
        let rounded = self.as_f64().round();
        if rounded < min || rounded > max {
            return Err(format!("conversion_out_of_range: {rounded} to {code}"));
        }
        Ok(rounded as i64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_preserve_ieee_words_and_signed_zero() {
        let zero = Real32::from_constant("E_2n", "0").unwrap();
        let negative_zero = Real32::from_constant("E_2e", "80000000").unwrap();
        assert_eq!(zero, negative_zero);
        assert_eq!(negative_zero.bits(), 0x80000000);
        assert_eq!(negative_zero.as_f64().to_bits(), 0x8000000000000000);
        assert_eq!(long_constant("c{s=E_4n:v=3FE0000000000000}"), Some(Ok(0.5)));
        assert_eq!(long_constant("c{s=E_4e:v=AB61482FE8C52729}"), Some(Ok(-9.876_543_210_987_65e-100)));
        assert_eq!(long_constant("c{s=E_4n:v=}"), Some(Ok(0.0)));
        assert_eq!(long_constant("c{s=E_2n:v=3F000000}"), None);
        let value = Real32::from_constant("E_2n", "42C80000").unwrap();
        assert_eq!(value.as_f64(), 100.0);
        assert_eq!(Real32::from_constant("E_2n", "1").unwrap().bits(), 1);
        for pattern in [0x7f800000, 0xff800000, 0x7fc00000] {
            assert!(Real32::from_bits(pattern)
                .unwrap_err()
                .contains("non_finite_real"));
        }
    }

    #[test]
    fn arithmetic_rounds_once_and_reports_operation_errors() {
        let a = Real32::new(16_777_216.0).unwrap();
        let one = Real32::new(1.0).unwrap();
        // The CPU simulator of GX Works3 shows these five.
        let real = |value| Real32::new(value).unwrap();
        assert_eq!(a.binary("AddOpe", one).unwrap(), real(16_777_218.0));
        assert_eq!(real(-16_777_216.0).binary("AddOpe", real(-1.0)).unwrap(), real(-16_777_218.0));
        assert_eq!(real(16_777_218.0).binary("SubOpe", one).unwrap(), real(16_777_218.0));
        assert_eq!(real(4097.0).binary("MulOpe", real(4097.0)).unwrap(), real(16_785_410.0));
        assert_eq!(a.binary("AddOpe", real(0.5)).unwrap(), a);
        assert_eq!(a.binary("SubOpe", one).unwrap().as_f64(), 16_777_215.0);
        assert_eq!(Real32::new(0.1).unwrap().as_f64(), 0.10000000149011612);
        assert_eq!(
            a.binary("DivOpe", Real32::new(-0.0).unwrap()).unwrap_err(),
            "division_by_zero: Ar32"
        );
        assert!(a
            .binary("MulOpe", Real32::new(1e35).unwrap())
            .unwrap_err()
            .contains("real_overflow"));
    }

    #[test]
    fn power_matches_fbd_real_limits() {
        let pow = |a, b| Real32::new(a).unwrap().power(Real32::new(b).unwrap());
        for (a, b, result) in [
            (2.0, 10.0, 1024.0_f32),
            (-2.0, 3.0, -8.0),
            (9.0, 0.5, 3.0),
            (0.0, 0.0, 1.0),
            (2.0, -126.0, f32::MIN_POSITIVE),
            (-2.0, -127.0, 0.0),
            (2.0, -200.0, 0.0),
        ] {
            assert_eq!(pow(a, b).unwrap().bits(), result.to_bits());
        }
        let subnormal = f64::from(f32::from_bits(1));
        for (a, b, code) in [
            (-0.0, 1.0, "real_operand_invalid"),
            (1.0, -0.0, "real_operand_invalid"),
            (subnormal, 0.0, "real_operand_invalid"),
            (1.0, -subnormal, "real_operand_invalid"),
            (-2.0, 0.5, "pow_out_of_range"),
            (0.0, -1.0, "pow_out_of_range"),
            (2.0, 1024.0, "pow_out_of_range"),
            (10.0, 50.0, "real_overflow"),
        ] {
            assert_eq!(pow(a, b).unwrap_err().split(':').next(), Some(code));
        }
    }

    #[test]
    fn integer_conversion_checks_range_after_rounding() {
        for (source, target) in [(2.5, 3), (-2.5, -3), (0.49, 0), (-32768.0, -32768)] {
            assert_eq!(
                Real32::new(source).unwrap().to_signed("A16s").unwrap(),
                target
            );
        }
        assert!(Real32::new(32767.5)
            .unwrap()
            .to_signed("A16s")
            .unwrap_err()
            .contains("conversion_out_of_range"));
        assert!(Real32::new(2_147_483_647.0)
            .unwrap()
            .to_signed("A32s")
            .is_err());
        assert_eq!(
            Real32::new(-2_147_483_648.0)
                .unwrap()
                .to_signed("A32s")
                .unwrap(),
            -2147483648
        );
    }
}
