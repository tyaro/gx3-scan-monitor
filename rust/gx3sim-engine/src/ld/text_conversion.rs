//! Numeric text conversion for MELSEC word strings.
use super::comparison_contact::{StringSource, MAX_STRING};
use super::{Arg, LabelShapes, Memory, Result, Scalar};
use gx3sim_ir::Instruction;

#[derive(Clone, Copy)]
enum Base {
    Decimal,
    Hex,
    PackedDecimal,
}

enum Operation {
    RealValue(StringSource, Arg),
    RealExponent(Arg, Arg, Arg),
    RealFormat(super::numeric_operand::NumericOperand, Arg, Arg),
    Read {
        source: StringSource,
        target: Arg,
        base: Base,
        width: u32,
        signed: bool,
    },
    Write {
        source: Arg,
        target: Arg,
        terminate: Arg,
        base: Base,
        width: u32,
    },
    Decimal {
        source: StringSource,
        control: Arg,
        target: Arg,
        width: u32,
        signed: bool,
    },
    Format {
        source: Arg,
        control: Arg,
        target: Arg,
        wide: bool,
    },
    Hex {
        source: Arg,
        target: Arg,
        count: Arg,
        encode: bool,
    },
}

pub(super) struct TextConversion(Operation);

impl TextConversion {
    pub(super) fn compile(i: &Instruction, types: &[&str], labels: &LabelShapes) -> Result<Self> {
        let pulse = match i.condition.as_str() {
            "a" => "",
            "p" => "P",
            _ => return Err("text conversion condition".into()),
        };
        let mil = i.operation.as_str();
        let raw = |n: usize| i.operands[n].operand.as_str();
        let arg = |n, write| Arg::for_ld(raw(n), types[n], write, labels);
        let block = |n, write| Arg::word_block(raw(n), "A16", write, labels);
        let text = |n| StringSource::compile(raw(n), labels);
        let typed_name = |code: &str| {
            let wide = code.starts_with("A32");
            let prefix = if wide { "D" } else { "" };
            let suffix = if code.ends_with('u') { "_U" } else { "" };
            let width = if wide { 32 } else { 16 };
            (
                format!("{prefix}{mil}{pulse}{suffix}"),
                width,
                code.ends_with('s'),
            )
        };
        Ok(Self(match (mil, types) {
            ("EVAL", ["Ass", "Ar32"]) if i.ld_operation == format!("EVAL{pulse}") => {
                Operation::RealValue(text(0), arg(1, true)?)
            }
            ("EREXP", ["A16a", "A16", "Ar32"]) if i.ld_operation == format!("EREXP{pulse}") => {
                Operation::RealExponent(block(0, false)?, arg(1, false)?, arg(2, true)?)
            }
            ("STR", ["Ar32", "A16a", "Ass"]) if i.ld_operation == format!("ESTR{pulse}") => {
                Operation::RealFormat(
                    super::numeric_operand::NumericOperand::compile(raw(0), "Ar32", false, labels)?,
                    block(1, false)?,
                    block(2, true)?,
                )
            }
            ("DABIN" | "HABIN" | "DABCD", ["Ass", code]) => {
                let (name, width, signed) = typed_name(code);
                let base = match mil {
                    "DABIN" if matches!(*code, "A16s" | "A16u" | "A32s" | "A32u") => Base::Decimal,
                    "HABIN" if matches!(*code, "A16" | "A32") => Base::Hex,
                    "DABCD" if matches!(*code, "A16" | "A32") => Base::PackedDecimal,
                    _ => return Err("text source conversion signature".into()),
                };
                if i.ld_operation != name {
                    return Err("text conversion mnemonic".into());
                }
                Operation::Read {
                    source: text(0),
                    target: arg(1, true)?,
                    base,
                    width,
                    signed,
                }
            }
            ("BINDA" | "BINHA" | "BCDDA", [code, "Ass"]) => {
                let (name, width, _) = typed_name(code);
                let base = match mil {
                    "BINDA" if matches!(*code, "A16s" | "A16u" | "A32s" | "A32u") => Base::Decimal,
                    "BINHA" if matches!(*code, "A16" | "A32") => Base::Hex,
                    "BCDDA" if matches!(*code, "A16" | "A32") => Base::PackedDecimal,
                    _ => return Err("text target conversion signature".into()),
                };
                if i.ld_operation != name {
                    return Err("text conversion mnemonic".into());
                }
                Operation::Write {
                    source: arg(0, false)?,
                    target: block(1, true)?,
                    terminate: Arg::parse("SM701", "Abl", false)?,
                    base,
                    width,
                }
            }
            ("VAL", ["Ass", digits, code])
                if matches!(*code, "A16s" | "A16u" | "A32s" | "A32u") =>
            {
                let (name, width, signed) = typed_name(code);
                if i.ld_operation != name || *digits != if signed { "A16sa" } else { "A16ua" } {
                    return Err("VAL signature".into());
                }
                Operation::Decimal {
                    source: text(0),
                    control: block(1, true)?,
                    target: arg(2, true)?,
                    width,
                    signed,
                }
            }
            ("STR", [digits, code, "Ass"])
                if matches!(*code, "A16s" | "A16u" | "A32s" | "A32u") =>
            {
                let (name, width, signed) = typed_name(code);
                if i.ld_operation != name || *digits != if signed { "A16sa" } else { "A16ua" } {
                    return Err("STR signature".into());
                }
                Operation::Format {
                    source: arg(1, false)?,
                    control: block(0, false)?,
                    target: block(2, true)?,
                    wide: width == 32,
                }
            }
            ("ASC2INT", ["Ass", "A16", "A16"]) | ("INT2ASC", ["A16", "Ass", "A16"])
                if i.ld_operation == format!("{mil}{pulse}") =>
            {
                Operation::Hex {
                    source: block(0, false)?,
                    target: block(1, true)?,
                    count: arg(2, false)?,
                    encode: mil == "INT2ASC",
                }
            }
            _ => return Err("unsupported text conversion signature".into()),
        }))
    }

    pub(super) fn run(&self, mem: &mut Memory) -> Result<()> {
        match &self.0 {
            Operation::RealValue(source, target) => {
                let text = source.read(mem, None)?;
                mem.write(target, decimal_real(&eval_decimal(&text)?)?)
            }
            Operation::RealExponent(source, places, target) => {
                let words = read_words(mem, source, 5)?;
                let [sign, low, high, exp_sign, packed] = words[..] else {
                    unreachable!()
                };
                let places = mem.read(places)?.integer()?;
                if sign > 1 || exp_sign > 1 || high > 0x999 || !(0..=7).contains(&places) {
                    return Err(invalid((sign, high, exp_sign, places)));
                }
                let exponent =
                    super::bcd::decode(packed as u64, "cpu_text_conversion_invalid")? as i64;
                if exponent > 38 {
                    return Err(invalid(exponent));
                }
                let mantissa =
                    super::bcd::decode(((high << 16) | low) as u64, "cpu_text_conversion_invalid")?
                        as i64;
                let power = if exp_sign != 0 { -exponent } else { exponent } - places;
                let decimal = format!("{}e{power}", if sign != 0 { -mantissa } else { mantissa });
                mem.write(target, decimal_real(&decimal)?)
            }
            Operation::RealFormat(source, control, target) => {
                let settings = read_words(mem, control, 3)?;
                let [mode, total, places] = settings[..] else {
                    unreachable!()
                };
                let value = source.value(mem)?;
                let text = format_real(value, mode, total, places)?;
                write_bytes(mem, target, &text)
            }
            Operation::Read {
                source,
                target,
                base,
                width,
                signed,
            } => {
                let decimal = matches!(base, Base::Decimal);
                let digits = if decimal {
                    if *width == 16 {
                        5
                    } else {
                        10
                    }
                } else {
                    *width as usize / 4
                };
                let data = source.read(mem, Some(digits + usize::from(decimal)))?;
                let negative = decimal && data[0] == b'-';
                let mut value = 0i64;
                for &byte in &data[usize::from(decimal)..] {
                    let digit = match byte {
                        b' ' | 0 if !matches!(base, Base::Hex) => 0,
                        b'0'..=b'9' => byte - b'0',
                        b'A'..=b'F' if matches!(base, Base::Hex) => byte - b'A' + 10,
                        _ => return Err(invalid(&data)),
                    };
                    value = value * if decimal { 10 } else { 16 } + i64::from(digit);
                }
                if negative {
                    value = -value;
                }
                check_range(value, *width, *signed).map_err(|_| invalid(&data))?;
                mem.write(target, Scalar::Int(value))
            }
            Operation::Write {
                source,
                target,
                terminate,
                base,
                width,
            } => {
                let value = mem.read(source)?.integer()?;
                let mut value = match base {
                    Base::Decimal => {
                        let digits = if *width == 16 { 5 } else { 10 };
                        format!("{}{:>digits$}", sign(value), value.abs())
                    }
                    Base::Hex => format!("{value:0digits$X}", digits = *width as usize / 4),
                    Base::PackedDecimal => {
                        let text = format!("{value:X}");
                        if !text.bytes().all(|b| b.is_ascii_digit()) {
                            return Err(invalid(&text));
                        }
                        format!("{text:>digits$}", digits = *width as usize / 4)
                    }
                }
                .into_bytes();
                if !mem.read(terminate)?.bit()? {
                    value.push(0);
                } else if value.len() % 2 != 0 {
                    value.push(b' ');
                }
                write_bytes(mem, target, &value)
            }
            Operation::Decimal {
                source,
                control,
                target,
                width,
                signed,
            } => {
                let data = source.read(mem, None)?;
                let (places, value) = decimal_field(&data, *width, *signed)?;
                let target = mem.resolve_word_address(target)?;
                write_words(mem, control, &[data.len() as i64, places as i64])?;
                mem.write(&target, Scalar::Int(value))
            }
            Operation::Format {
                source,
                control,
                target,
                wide,
            } => {
                let total = mem.read(&mem.block_word_arg(control, 0)?)?.integer()? as usize;
                let places = mem.read(&mem.block_word_arg(control, 1)?)?.integer()? as usize;
                let maximum = if *wide { 10 } else { 5 };
                if !(2..=maximum + 3).contains(&total)
                    || places > maximum
                    || places != 0 && places + 3 > total
                {
                    return Err(invalid((total, places)));
                }
                let value = mem.read(source)?.integer()?;
                let mut digits = format!("{:0width$}", value.abs(), width = places + 1);
                if places != 0 {
                    digits.insert(digits.len() - places, '.');
                }
                if digits.len() + 1 > total {
                    return Err(invalid((value, total)));
                }
                let mut data =
                    format!("{}{:>width$}", sign(value), digits, width = total - 1).into_bytes();
                data.push(0);
                write_bytes(mem, target, &data)
            }
            Operation::Hex {
                source,
                target,
                count,
                encode,
            } => {
                let count = mem.read(count)?.integer()? as usize;
                if count > MAX_STRING {
                    return Err(format!("hex_string_count_range: {count}"));
                }
                if count == 0 {
                    return Ok(());
                }
                let words = read_words(
                    mem,
                    source,
                    if *encode {
                        count.div_ceil(4)
                    } else {
                        count.div_ceil(2)
                    },
                )?;
                if *encode {
                    let hex = b"0123456789ABCDEF";
                    let bytes = (0..count)
                        .map(|n| hex[(words[n / 4] as usize >> (4 * (n % 4))) & 15])
                        .collect::<Vec<_>>();
                    return write_bytes(mem, target, &bytes);
                }
                let mut output = vec![0; count.div_ceil(4)];
                for (index, byte) in words
                    .iter()
                    .flat_map(|&n| (n as u16).to_le_bytes())
                    .take(count)
                    .enumerate()
                {
                    let digit = match byte {
                        b'0'..=b'9' => byte - b'0',
                        b'A'..=b'F' => byte - b'A' + 10,
                        _ => return Err(format!("hex_string_invalid: {byte:x}")),
                    };
                    output[index / 4] |= i64::from(digit) << (4 * (index % 4));
                }
                write_words(mem, target, &output)
            }
        }
    }
}

// Rust parses a decimal through binary64, as Python does before the Ar32 MOV.
fn decimal_real(decimal: &str) -> Result<Scalar> {
    let value = decimal.parse::<f64>().map_err(|_| invalid(decimal))?;
    let rounded = value as f32;
    if !rounded.is_finite() {
        return Err(format!("cpu_real_result_overflow: {decimal}"));
    }
    Ok(Scalar::Float(crate::real::Real32::new(
        if rounded.abs() < f32::MIN_POSITIVE {
            0.0
        } else {
            f64::from(rounded)
        },
    )?))
}

// EVAL truncates the exact decimal input to six significant digits.
fn eval_decimal(data: &[u8]) -> Result<String> {
    if !(1..=24).contains(&data.len()) {
        return Err(invalid(data));
    }
    let compact: String = data
        .iter()
        .copied()
        .filter(|b| *b != b' ')
        .map(char::from)
        .collect();
    let (mantissa, exp) = match compact.split_once(['e', 'E']) {
        Some((m, e)) => {
            let digits = e.trim_start_matches(['+', '-']);
            if digits.is_empty() || digits.len() > 2 || !digits.bytes().all(|b| b.is_ascii_digit())
            {
                return Err(invalid(data));
            }
            (m, e.parse::<i32>().map_err(|_| invalid(data))?)
        }
        None => (compact.as_str(), 0),
    };
    let unsigned = mantissa.strip_prefix(['+', '-']).unwrap_or(mantissa);
    let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    let digits = format!("{whole}{fraction}");
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid(data));
    }
    let significant = digits.trim_start_matches('0');
    if significant.is_empty() {
        return Ok("0".into());
    }
    let kept = &significant[..significant.len().min(6)];
    let power = exp - fraction.len() as i32 + (significant.len() - kept.len()) as i32;
    Ok(format!(
        "{}{kept}e{power}",
        if mantissa.starts_with('-') { "-" } else { "" }
    ))
}

fn format_real(value: f64, mode: i64, total: i64, places: i64) -> Result<Vec<u8>> {
    if !(0..=1).contains(&mode) || !(2..=24).contains(&total) || !(0..=7).contains(&places) {
        return Err(invalid((mode, total, places)));
    }
    if mode == 0 && value.abs() >= 1e16 {
        return Err(invalid(value));
    }
    // 150 decimal places cover the full exact binary32 mantissa. Rounding
    // the resulting decimal digits implements ROUND_HALF_UP even at a tie.
    let text = if mode == 1 {
        format!("{:.150e}", value.abs())
    } else {
        format!("{:.150}", value.abs())
    };
    let (mantissa, exponent) = text.split_once('e').unwrap_or((&text, "0"));
    let mut exponent = exponent.parse::<i32>().unwrap();
    let (whole, fraction) = mantissa.split_once('.').unwrap();
    let places = places as usize;
    let mut scaled = format!("{whole}{}", &fraction[..places])
        .parse::<u128>()
        .unwrap()
        + u128::from(fraction.as_bytes()[places] >= b'5');
    let unit = 10u128.pow(places as u32);
    if mode == 1 && scaled >= 10 * unit {
        scaled /= 10;
        exponent += 1;
    }
    let mut digits = (scaled / unit).to_string();
    if places > 0 {
        digits.push_str(&format!(".{:0places$}", scaled % unit));
    }
    if mode == 1 {
        digits.push_str(&format!("E{exponent:+03}"));
    }
    let width = total as usize - 1;
    if digits.len() > width {
        return Err(invalid((value, total)));
    }
    let mut bytes =
        format!("{}{:>width$}", if value < 0.0 { '-' } else { ' ' }, digits).into_bytes();
    bytes.push(0);
    Ok(bytes)
}

fn sign(value: i64) -> char {
    if value < 0 {
        '-'
    } else {
        ' '
    }
}

fn invalid(detail: impl std::fmt::Debug) -> String {
    format!("cpu_text_conversion_invalid: {detail:?}")
}

fn check_range(value: i64, width: u32, signed: bool) -> Result<()> {
    let limit = 1_i64 << (width - u32::from(signed));
    let minimum = if signed { -limit } else { 0 };
    if (minimum..limit).contains(&value) {
        Ok(())
    } else {
        Err(invalid(value))
    }
}

fn decimal_field(data: &[u8], width: u32, signed: bool) -> Result<(usize, i64)> {
    let (length, decimals) = if width == 16 { (8, 5) } else { (13, 10) };
    let invalid = |reason| format!("decimal_string_invalid: {reason}: {data:?}");
    if !(2..=length).contains(&data.len()) {
        return Err(invalid("length"));
    }
    if data[0] != b' ' && !(signed && data[0] == b'-') {
        return Err(invalid("sign"));
    }
    let mut point = None;
    let mut value = 0i64;
    let mut digit = false;
    for (index, &byte) in data.iter().enumerate().skip(1) {
        match byte {
            b'0'..=b'9' => {
                value = value * 10 + i64::from(byte - b'0');
                digit = true;
            }
            b'.' if point.is_none() => point = Some(index),
            b' ' if value == 0 => {
                if point.is_some() {
                    return Err(format!("decimal_string_unconfirmed: {data:?}"));
                }
            }
            _ => return Err(invalid("character")),
        }
    }
    if !digit {
        return Err(format!("decimal_string_unconfirmed: {data:?}"));
    }
    let places = point.map_or(0, |position| data.len() - 1 - position);
    if places > decimals || point.is_some() && places > data.len() - 3 {
        return Err(invalid("decimal part"));
    }
    if data[0] == b'-' {
        value = -value;
    }
    check_range(value, width, signed).map_err(|_| invalid("range"))?;
    Ok((places, value))
}

pub(super) fn read_words(mem: &Memory, base: &Arg, count: usize) -> Result<Vec<i64>> {
    mem.validate_word_block(base, count as u32)?;
    (0..count as u32)
        .map(|offset| mem.read(&mem.block_word_arg(base, offset)?)?.integer())
        .collect()
}

pub(super) fn write_words(mem: &mut Memory, base: &Arg, values: &[i64]) -> Result<()> {
    mem.validate_word_block(base, values.len() as u32)?;
    let cells = (0..values.len() as u32)
        .map(|offset| mem.block_word_arg(base, offset))
        .collect::<Result<Vec<_>>>()?;
    for (target, &value) in cells.iter().zip(values) {
        mem.write(target, Scalar::Int(value))?;
    }
    Ok(())
}

fn write_bytes(mem: &mut Memory, target: &Arg, value: &[u8]) -> Result<()> {
    let words = value
        .chunks(2)
        .map(|pair| {
            i64::from(u16::from_le_bytes([
                pair[0],
                pair.get(1).copied().unwrap_or(0),
            ]))
        })
        .collect::<Vec<_>>();
    write_words(mem, target, &words)
}
