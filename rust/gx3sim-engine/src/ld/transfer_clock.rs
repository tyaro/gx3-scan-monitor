//! Bit packing, segment encoding, and wall-clock arithmetic LD operations.
use super::{Arg, LabelShapes, Memory, Result, Scalar};
use gx3sim_ir::Instruction;

const DAY_SECONDS: i64 = 86_400;
const MAX_WORDS: u32 = 1 << 20;
const SEGMENTS: [i64; 16] = [
    0x3f, 0x06, 0x5b, 0x4f, 0x66, 0x6d, 0x7d, 0x27, 0x7f, 0x6f, 0x77, 0x7c, 0x39, 0x5e, 0x79, 0x71,
];

#[derive(Clone, Copy)]
enum Kind {
    Segment,
    Exponent,
    Split,
    Combine,
    AddTime,
    SubTime,
    ToSeconds,
    ToTime,
}

pub(super) struct TransferClock {
    kind: Kind,
    source: Arg,
    target: Arg,
    second: Option<Arg>,
}

impl TransferClock {
    pub(super) fn compile(
        i: &Instruction,
        types: &[&str],
        labels: &LabelShapes,
    ) -> Result<Option<Self>> {
        let pulse = match i.condition.as_str() {
            "a" => "",
            "p" => "P",
            _ => return Ok(None),
        };
        let mil = i.operation.as_str();
        let (kind, source_block, target_block, target, extra, mnemonic) = match (mil, types) {
            ("SEG", ["A16", "A16"]) => (Kind::Segment, false, false, 1, None, mil),
            ("EMOD", ["Ar32", "A16", "A16a"]) => (Kind::Exponent, false, true, 2, Some(1), mil),
            ("NDIS", ["A16", "A16", "A16"]) => (Kind::Split, true, true, 1, Some(2), mil),
            ("NUNI", ["A16", "A16", "A16"]) => (Kind::Combine, true, true, 1, Some(2), mil),
            ("DATEPlus", ["A16a", "A16a", "A16a"]) => {
                (Kind::AddTime, true, true, 2, Some(1), "DATE+")
            }
            ("DATEMinus", ["A16a", "A16a", "A16a"]) => {
                (Kind::SubTime, true, true, 2, Some(1), "DATE-")
            }
            ("TIME2SEC", ["A16a", "A32"]) => (Kind::ToSeconds, true, false, 1, None, mil),
            ("SEC2TIME", ["A32", "A16a"]) => (Kind::ToTime, false, true, 1, None, mil),
            _ => return Ok(None),
        };
        if i.ld_operation != format!("{mnemonic}{pulse}") {
            return Ok(None);
        }
        let arg = |n: usize, write, is_block| {
            let raw = &i.operands[n].operand;
            if is_block {
                Arg::word_block(raw, "A16", write, labels)
            } else {
                Arg::for_ld(raw, types[n], write, labels)
            }
        };
        Ok(Some(Self {
            kind,
            source: arg(0, false, source_block)?,
            target: arg(target, true, target_block)?,
            second: extra
                .map(|n| arg(n, false, !matches!(kind, Kind::Exponent)))
                .transpose()?,
        }))
    }

    pub(super) fn run(&self, mem: &mut Memory) -> Result<()> {
        match self.kind {
            Kind::Segment => {
                let digit = mem.read(&self.source)?.integer()? as usize & 15;
                return mem.write(&self.target, Scalar::Int(SEGMENTS[digit]));
            }
            Kind::Split | Kind::Combine => return self.pack_digits(mem),
            Kind::Exponent => {
                let input = super::numeric_operand::NumericOperand::Single(self.source.clone());
                let value = input.value(mem)? as f32;
                let fraction = mem.read(self.second.as_ref().unwrap())?.integer()?;
                let output = decimal_exponent(value, fraction)?;
                for (target, value) in cells(mem, &self.target, 5)?.iter().zip(output) {
                    mem.write(target, Scalar::Int(value))?;
                }
                return Ok(());
            }
            _ => {}
        }
        let value = match self.kind {
            Kind::ToTime => mem.read(&self.source)?.integer()?,
            Kind::ToSeconds => {
                let total = seconds(mem, &self.source)?;
                return mem.write(&self.target, Scalar::Int(total));
            }
            Kind::AddTime | Kind::SubTime => {
                let first = seconds(mem, &self.source)?;
                let second = seconds(mem, self.second.as_ref().unwrap())?;
                if matches!(self.kind, Kind::AddTime) {
                    (first + second).rem_euclid(DAY_SECONDS)
                } else {
                    (first - second).rem_euclid(DAY_SECONDS)
                }
            }
            _ => unreachable!(),
        };
        if !(0..DAY_SECONDS).contains(&value) {
            return Err(format!("time_out_of_range: 3405H: {value}"));
        }
        let words = cells(mem, &self.target, 3)?;
        for (target, size) in words
            .iter()
            .zip([value / 3600, value / 60 % 60, value % 60])
        {
            mem.write(target, Scalar::Int(size))?;
        }
        Ok(())
    }

    fn pack_digits(&self, mem: &mut Memory) -> Result<()> {
        let spec = self.second.as_ref().unwrap();
        let mut widths = Vec::new();
        let mut control = Vec::new();
        let mut bits = 0;
        for offset in 0..MAX_WORDS {
            let arg = mem.block_word_arg(spec, offset)?;
            let width = mem.read(&arg)?.integer()? as u32;
            control.push(arg);
            if width == 0 {
                break;
            }
            if width > 16 {
                return Err(format!("digit_width_range: 3401H: {width}"));
            }
            widths.push(width);
            bits += width;
        }
        if widths.len() == MAX_WORDS as usize {
            return Err(format!(
                "transfer_span_unresolved: exceeds {MAX_WORDS} words"
            ));
        }
        let packed = bits.div_ceil(16);
        let split = matches!(self.kind, Kind::Split);
        let separate = widths.len() as u32;
        let source_start = mem.block_word_arg(&self.source, 0)?;
        let target_start = mem.block_word_arg(&self.target, 0)?;
        mem.validate_disjoint_words(
            std::slice::from_ref(&source_start),
            std::slice::from_ref(&target_start),
        )?;
        mem.validate_disjoint_words(&[source_start, target_start], &control)?;
        let sources = cells(mem, &self.source, if split { packed } else { separate })?;
        let targets = cells(mem, &self.target, if split { separate } else { packed })?;
        mem.validate_disjoint_words(&sources, &targets)?;
        mem.validate_disjoint_words(&sources, &control)?;
        mem.validate_disjoint_words(&targets, &control)?;
        let data = sources
            .iter()
            .map(|arg| mem.read(arg)?.integer().map(|n| n as u32))
            .collect::<Result<Vec<_>>>()?;
        let mut result = vec![0; targets.len()];
        let mut offset = 0_usize;
        for (index, width) in widths.into_iter().enumerate() {
            let (word, bit) = (offset / 16, offset % 16);
            let mask = (1 << width) - 1;
            let extends = bit + width as usize > 16;
            if split {
                let mut value = data[word] >> bit;
                if extends {
                    value |= data[word + 1] << (16 - bit);
                }
                result[index] = value & mask;
            } else {
                let value = (data[index] & mask) << bit;
                result[word] |= value & 0xffff;
                if extends {
                    result[word + 1] |= value >> 16;
                }
            }
            offset += width as usize;
        }
        for (target, value) in targets.iter().zip(result) {
            mem.write(target, Scalar::Int(i64::from(value)))?;
        }
        Ok(())
    }
}

fn decimal_exponent(value: f32, fraction: i64) -> Result<[i64; 5]> {
    if !(0..=7).contains(&fraction) {
        return Err(format!("emod_fraction_range: 3401H: {fraction}"));
    }
    if value == 0.0 {
        return Ok([0; 5]);
    }
    let magnitude = f64::from(value.abs());
    let mut power = magnitude.log10().floor() as i32;
    if magnitude < 10_f64.powi(power) {
        power -= 1;
    } else if magnitude >= 10_f64.powi(power + 1) {
        power += 1;
    }
    // Multiply the exact REAL significand by the decimal scale, then
    // round the rational half up to the six digits returned by GX Works.
    let bits = value.to_bits();
    let shift = ((bits >> 23) & 0xff) as i32 - 127 - 23;
    let mut numerator = u128::from((bits & 0x7f_ffff) | 0x80_0000);
    let mut denominator = 1_u128;
    let scale = 5 - power;
    if scale >= 0 {
        numerator *= 5_u128.pow(scale as u32);
    } else {
        denominator *= 5_u128.pow(scale.unsigned_abs());
    }
    if shift + scale >= 0 {
        numerator <<= shift + scale;
    } else {
        denominator <<= (shift + scale).unsigned_abs();
    }
    let rounded =
        numerator / denominator + u128::from(numerator % denominator >= denominator.div_ceil(2));
    let mut digits = rounded as i64 * 10;
    if digits == 10_000_000 {
        digits /= 10;
        power += 1;
    }
    let exponent = i64::from(power) - 6 + fraction;
    if exponent.abs() > 38 {
        return Err(format!("emod_exponent_unresolved: {exponent}"));
    }
    let pack = |mut number: i64| {
        let mut pattern = 0;
        let mut place = 0;
        while number != 0 {
            pattern |= (number % 10) << place;
            number /= 10;
            place += 4;
        }
        pattern
    };
    let digits = pack(digits);
    Ok([
        i64::from(value < 0.0),
        digits & 0xffff,
        digits >> 16,
        i64::from(exponent < 0),
        pack(exponent.abs()),
    ])
}

fn cells(mem: &Memory, base: &Arg, count: u32) -> Result<Vec<Arg>> {
    if count != 0 {
        mem.validate_word_block(base, count)?;
    }
    (0..count)
        .map(|offset| mem.block_word_arg(base, offset))
        .collect()
}

fn seconds(mem: &Memory, base: &Arg) -> Result<i64> {
    let fields = cells(mem, base, 3)?;
    let h = mem.read(&fields[0])?.integer()?;
    let m = mem.read(&fields[1])?.integer()?;
    let s = mem.read(&fields[2])?.integer()?;
    if h >= 24 || m >= 60 || s >= 60 {
        return Err(format!("time_out_of_range: 3405H: {h}:{m}:{s}"));
    }
    Ok(h * 3600 + m * 60 + s)
}
