/// The REAL that GX Works3 makes of a constant written as a decimal number: the nearest REAL, rounded half up to
/// seven significant digits. None outside the range of normal REAL values, which GX Works3 takes for LREAL.
pub fn real_constant(text: &str) -> Option<f32> {
    let written: f64 = text.parse().ok()?;
    let nearest = written as f32;
    if !nearest.is_finite() {
        return None;
    }
    if nearest == 0.0 {
        // `1.0E-99` and `1.0E-999` become 0 on the way, but they are not 0.
        let significand = text.split(['E', 'e']).next()?;
        return (!significand.contains(|c: char| matches!(c, '1'..='9'))).then_some(nearest);
    }
    // A REAL has at most 112 significant digits, so nothing is rounded here.
    let exact = format!("{:.111e}", nearest.abs());
    let (digits, power) = exact.split_once('e')?;
    let digits = digits.replace('.', "");
    let up = u32::from(digits.as_bytes()[7] >= b'5');
    let seven = digits[..7].parse::<u32>().ok()? + up;
    let value: f32 = format!("{seven}e{}", power.parse::<i32>().ok()? - 6).parse().ok()?;
    value.is_normal().then_some(value.copysign(nearest))
}

/// The LREAL that GX Works3 makes of a constant: the nearest LREAL, rounded half up to fifteen significant digits. None
/// when that is past the largest LREAL; what GX Works3 makes of such a constant is not known.
pub fn long_real_constant(text: &str) -> Option<f64> {
    let nearest: f64 = text.parse().ok()?;
    if nearest == 0.0 || !nearest.is_finite() {
        return nearest.is_finite().then_some(nearest);
    }
    // An LREAL has at most 767 significant digits, so nothing is rounded here.
    let exact = format!("{:.766e}", nearest.abs());
    let (digits, power) = exact.split_once('e')?;
    let digits = digits.replace('.', "");
    let up = u64::from(digits.as_bytes()[15] >= b'5');
    let fifteen = digits[..15].parse::<u64>().ok()? + up;
    let value: f64 = format!("{fifteen}e{}", power.parse::<i32>().ok()? - 14).parse().ok()?;
    value.is_finite().then_some(value.copysign(nearest))
}

#[cfg(test)]
mod tests {
    use super::{long_real_constant, real_constant};

    #[test]
    fn a_long_constant_keeps_fifteen_digits() {
        // The CPU simulator of GX Works3 shows the first two.
        for (text, value) in [
            ("9007199254740992.0", 9_007_199_254_740_990.0),
            ("0.1", 0.1),
            ("-2.25", -2.25),
            ("0.0", 0.0),
            ("1.0E300", 1.0e300),
            ("3.14159265358979", 3.14159265358979),
        ] {
            assert_eq!(long_real_constant(text), Some(value), "{text}");
        }
        for text in ["1.0E999", "1.7976931348623157E308", "-1.7976931348623157E308"] {
            assert_eq!(long_real_constant(text), None, "{text}");
        }
        assert_eq!(long_real_constant("1.79769313486231E308"), Some(1.797_693_134_862_31e308));
    }

    #[test]
    fn a_constant_is_the_value_that_gx_works3_saves() {
        // Read from a project that GX Works3 converted. The values with nine decimals differ when the text itself is
        // rounded to seven digits.
        for (text, bits) in [
            ("16777217.0", 0x4b800002),
            ("0.12345678", 0x3dfcd6eb),
            ("1.2345678", 0x3f9e0653),
            ("123456.78", 0x47f12066),
            ("-16777.217", 0xc6831271),
            ("10000005.0", 0x4b18968a),
            ("10000015.0", 0x4b189694),
            ("10000025.0", 0x4b18969e),
            ("1048576.5", 0x49800008),
            ("1048577.5", 0x49800010),
            ("2097153.25", 0x4a000004),
            ("33554435.0", 0x4c000002),
            ("3.14159265358979", 0x40490fdc),
            ("2.718281828", 0x402df855),
            ("0.1", 0x3dcccccd),
            ("1.18E-38", 0x00807d99),
            ("1.175496E-38", 0x0080000c),
            ("1.1754956E-38", 0x0080000c),
            ("2.045871607", 0x4002ef8d),
            ("7.662795408", 0x40f535a0),
            ("0.797162345", 0x3f4c12d6),
            ("0.059113735", 0x3d72213d),
            ("9.144920692", 0x41125198),
            ("4.099252477", 0x40832d15),
            ("5.016333412", 0x40a085cf),
            ("8.838922381", 0x410d6c3b),
            ("9.461382488", 0x411761d3),
            ("1.474568509", 0x3fbcbea5),
            ("889.6510107", 0x445e69aa),
            ("343.9371564", 0x43abf7f6),
            ("190.4773783", 0x433e7a37),
            ("533.5274094", 0x440561c1),
            ("901.5811081", 0x44616531),
            ("221.6670971", 0x435daac7),
            ("92.4418616", 0x42b8e23b),
            ("261.0994001", 0x43828cb9),
            ("3.4028235E+38", 0x7f7ffffd),
            ("0.0", 0),
            ("-0.0", 0x8000_0000),
            ("0.0E-999", 0),
        ] {
            assert_eq!(real_constant(text).map(f32::to_bits), Some(bits), "{text}");
        }
    }

    #[test]
    fn a_constant_that_gx_works3_takes_for_lreal_is_refused() {
        for text in [
            "3.4028236E+38", "3.41E+38", "1.17549435E-38", "1.1754944E-38", "1.1754945E-38", "1.17549436E-38", "1.0E-99",
            "1.0E-324", "1.0E-999", "-0.001E-999", "NaN", "inf", "",
        ] {
            assert_eq!(real_constant(text), None, "{text}");
        }
    }
}
