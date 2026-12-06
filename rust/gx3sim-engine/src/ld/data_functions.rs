//! Numeric FUN instructions in LD: BCD math, extrema, FIFO, dates and random.
use super::bcd::{decode, pack};
use super::numeric_operand::NumericOperand;
use super::text_conversion::write_words;
use super::{Arg, Code, LabelShapes, Memory, Result, Scalar};
use crate::clock::{date_to_seconds, seconds_to_date};
use gx3sim_ir::Instruction;

enum Bcd {
    Root,
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
}

enum Table {
    First,
    Last,
    Push,
    Insert,
    Delete,
}

enum Operation {
    Bcd(Bcd, Arg, Arg),
    Power(NumericOperand, NumericOperand, NumericOperand, bool),
    Extreme {
        max: bool,
        wide: bool,
        source: Arg,
        target: Arg,
        count: Arg,
    },
    Date(Arg, Arg, bool, bool),
    Table(Table, Arg, Arg, Option<Arg>),
    Random(Arg, bool),
}

pub(super) struct DataFunction(Operation);

impl DataFunction {
    pub(super) fn compile(i: &Instruction, types: &[&str], labels: &LabelShapes) -> Result<Self> {
        let pulse = match i.condition.as_str() {
            "a" => "",
            "p" => "P",
            _ => return Err("data function condition".into()),
        };
        let mil = i.operation.as_str();
        let raw = |n: usize| i.operands[n].operand.as_str();
        let arg = |n, write| Arg::for_ld(raw(n), types[n], write, labels);
        let block = |n, write| Arg::word_block(raw(n), "A16", write, labels);
        let named = |name, suffix| i.ld_operation == format!("{name}{pulse}{suffix}");
        let op = match (mil, types) {
            ("BSIN" | "BCOS" | "BTAN" | "BSQRT", ["A16", "A16a"]) if named(mil, "") => {
                let kind = match mil {
                    "BSIN" => Bcd::Sin,
                    "BCOS" => Bcd::Cos,
                    "BTAN" => Bcd::Tan,
                    _ => Bcd::Root,
                };
                Operation::Bcd(kind, arg(0, false)?, block(1, true)?)
            }
            ("BSQRT", ["A32", "A16a"]) if named("BDSQRT", "") => {
                Operation::Bcd(Bcd::Root, arg(0, false)?, block(1, true)?)
            }
            ("BASIN" | "BACOS" | "BATAN", ["A16a", "A16"]) if named(mil, "") => {
                let kind = match mil {
                    "BASIN" => Bcd::Asin,
                    "BACOS" => Bcd::Acos,
                    _ => Bcd::Atan,
                };
                Operation::Bcd(kind, block(0, false)?, arg(1, true)?)
            }
            ("POW", [a, b, c])
                if a == b
                    && a == c
                    && (*a == "Ar64" && named("POWD", "")
                        || *a == "Ar32" && i.ld_operation == "POWP") =>
            {
                let real = |n, write| NumericOperand::compile(raw(n), a, write, labels);
                Operation::Power(
                    real(0, false)?,
                    real(1, false)?,
                    real(2, true)?,
                    *a == "Ar64",
                )
            }
            ("EMAX" | "EMIN", [a, b, "A16"])
                if matches!(*a, "Ar32" | "Ar64") && *b == format!("{a}a") =>
            {
                let wide = *a == "Ar64";
                let name = if wide {
                    format!("ED{}", &mil[1..])
                } else {
                    mil.to_string()
                };
                if !named(&name, "") {
                    return Err("data function mnemonic".into());
                }
                Operation::Extreme {
                    max: mil == "EMAX",
                    wide,
                    source: block(0, false)?,
                    target: block(1, true)?,
                    count: arg(2, false)?,
                }
            }
            ("DATE2SEC", ["A16a", kind]) if matches!(*kind, "A32" | "A32u") => {
                let wide = *kind == "A32u";
                if !named(mil, if wide { "_U" } else { "" }) || wide && pulse != "P" {
                    return Err("date conversion mnemonic".into());
                }
                Operation::Date(block(0, false)?, arg(1, true)?, true, wide)
            }
            ("SEC2DATE", [kind, "A16a"]) if matches!(*kind, "A32" | "A32u") => {
                let wide = *kind == "A32u";
                if !named(mil, if wide { "_U" } else { "" }) {
                    return Err("date conversion mnemonic".into());
                }
                Operation::Date(arg(0, false)?, block(1, true)?, false, wide)
            }
            ("FIFR" | "FPOP" | "FIFW", ["A16", "A16"])
            | ("FINS" | "FDEL", ["A16", "A16", "A16"])
                if named(mil, "") =>
            {
                let kind = match mil {
                    "FIFR" => Table::First,
                    "FPOP" => Table::Last,
                    "FIFW" => Table::Push,
                    "FINS" => Table::Insert,
                    _ => Table::Delete,
                };
                let writes = !matches!(kind, Table::Push | Table::Insert);
                Operation::Table(
                    kind,
                    arg(0, writes)?,
                    block(1, true)?,
                    (types.len() == 3).then(|| arg(2, false)).transpose()?,
                )
            }
            ("SRND" | "RND", ["A16"]) if named(mil, "") => {
                Operation::Random(arg(0, mil == "RND")?, mil == "SRND")
            }
            _ => return Err("unsupported data function signature".into()),
        };
        Ok(Self(op))
    }

    pub(super) fn run(&self, mem: &mut Memory) -> Result<()> {
        match &self.0 {
            Operation::Bcd(op, source, target) => bcd(mem, op, source, target),
            Operation::Power(base, exponent, target, wide) => {
                let base = base.value(mem)?;
                let exponent = exponent.value(mem)?;
                let value = base.powf(exponent);
                if value.is_nan() || base == 0.0 && exponent < 0.0 {
                    return Err(format!("cpu_real_domain: {base} ** {exponent}"));
                }
                if !value.is_finite() || !wide && !(value as f32).is_finite() {
                    return Err(format!("cpu_real_result_overflow: {value}"));
                }
                let tiny = if *wide {
                    f64::MIN_POSITIVE
                } else {
                    f64::from(f32::MIN_POSITIVE)
                };
                let value = if *wide {
                    value
                } else {
                    f64::from(value as f32)
                };
                target.write(mem, if value.abs() < tiny { 0.0 } else { value })
            }
            Operation::Extreme {
                max,
                wide,
                source,
                target,
                count,
            } => {
                let count = mem.read(count)?.integer()? as u32;
                if count == 0 {
                    return Ok(());
                }
                let (stride, code) = if *wide {
                    (4, Code::Real64)
                } else {
                    (2, Code::Real32)
                };
                mem.validate_word_block(source, count * stride)?;
                mem.validate_word_block(target, stride + 2)?;
                let mut best = None;
                let (mut position, mut matches) = (0, 0);
                for index in 0..count {
                    let mut cell = mem.block_word_arg(source, index * stride)?;
                    cell.code = code;
                    let value = if *wide {
                        NumericOperand::Double(cell)
                    } else {
                        NumericOperand::Single(cell)
                    }
                    .value(mem)?;
                    if best.is_none_or(|old| if *max { value > old } else { value < old }) {
                        best = Some(value);
                        position = index + 1;
                        matches = 1;
                    } else if best == Some(value) {
                        matches += 1;
                    }
                }
                let mut result = mem.block_word_arg(target, 0)?;
                result.code = code;
                let output = if *wide {
                    NumericOperand::Double(result)
                } else {
                    NumericOperand::Single(result)
                };
                let index = mem.block_word_arg(target, stride)?;
                let ties = mem.block_word_arg(target, stride + 1)?;
                output.write(mem, best.unwrap())?;
                mem.write(&index, Scalar::Int(i64::from(position)))?;
                mem.write(&ties, Scalar::Int(matches))
            }
            Operation::Date(source, target, to_seconds, wide) => {
                let limit = if *wide { 3_155_759_999 } else { 2_145_916_799 };
                if *to_seconds {
                    mem.validate_word_block(source, 6)?;
                    let mut fields = [0; 6];
                    for (offset, field) in fields.iter_mut().enumerate() {
                        *field = mem
                            .read(&mem.block_word_arg(source, offset as u32)?)?
                            .integer()? as i32;
                    }
                    let seconds = date_to_seconds(fields)
                        .map_err(|_| format!("cpu_date_range: {fields:?}"))?;
                    if i64::from(seconds) > limit {
                        return Err(format!("cpu_date_range: {fields:?}"));
                    }
                    mem.write(target, Scalar::Int(i64::from(seconds)))
                } else {
                    let seconds = mem.read(source)?.integer()?;
                    if !(0..=limit).contains(&seconds) {
                        return Err(format!("cpu_date_range: {seconds}"));
                    }
                    write_words(mem, target, &seconds_to_date(seconds as u64))
                }
            }
            Operation::Table(kind, value, base, position) => {
                table(mem, kind, value, base, position.as_ref())
            }
            Operation::Random(arg, seed) => {
                if *seed {
                    mem.ld_random_seed = Some(mem.read(arg)?.integer()? as u32);
                } else {
                    let previous = u64::from(mem.ld_random_seed.unwrap_or(1));
                    let next = ((1_103_515_245 * previous + 12_345) & 0x7fff_ffff) as u32;
                    mem.write(arg, Scalar::Int(i64::from(next >> 16)))?;
                    mem.ld_random_seed = Some(next);
                }
                Ok(())
            }
        }
    }
}

fn bcd(mem: &mut Memory, kind: &Bcd, source: &Arg, target: &Arg) -> Result<()> {
    let decode_value = |value| decode(value, "cpu_bcd_invalid");
    if matches!(kind, Bcd::Asin | Bcd::Acos | Bcd::Atan) {
        mem.validate_word_block(source, 3)?;
        let read = |offset| {
            decode_value(mem.read(&mem.block_word_arg(source, offset)?)?.integer()? as u64)
        };
        let (sign, whole, fraction) = (read(0)?, read(1)?, read(2)?);
        let magnitude = whole as f64 + fraction as f64 / 10_000.0;
        if sign > 1 || !matches!(kind, Bcd::Atan) && magnitude > 1.0 {
            return Err(format!("cpu_bcd_domain: {magnitude}"));
        }
        let value = if sign == 0 { magnitude } else { -magnitude };
        let degrees = match kind {
            Bcd::Asin => value.asin(),
            Bcd::Acos => value.acos(),
            _ => value.atan(),
        }
        .to_degrees();
        let degrees = if degrees < 0.0 {
            degrees + 360.0
        } else {
            degrees
        };
        return mem.write(target, Scalar::Int(pack(degrees.round() as u64) as i64));
    }
    let number = decode_value(mem.read(source)?.integer()? as u64)?;
    if matches!(kind, Bcd::Root) {
        let scaled = (number * 100_000_000).isqrt();
        return write_words(
            mem,
            target,
            &[pack(scaled / 10_000) as i64, pack(scaled % 10_000) as i64],
        );
    }
    if number > 360 || matches!(kind, Bcd::Tan) && matches!(number, 90 | 270) {
        return Err(format!("cpu_bcd_domain: {number}"));
    }
    let radians = (number as f64).to_radians();
    let result = match kind {
        Bcd::Sin => radians.sin(),
        Bcd::Cos => radians.cos(),
        _ => radians.tan(),
    };
    let scaled = (result.abs() * 10_000.0).round() as u64;
    write_words(
        mem,
        target,
        &[
            i64::from(result < 0.0 && scaled != 0),
            pack(scaled / 10_000) as i64,
            pack(scaled % 10_000) as i64,
        ],
    )
}

fn table(
    mem: &mut Memory,
    kind: &Table,
    arg: &Arg,
    base: &Arg,
    position: Option<&Arg>,
) -> Result<()> {
    let header = mem.block_word_arg(base, 0)?;
    let count = mem.read(&header)?.integer()?;
    let insert = matches!(kind, Table::Push | Table::Insert);
    let size = count + if insert { 1 } else { -1 };
    if !(0..=65535).contains(&size) {
        return Err(format!("cpu_table_count: {count}"));
    }
    let position = match position {
        Some(arg) => mem.read(arg)?.integer()?,
        None if insert => size,
        None if matches!(kind, Table::First) => 1,
        _ => count,
    };
    if !(1..=count.max(size)).contains(&position) {
        return Err(format!("cpu_table_position: {position}"));
    }
    mem.validate_word_block(base, count.max(size) as u32 + 1)?;
    let cells = (position as u32..=count.max(size) as u32)
        .map(|offset| mem.block_word_arg(base, offset))
        .collect::<Result<Vec<_>>>()?;
    let read = |index| mem.read(index)?.integer();
    let data = if insert {
        std::iter::once(mem.read(arg)?.integer()?)
            .chain(
                cells[..cells.len() - 1]
                    .iter()
                    .map(read)
                    .collect::<Result<Vec<_>>>()?,
            )
            .collect::<Vec<_>>()
    } else {
        let removed = mem.read(&cells[0])?.integer()?;
        let data = cells[1..]
            .iter()
            .map(read)
            .chain([Ok(0)])
            .collect::<Result<Vec<_>>>()?;
        mem.write(arg, Scalar::Int(removed))?;
        data
    };
    for (target, value) in cells.iter().zip(data) {
        mem.write(target, Scalar::Int(value))?;
    }
    mem.write(&header, Scalar::Int(size))
}
