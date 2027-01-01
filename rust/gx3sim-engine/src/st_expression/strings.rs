//! Byte-oriented IEC string operations over saved ST call frames.
use super::*;
use crate::memory::{text_head, TextHead};
#[cfg(test)]
use crate::memory::{LabelValue, Memory};

pub(super) fn literal(raw: &str) -> Result<Vec<u8>> {
    let mut rest = raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\''))
        .filter(|s| !s.contains(['\'', '\0']))
        .ok_or("invalid ST STRING literal")?;
    let mut bytes = Vec::new();
    while let Some((text, escape)) = rest.split_once('$') {
        bytes.extend(crate::plc_string::encode_cp932(text)?);
        let byte = escape.get(..2)
            .filter(|hex| hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .and_then(|hex| u8::from_str_radix(hex, 16).ok())
            .filter(|&byte| byte != 0)
            .ok_or("unsupported ST STRING byte escape")?;
        bytes.push(byte);
        rest = &escape[2..];
    }
    bytes.extend(crate::plc_string::encode_cp932(rest)?);
    Ok(bytes)
}

#[cfg(test)]
#[test]
fn gx_works_byte_escapes_preserve_ascii_delimiters() {
    assert_eq!(literal("' !$22#$24%&$27'").unwrap(), b" !\"#$%&'");
    assert!(literal("'$00'").is_err());
    assert!(literal("'$Q1'").is_err());
}

pub(crate) enum Op {
    Len,
    Parse(ParseAs),
    Format(FormatAs),
    Left,
    Right,
    Mid,
    Concat,
    Insert,
    Delete,
    Replace,
    Find,
}

pub(crate) enum ParseAs {
    Bool,
    Word,
    Dword,
    Int,
    Dint,
    Time,
    Real,
    Bcd(bool),
}
pub(crate) enum FormatAs {
    Bool,
    Word,
    Dword,
    Int,
    Dint,
    Time,
    Real,
    Bcd(bool),
}
/// The input types and the result type of the forms registered under `name`.
pub(super) fn forms(name: &str, code: &str) -> Vec<(Vec<&'static str>, &'static str)> {
    [false, true]
        .into_iter()
        .filter_map(|wide| Op::with_width(name, code, wide))
        .flat_map(|op| {
            // `compile` takes STRING wherever the signature says WSTRING.
            let (result, inputs) = op.signature();
            ["Awa", "Ass"].map(|text| {
                let read = |code| if code == "Awa" { text } else { code };
                (inputs.iter().map(|(_, code)| read(code)).collect(), read(result))
            })
        })
        .collect()
}

impl Op {
    pub(super) fn named(name: &str, code: &str, args: &[StArgumentBinding]) -> Option<Self> {
        let first = args.first().and_then(|arg| arg.move_types.first());
        Self::with_width(name, code, first.is_some_and(|code| code == "A32"))
    }

    fn with_width(name: &str, code: &str, wide_input: bool) -> Option<Self> {
        Some(match name {
            "STRING_TO_BOOL" => Self::Parse(ParseAs::Bool),
            "STRING_TO_INT" => Self::Parse(ParseAs::Int),
            "STRING_TO_DINT" => Self::Parse(ParseAs::Dint),
            "STRING_TO_WORD" => Self::Parse(ParseAs::Word),
            "STRING_TO_DWORD" => Self::Parse(ParseAs::Dword),
            "STRING_TO_TIME" => Self::Parse(ParseAs::Time),
            "STRING_TO_REAL" => Self::Parse(ParseAs::Real),
            "STRING_TO_BCD" => Self::Parse(ParseAs::Bcd(code == "A32")),
            "BOOL_TO_STRING" => Self::Format(FormatAs::Bool),
            "WORD_TO_STRING" => Self::Format(FormatAs::Word),
            "DWORD_TO_STRING" => Self::Format(FormatAs::Dword),
            "INT_TO_STRING" => Self::Format(FormatAs::Int),
            "DINT_TO_STRING" => Self::Format(FormatAs::Dint),
            "TIME_TO_STRING" => Self::Format(FormatAs::Time),
            "REAL_TO_STRING" => Self::Format(FormatAs::Real),
            "BCD_TO_STRING" => Self::Format(FormatAs::Bcd(wide_input)),
            "LEN" => Self::Len,
            "LEFT" => Self::Left,
            "RIGHT" => Self::Right,
            "MID" => Self::Mid,
            "CONCAT" => Self::Concat,
            "INSERT" => Self::Insert,
            "DELETE" => Self::Delete,
            "REPLACE" => Self::Replace,
            "FIND" => Self::Find,
            _ => return None,
        })
    }

    fn signature(&self) -> (&'static str, &'static [(&'static str, &'static str)]) {
        match self {
            Self::Parse(as_type) => (
                match as_type {
                    ParseAs::Bool => "Abl",
                    ParseAs::Word | ParseAs::Int | ParseAs::Bcd(false) => "A16",
                    ParseAs::Real => "Ar32",
                    _ => "A32",
                },
                &[("IN", "Ass")],
            ),
            Self::Format(as_type) => (
                "Ass",
                match as_type {
                    FormatAs::Bool => &[("IN", "Abl")],
                    FormatAs::Int | FormatAs::Word | FormatAs::Bcd(false) => &[("IN", "A16")],
                    FormatAs::Real => &[("IN", "Ar32")],
                    _ => &[("IN", "A32")],
                },
            ),
            Self::Len => ("A16", &[("IN", "Awa")]),
            Self::Find => ("A16", &[("IN1", "Awa"), ("IN2", "Awa")]),
            Self::Left | Self::Right => ("Awa", &[("IN", "Awa"), ("L", "A16")]),
            Self::Mid | Self::Delete => ("Awa", &[("IN", "Awa"), ("L", "A16"), ("P", "A16")]),
            Self::Concat => ("Awa", &[("IN1", "Awa"), ("IN2", "Awa")]),
            Self::Insert => ("Awa", &[("IN1", "Awa"), ("IN2", "Awa"), ("P", "A16")]),
            Self::Replace => (
                "Awa",
                &[("IN1", "Awa"), ("IN2", "Awa"), ("L", "A16"), ("P", "A16")],
            ),
        }
    }

    pub(super) fn compile(
        self,
        code: &str,
        call: &StCallBinding,
        args: &[StNode],
        bindings: &mut Bindings<'_>,
        calls: &mut Calls<'_>,
        scope: &Compiler<'_>,
    ) -> Result<Expression> {
        let offset = call.arguments.len() - args.len();
        let (out, formals) = self.signature();
        let out = if out == "Awa" && code == "Ass" { "Ass" } else { out };
        if call.callee_origin != "external"
            || !(code == out || out == "A32" && code == "A32s"
                || out == "A16" && code == "A16s" && (matches!(self, Self::Len | Self::Find) || call.callee == "STRING_TO_INT"))
            || call.result_types[0] != [out, out]
            || args.len() != formals.len()
        {
            return Err(format!("invalid ST string call signature: {} as {code}, result {:?}", call.callee, call.result_types));
        }
        let mut inputs = Vec::with_capacity(args.len());
        let mut previous = if offset == 0 {
            call.frame_start
        } else {
            call.arguments[0].move_position
        };
        for (i, ((syntax, arg), &(formal, ty))) in args
            .iter()
            .zip(&call.arguments[offset..])
            .zip(formals)
            .enumerate()
        {
            let row = i as i64 + 1;
            let ty = if ty == "Awa" && arg.move_types.as_slice() == ["Ass", "Ass"] { "Ass" } else { ty };
            let [input] = syntax.children.as_slice() else {
                return Err("invalid ST string argument".into());
            };
            if arg.index != (i + offset) as i64
                || arg.formal_row != row
                || call.formal_rows[i + offset] != row
                || arg.formal_name != formal
                || arg.formal_class != "VAR_INPUT"
                || arg.direction != "input"
                || syntax.kind != "argument"
                || syntax.kind != arg.kind
                || (syntax.start, syntax.end) != (arg.start, arg.end)
                || arg.move_types != [ty, ty]
                || !(previous < arg.move_position && arg.move_position < call.funcall_position)
            {
                return Err("invalid ST string argument binding".into());
            }
            previous = arg.move_position;
            inputs.push(Expression::call_input(
                input, ty, arg, bindings, calls, scope,
            )?);
        }
        Ok(Expression::StringCall(self, inputs).with_sign(code))
    }

    pub(super) fn number(&self, args: &[Expression], mem: &mut impl StMemory) -> Result<Scalar> {
        if let Self::Parse(kind @ (ParseAs::Int | ParseAs::Dint)) = self {
            return Ok(Scalar::Int(signed_digits(&args[0].text_head(mem)?, matches!(kind, ParseAs::Dint))?));
        }
        let data = args[0].text(mem)?;
        if let Self::Parse(kind) = self {
            return kind.convert(&data);
        }
        let n = match self {
            Self::Len => data.len(),
            Self::Find => {
                let needle = args[1].text(mem)?;
                if needle.is_empty() || data.is_empty() {
                    return Err("string_empty: FIND".into());
                }
                data.windows(needle.len())
                    .position(|w| w == needle)
                    .map_or(0, |i| i + 1)
            }
            _ => return Err("type_mismatch: expected scalar string result".into()),
        };
        Ok(Scalar::Int(n as i64))
    }

    pub(super) fn text(&self, args: &[Expression], mem: &mut impl StMemory) -> Result<Vec<u8>> {
        if let Self::Format(kind) = self {
            return kind.convert(args[0].read(mem)?);
        }
        const LIMIT: usize = 255;
        let source = args[0].text(mem)?;
        let count = |v: i64, max: usize| -> Result<usize> {
            usize::try_from(v)
                .ok()
                .filter(|&n| n <= max)
                .ok_or_else(|| format!("string_count_range: {v}"))
        };
        let offset = |v: i64| -> Result<usize> {
            if v < 1 || v > source.len().min(LIMIT) as i64 {
                return Err(format!("string_position_range: {v}"));
            }
            Ok(v as usize - 1)
        };
        match self {
            Self::Left | Self::Right => {
                let n = args[1].read(mem)?.integer()? as i16 as i64;
                if source.is_empty() {
                    return Err("string_empty".into());
                }
                let n = count(n, source.len().min(LIMIT))?;
                Ok(if matches!(self, Self::Left) {
                    source[..n].to_vec()
                } else {
                    source[source.len() - n..].to_vec()
                })
            }
            Self::Mid | Self::Delete => {
                let n = args[1].read(mem)?.integer()? as i16 as i64;
                let p = args[2].read(mem)?.integer()? as i16 as i64;
                if matches!(self, Self::Delete) && source.len() > LIMIT {
                    return Err("string_too_long: DELETE".into());
                }
                let p = offset(p)?;
                if matches!(self, Self::Mid) {
                    let n = count(n, (source.len() - p).min(LIMIT))?;
                    Ok(source[p..p + n].to_vec())
                } else {
                    let n = count(n, source.len())?;
                    Ok([&source[..p], &source[(p + n).min(source.len())..]].concat())
                }
            }
            Self::Concat | Self::Insert | Self::Replace => {
                let other = args[1].text(mem)?;
                if matches!(self, Self::Replace) {
                    let n = args[2].read(mem)?.integer()? as i16 as i64;
                    let p = args[3].read(mem)?.integer()? as i16 as i64;
                    if source.len() > LIMIT || other.len() > LIMIT {
                        return Err("string_too_long: REPLACE".into());
                    }
                    let p = offset(p)?;
                    let n = count(n, other.len())?;
                    let value =
                        [&source[..p], &other, &source[(p + n).min(source.len())..]].concat();
                    if value.len() > LIMIT {
                        return Err("string_too_long: REPLACE".into());
                    }
                    Ok(value)
                } else {
                    let position = if matches!(self, Self::Insert) {
                        Some(args[2].read(mem)?.integer()? as i16 as i64)
                    } else {
                        None
                    };
                    if position.is_some() && (source.is_empty() || other.is_empty()) {
                        return Err("string_empty".into());
                    }
                    let p = position.map(offset).transpose()?.unwrap_or(source.len());
                    let mut result = [&source[..p], &other, &source[p..]].concat();
                    result.truncate(LIMIT);
                    Ok(result)
                }
            }
            _ => Err("type_mismatch: expected byte string".into()),
        }
    }
}

impl Expression {
    pub(crate) fn wide(&self, mem: &mut impl StMemory) -> Result<Vec<u16>> {
        match self {
            Self::WideLiteral(value) => Ok(value.clone()),
            Self::Address(Address::WideRow(row)) => mem.load_wide(*row),
            _ => Err("type_mismatch: expected ST WSTRING".into()),
        }
    }

    pub(crate) fn store_text(
        &self,
        target: &Address,
        mem: &mut impl StMemory,
        capacity: usize,
    ) -> Result<()> {
        if let Self::Ordered(steps, value) = self {
            crate::st::order::run(steps, mem)?;
            return value.store_text(target, mem, capacity);
        }
        if let Self::Address(source) = self {
            return mem.copy_text(source, target, capacity);
        }
        if let Self::Enabled {
            name,
            enable,
            eno,
            call,
            gated,
        } = self
        {
            if enable.read(mem)?.bit()? {
                let value = call.text(mem)?;
                mem.store(eno, Scalar::Bool(true))?;
                mem.write_text(target, value, capacity)
            } else {
                mem.store(eno, Scalar::Bool(false))?;
                if *gated {
                    return Ok(());
                }
                mem.store_transfer(
                    target,
                    TransferValue::Unknown(UnwrittenValue::whole(format!("{name} EN is FALSE"))),
                )
            }
        } else {
            let value = self.text(mem)?;
            mem.write_text(target, value, capacity)
        }
    }
    /// The memory that a STRING input starts with.
    fn text_head(&self, mem: &mut impl StMemory) -> Result<TextHead> {
        match self {
            // The CPU reads 0 behind a constant, whatever the call before it read.
            Self::StringLiteral(bytes) => Ok(text_head(bytes, Some(0))),
            Self::Ordered(steps, value) => {
                crate::st::order::run(steps, mem)?;
                value.text_head(mem)
            }
            Self::Address(address) => mem.load_text_head(address),
            // The result of a call lies in a temporary of the program.
            _ => Ok(text_head(&self.text(mem)?, None)),
        }
    }

    pub(crate) fn text(&self, mem: &mut impl StMemory) -> Result<Vec<u8>> {
        match self {
            Self::StringLiteral(bytes) => Ok(bytes.clone()),
            Self::Ordered(steps, value) => {
                crate::st::order::run(steps, mem)?;
                value.text(mem)
            }
            Self::Slot(slot) => slot.text(),
            Self::Address(address) => mem.load_text(address),
            Self::Project(call) => call.text(mem),
            Self::Enabled {
                name,
                enable,
                eno,
                call,
                ..
            } => {
                let enabled = enable.read(mem)?.bit()?;
                if enabled {
                    let value = call.text(mem)?;
                    mem.store(eno, Scalar::Bool(true))?;
                    Ok(value)
                } else {
                    mem.store(eno, Scalar::Bool(false))?;
                    Err(format!("indeterminate_value_used: {name} EN is FALSE"))
                }
            }
            Self::WordString(base) => {
                let memory = mem.shared_memory()?;
                let mut result = Vec::new();
                for offset in 0..=16383 / 2 {
                    let word = memory.read(&base.word_at(offset)?)?.integer()? as u16;
                    for byte in word.to_le_bytes() {
                        if byte == 0 {
                            return Ok(result);
                        }
                        result.push(byte);
                    }
                }
                Err("string_too_long".into())
            }
            Self::StringCall(op, args) => op.text(args, mem),
            _ => Err("type_mismatch: expected byte string".into()),
        }
    }
}

impl FormatAs {
    fn convert(&self, value: Scalar) -> Result<Vec<u8>> {
        let result = match self {
            Self::Bool => {
                if value.bit()? {
                    "1".into()
                } else {
                    "0".into()
                }
            }
            Self::Word => format!("{:04X}", value.integer()?),
            Self::Dword => format!("{:08X}", value.integer()?),
            // Right-aligned, with spaces and not zeros in front.
            Self::Bcd(wide) => {
                let result = format!("{:X}", value.integer()?);
                if !result.bytes().all(|c| c.is_ascii_digit()) {
                    return Err(format!("bcd_digit_invalid: {result}H"));
                }
                format!("{result:>width$}", width = if *wide { 8 } else { 4 })
            }
            Self::Int | Self::Dint | Self::Time => {
                let raw = value.integer()?;
                let (n, width) = if matches!(self, Self::Int) {
                    (i64::from(raw as i16), 5)
                } else {
                    (i64::from(raw as i32), 10)
                };
                format!("{}{m:>width$}", if n < 0 { "-" } else { " " }, m = n.abs())
            }
            Self::Real => {
                let n = value.real()?.as_f64() as f32;
                if !n.is_finite() || n.to_bits() == (-0.0f32).to_bits() || n.is_subnormal() {
                    return Err(format!("real_operand_invalid: {n}"));
                }
                // The seventh significant decimal digit selects half-up rounding.
                // 150 fractional places exactly cover every binary32 magnitude.
                let exact = format!("{:.150e}", n.abs());
                let (mantissa, exponent) = exact.split_once('e').unwrap();
                let mut exponent: i32 = exponent.parse().unwrap();
                let digits: Vec<_> = mantissa
                    .bytes()
                    .filter(u8::is_ascii_digit)
                    .take(7)
                    .collect();
                let mut six = digits[..6]
                    .iter()
                    .fold(0u32, |n, c| n * 10 + u32::from(c - b'0'));
                six += u32::from(digits[6] >= b'5');
                if six == 1_000_000 {
                    six = 100_000;
                    exponent += 1
                }
                format!(
                    "{} {}.{:05}E{:+03}",
                    if n < 0.0 { "-" } else { " " },
                    six / 100_000,
                    six % 100_000,
                    exponent
                )
            }
        };
        Ok(result.into_bytes())
    }
}

// Return the decimal digits and the number of digits before the point.
// An optional decimal exponent applies to that count.
fn decimal_parts(s: &str) -> Option<(bool, String, usize, Option<&str>)> {
    let negative = s.starts_with('-');
    let unsigned = s.strip_prefix(['+', '-']).unwrap_or(s);
    let (mantissa, exponent) = match unsigned.split_once(['E', 'e']) {
        Some((m, e)) => {
            let digits = e.strip_prefix(['+', '-']).unwrap_or(e);
            if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            (m, Some(e))
        }
        None => (unsigned, None),
    };
    let (before, after) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = format!("{before}{after}");
    if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some((negative, digits, before.len(), exponent))
}

/// STRING_TO_INT and STRING_TO_DINT. The CPU goes by the place and not by the end of the text: the first byte is the
/// sign, and each of the next 5 or 10 is a digit, where a space and NUL are 0. So '12' is 20000, and what lies behind
/// the NUL counts too. It stops with 3401H at another byte in the place of a digit, and at a value out of range.
fn signed_digits(head: &TextHead, wide: bool) -> Result<i64> {
    let digits = &head[1..if wide { 11 } else { 6 }];
    if digits.iter().flatten().any(|byte| !matches!(byte, 0 | b' ' | b'0'..=b'9')) {
        return Err(format!("numeric_string_invalid: {:?}", head.map(|byte| byte.unwrap_or(0))));
    }
    let n = digits.iter().try_fold(0, |n, byte| Some(n * 10 + i64::from((*byte)?.saturating_sub(b'0'))));
    let (Some(n), Some(sign)) = (n, head[0]) else {
        return Err("indeterminate_value_used: the bytes behind the NUL of a short STRING".into());
    };
    let n = if sign == b'-' { -n } else { n };
    let result = if wide {
        i32::try_from(n).map(|n| i64::from(n as u32))
    } else {
        i16::try_from(n).map(|n| i64::from(n as u16))
    };
    result.map_err(|_| format!("conversion_out_of_range: {n}"))
}

impl ParseAs {
    fn convert(&self, bytes: &[u8]) -> Result<Scalar> {
        let invalid = || format!("numeric_string_invalid: {bytes:?}");
        let s = std::str::from_utf8(bytes).unwrap_or("");
        let integer = match self {
            Self::Bool => {
                let compact = s.replace(' ', "");
                return Ok(Scalar::Bool(decimal_parts(&compact).is_some_and(
                    |(_, digits, _, _)| digits.bytes().any(|c| c != b'0'),
                )));
            }
            Self::Real => {
                let compact = s.replace(' ', "");
                let (negative, digits, before, exponent) =
                    decimal_parts(&compact).ok_or_else(invalid)?;
                if !(1..=24).contains(&s.len()) {
                    return Err(invalid());
                }
                let exponent = if let Some(exponent) = exponent {
                    let significant = exponent
                        .trim_start_matches(['+', '-'])
                        .trim_start_matches('0');
                    if significant.len() > 2 {
                        return Err(invalid());
                    }
                    let e = if significant.is_empty() {
                        0
                    } else {
                        significant.parse::<i32>().map_err(|_| invalid())?
                    };
                    if exponent.starts_with('-') {
                        -e
                    } else {
                        e
                    }
                } else {
                    0
                };
                let trimmed = digits.trim_start_matches('0');
                if trimmed.is_empty() {
                    return Ok(Scalar::Float(Real32::new(0.0)?));
                }
                let first = digits.len() - trimmed.len();
                let keep = trimmed.len().min(6);
                let scale = exponent + before as i32 - first as i32 - keep as i32;
                let text = format!(
                    "{}{}e{scale}",
                    if negative { "-" } else { "" },
                    &trimmed[..keep]
                );
                let n = text.parse::<f64>().map_err(|_| invalid())?;
                let n = if n.abs() < f64::from(f32::MIN_POSITIVE) {
                    0.0
                } else {
                    n
                };
                return Ok(Scalar::Float(Real32::new(n)?));
            }
            Self::Word | Self::Dword => {
                let limit = if matches!(self, Self::Word) { 4 } else { 8 };
                if s.is_empty()
                    || s.len() > limit
                    || !s
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
                {
                    return Err(invalid());
                }
                i64::from_str_radix(s, 16).map_err(|_| invalid())?
            }
            Self::Bcd(wide) => {
                if !bytes.iter().all(|b| b.is_ascii_digit() || *b == b' ') {
                    return Err(invalid());
                }
                let width = if *wide { 8 } else { 4 };
                bytes
                    .iter()
                    .copied()
                    .chain(std::iter::repeat(b'0'))
                    .take(width)
                    .filter(|&b| b != b' ')
                    .fold(0, |n, b| (n << 4) + i64::from(b - b'0'))
            }
            Self::Int | Self::Dint => return Err("STRING_TO_INT and STRING_TO_DINT read the memory of the text".into()),
            Self::Time => {
                let digits = s.replace(' ', "");
                let unsigned = digits.strip_prefix('-').unwrap_or(&digits);
                if s.len() > 11
                    || unsigned.is_empty()
                    || !unsigned.bytes().all(|b| b.is_ascii_digit())
                {
                    return Err(invalid());
                }
                let n = digits.parse::<i64>().map_err(|_| invalid())?;
                i32::try_from(n).map(|n| i64::from(n as u32)).map_err(|_| format!("conversion_out_of_range: {n}"))?
            }
        };
        Ok(Scalar::Int(integer))
    }
}

/// The values are those of the CPU simulator of GX Works3.
#[cfg(test)]
#[test]
fn string_conversions_keep_the_widths_of_the_cpu() {
    assert_eq!(FormatAs::Word.convert(Scalar::Int(0xAF)).unwrap(), b"00AF");
    assert_eq!(FormatAs::Dword.convert(Scalar::Int(0x12_ABCD)).unwrap(), b"0012ABCD");
}

/// The values are those of the CPU simulator of GX Works3 1.130.
#[cfg(test)]
#[test]
fn a_number_is_read_by_the_places_of_its_digits() {
    let int = |text: &str| signed_digits(&text_head(text.as_bytes(), Some(0)), false).map(|n| n as u16 as i16);
    for (text, value) in [
        ("   123", 123), ("-   45", -45), ("12", 20000), ("-3", -30000), ("1", 0), ("123", 23000), ("1234", 23400),
        ("12345", 23450), ("", 0), ("123456", 23456), ("+00012", 12), ("12 456", 20456), ("   1 2", 102),
        ("-  1 2", -102), (" 32767", 32767), ("-32768", -32768), (" 1234567", 12345), ("A00012", 12),
    ] {
        assert_eq!(int(text), Ok(value), "{text:?}");
    }
    for refused in ["   12A", "     -"] {
        assert!(int(refused).unwrap_err().starts_with("numeric_string_invalid"), "{refused:?}");
    }
    assert_eq!(int(" 32768"), Err("conversion_out_of_range: 32768".into()));
    let dint = |text: &str| signed_digits(&text_head(text.as_bytes(), Some(0)), true);
    assert_eq!(dint("12"), Ok(2_000_000_000));
    assert_eq!(dint("         -5").map_err(|e| e.starts_with("numeric_string_invalid")), Err(true));
    assert_eq!(dint("-         5"), Ok(i64::from(-5i32 as u32)));
    assert!(dint("123").unwrap_err().starts_with("conversion_out_of_range"));
    // Without the bytes behind the NUL there is no value, unless the CPU does not read them.
    assert!(signed_digits(&text_head(b"12", None), false).unwrap_err().starts_with("indeterminate_value_used"));
    assert_eq!(signed_digits(&text_head(b" 1234", None), false), Ok(12340));
}

/// The digest of a state shows the texts only, as that of the Python version does. The checkpoint still holds what
/// lies behind them, and the next conversion reads it.
#[cfg(test)]
#[test]
fn a_restored_state_gives_the_same_number() {
    use crate::{memory::Arg, Engine};
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/relay.json");
    let mut doc = gx3sim_ir::read_ir(fixture).unwrap();
    doc.short_strings = Some(Default::default());
    let text = Arg::parse("l{id=_lid/91/1}", "Ass", true).unwrap();
    let states = [(&["12"][..], 20000), (&["   555", "12"], 20055)].map(|(writes, number)| {
        let mut cpu = Engine::new(&doc).unwrap();
        cpu.scan().unwrap();
        for value in writes {
            cpu.state.memory.write_text_with_limit(&text, (*value).into(), 32).unwrap();
        }
        let restored = Engine::import_end(&doc, &cpu.export_end().unwrap()).unwrap();
        for cpu in [&cpu, &restored] {
            assert_eq!(signed_digits(&cpu.state.memory.read_text_head(&text).unwrap(), false), Ok(number));
        }
        cpu.state.memory.digest()
    });
    assert_eq!(states[0], states[1]);
}

/// `D0 := <callee>(In1, In2) <operator> <number>;` as the reader makes it, or `M0 := ...` for a comparison. The inputs are
/// of STRING or TIME.
#[cfg(test)]
fn calculated(callee: &str, inputs: &[LabelValue], (operator, operation): (&str, &str), number: &str) -> Result<i64> {
    use crate::{memory::Arg, st::StProgram};
    use serde_json::json;
    let (stored, signed) = if callee == "STRING_TO_INT" { ("A16", "A16s") } else { ("A32", "A32s") };
    let (target, result) = if matches!(operator, "<" | ">=") { ("M0", "Abl") } else { ("D0", signed) };
    let (ty, declared) = if matches!(inputs[0], LabelValue::Bytes(_)) { ("Ass", 9) } else { ("A32", 5) };
    let names = (1..=inputs.len()).map(|row| format!("In{row}")).collect::<Vec<_>>();
    let source = format!("{target} := {callee}({}) {operator} {number};", names.join(", "));
    let (open, end) = (6 + callee.len(), source.len() - 1);
    let (close, constant) = (open + 5 * names.len(), end - number.len());
    // Each name has 3 characters, and ", " or ")" follows it.
    let places = (0..names.len()).map(|index| (open + 1 + 5 * index, open + 4 + 5 * index)).collect::<Vec<_>>();
    let node = |kind: &str, start: usize, end: usize, value: &str, children: serde_json::Value| {
        json!({"kind": kind, "start": start, "end": end, "value": value, "children": children})
    };
    let mut children = vec![node("name", 6, open, callee, json!([]))];
    children.extend(names.iter().zip(&places).map(|(name, &(start, end))| {
        node("argument", start, end, "", json!([node("name", start, end, name, json!([]))]))
    }));
    let call = node("call", 6, close, "", json!(children));
    let value = node("binary", 6, end, operator, json!([call, node("number", constant, end, number, json!([]))]));
    let operators = json!({"status": "bound", "construct_operations": [], "constructs": [],
        "assignments": [{"start": 0, "end": end, "condition_load": false, "operand_types": [signed, signed, result],
            "operation": operation, "position": 9, "reason": "", "source_kind": "", "status": "fused"}],
        "operators": [{"arity": 2, "start": 6, "end": end, "operand_kinds": ["temporary", "constant"],
            "operand_types": [signed, signed, result], "operation": operation, "operator": operator,
            "position": 9, "reason": "", "result": "assignment_target", "status": "bound"}],
        "control": {"accumulator": {"conditional": [], "end_instructions": 1, "instructions": 10, "status": "on"},
            "conditions": [], "status": "bound", "transfers": []}});
    let arguments = places.iter().enumerate().map(|(index, (start, end))| {
        json!({"index": index, "kind": "argument", "formal_name_written": "", "start": start, "end": end,
            "direction": "input", "formal_row": index + 1, "formal_class": "VAR_INPUT",
            "formal_name": if inputs.len() == 1 { "IN".into() } else { format!("IN{}", index + 1) },
            "move_position": 4 + index, "actual_operand": format!("_lid/G/{}", index + 1), "actual_source": [],
            "move_types": [ty, ty]})
    }).collect::<Vec<_>>();
    let calls = json!({"status": "bound", "implicit_calls": [], "implicit_frames": [], "temporaries": null, "calls": [{
        "start": 6, "end": close, "callee": callee, "status": "bound", "reason": "", "callee_table": "F",
        "frame_start": 3, "funcall_position": 6, "frame_end": 8, "result_reads": [[7, "tl{id=_iid/1}"]],
        "formal_rows": (1..=inputs.len()).collect::<Vec<_>>(), "result_uses": [[9, operation, 6, end]], "result_types": [[stored, stored]],
        "callee_pou": "77", "callee_origin": "external", "eno_reads": [], "eno_types": [],
        "arguments": arguments}]});
    let labels = places.iter().enumerate().map(|(index, (start, end))| json!([start, end, format!("_lid/G/{}", index + 1)]))
        .collect::<Vec<_>>();
    let body = json!({
        "name": "text", "table": "P", "version": gx3sim_ir::st::BODY_VERSION,
        "models": {"call": "st-calls-provisional-1", "constant": "st-constants-provisional-1",
            "control": "st-control-provisional-1", "empty": "st-empty-provisional-1",
            "function": "st-user-functions-provisional-1", "operator": "st-operators-provisional-1"},
        "statements": [node("assign", 0, end, ":=", json!([node("name", 0, 2, target, json!([])), value]))],
        "operators": operators, "calls": calls,
        "labels": labels, "members": [], "devices": [[0, 2, target]], "shapes": {},
        "string_limits": {"_lid/G/1": 32}, "lines": [0], "source": source
    });
    let labels = serde_json::from_value(json!({"declarations": {"_lid/G/1": [declared, []], "_lid/G/2": [declared, []]}, "fb_tables": [], "member_locations": [], "member_at": []})).unwrap();
    let program = StProgram::compile_function(&serde_json::from_value(body).unwrap(), &labels, &[], &[], None)?;
    let mut memory = Memory::default();
    for (index, input) in inputs.iter().enumerate() {
        let label = Arg::parse(&format!("_lid/G/{}", index + 1), ty, true).unwrap();
        match input {
            LabelValue::Bytes(text) => memory.write_text_with_limit(&label, text.clone(), 32)?,
            LabelValue::Scalar(number) => memory.write(&label, *number)?,
            _ => unreachable!(),
        }
    }
    program.run(&mut memory, &mut [])?;
    Ok(match memory.read(&Arg::parse(target, result, true).unwrap())? {
        Scalar::Bool(on) => i64::from(on),
        number => number.integer()?,
    })
}

#[cfg(test)]
#[test]
fn an_operation_reads_the_number_with_its_sign() {
    let (add, modulo) = (("+", "StAddOp"), ("MOD", "StModOp"));
    let (less, not_less) = (("<", "StLtOp"), (">=", "StGeOp"));
    let text = |text: &str| [LabelValue::Bytes(text.into())];
    let (int, dint) = (text("-    5"), text("-         5"));
    assert_eq!(calculated("STRING_TO_INT", &int, add, "1"), Ok(-4));
    assert_eq!(calculated("STRING_TO_INT", &int, modulo, "3"), Ok(-2));
    assert_eq!(calculated("STRING_TO_INT", &int, less, "0"), Ok(1));
    assert_eq!(calculated("STRING_TO_DINT", &dint, add, "1"), Ok(-4));
    assert_eq!(calculated("STRING_TO_DINT", &dint, modulo, "3"), Ok(-2));
    assert_eq!(calculated("STRING_TO_DINT", &dint, not_less, "0"), Ok(0));
    // The CPU simulator of GX Works3 shows -25536 for the double of 20000.
    assert_eq!(calculated("STRING_TO_INT", &text(" 20000"), ("*", "StMulOp"), "2"), Ok(-25536));
    // T#-5ms, and T#5ms - T#10ms.
    let time = |ms: i32| LabelValue::Scalar(Scalar::Int(i64::from(ms as u32)));
    assert_eq!(calculated("TIME_TO_DINT", &[time(-5)], add, "1"), Ok(-4));
    assert_eq!(calculated("TIME_TO_DINT", &[time(-5)], modulo, "3"), Ok(-2));
    assert_eq!(calculated("TIME_TO_DINT", &[time(-5)], less, "0"), Ok(1));
    assert_eq!(calculated("SUB_TIME", &[time(5), time(10)], modulo, "3"), Ok(-2));
    assert_eq!(calculated("SUB_TIME", &[time(5), time(10)], less, "0"), Ok(1));
}
