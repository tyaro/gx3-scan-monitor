//! Signed/unsigned 16/32-bit SCL and SCL2 calibration tables.
use super::{Arg, Code, LabelShapes, Memory, Result, Scalar};
use gx3sim_ir::Instruction;

pub(super) struct Scale {
    source: Arg,
    table: Arg,
    dest: Arg,
    stride: u32,
    split: bool,
}
impl Scale {
    pub(super) fn compile(i: &Instruction, types: &[&str], labels: &LabelShapes) -> Result<Self> {
        let [first, table, dest] = types else {
            return Err("scale signature".into());
        };
        if first != table || first != dest || !matches!(*first, "A16s" | "A16u" | "A32s" | "A32u") {
            return Err("scale width".into());
        }
        let prefix = if first.starts_with("A32") { "D" } else { "" };
        let suffix = if first.ends_with('u') { "_U" } else { "" };
        let pulse = match i.condition.as_str() {
            "a" => "",
            "p" => "P",
            _ => return Err("scale condition".into()),
        };
        let split = i.operation.ends_with('2');
        let mil = if split {
            format!("{prefix}SCL2")
        } else {
            "SCL".into()
        };
        let form = format!("{prefix}SCL{}{pulse}{suffix}", if split { "2" } else { "" });
        if i.operation != mil || i.ld_operation != form {
            return Err("scale signature".into());
        }
        let raw = &i.operands[1].operand;
        let stride = if prefix == "D" { 2 } else { 1 };
        if stride == 2
            && !raw
                .strip_prefix('D')
                .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err(format!("block_unresolved: {raw}"));
        }
        Ok(Self {
            source: Arg::for_ld(&i.operands[0].operand, first, false, labels)?,
            table: Arg::word_block(raw, table, false, labels)?,
            dest: Arg::for_ld(&i.operands[2].operand, dest, true, labels)?,
            stride,
            split,
        })
    }
    pub(super) fn run(&self, mem: &mut Memory) -> Result<()> {
        let value = mem.read(&self.source)?.integer()?;
        let mut header = mem.block_word_arg(&self.table, 0)?;
        header.code = if self.stride == 2 {
            Code::Unsigned32
        } else {
            Code::Unsigned16
        };
        let count = mem.read(&header)?.integer()?;
        if count == 0 {
            return Err("scale_points_range: 0".into());
        }
        if count > 65535 {
            return Err(format!("scale_points_model_limit: {count}"));
        }
        let n = count as usize;
        mem.validate_word_block(&self.table, (1 + 2 * n as u32) * self.stride)?;
        let coordinate = |i: usize| {
            let mut arg = mem.block_word_arg(&self.table, (1 + i as u32) * self.stride)?;
            arg.code = self.source.code;
            mem.read(&arg)?.integer()
        };
        let points = (0..n)
            .map(|i| {
                let (x, y) = if self.split {
                    (i, n + i)
                } else {
                    (i * 2, i * 2 + 1)
                };
                Ok((coordinate(x)?, coordinate(y)?))
            })
            .collect::<Result<Vec<_>>>()?;
        if self.split {
            if let Some(i) = points.windows(2).position(|pair| pair[1].0 < pair[0].0) {
                return Err(format!("scale_not_ascending: {}", i + 2));
            }
        }
        mem.write(&self.dest, Scalar::Int(interpolate(value, &points)?))
    }
}
fn interpolate(value: i64, points: &[(i64, i64)]) -> Result<i64> {
    if value < points[0].0 || points.iter().all(|&(x, _)| value > x) {
        return Err(format!("scale_input_range: {value}"));
    }
    for (i, &(x, y)) in points.iter().enumerate() {
        if i > 0 && x < points[i - 1].0 {
            return Err(format!("scale_not_ascending: {}", i + 1));
        }
        if x == value {
            return Ok(points[i..]
                .iter()
                .take_while(|&&(next, _)| next == value)
                .last()
                .unwrap()
                .1);
        }
        if x > value {
            let (x0, y0) = points[i - 1];
            let d = i128::from(x - x0);
            let n = i128::from(y0) * d + i128::from(y - y0) * i128::from(value - x0);
            let fraction = n.rem_euclid(d);
            if n < 0 && 2 * fraction == d {
                return Err(format!("scale_negative_half: {}/2", 2 * n / d));
            }
            return Ok((n.div_euclid(d) + i128::from(2 * fraction >= d)) as i64);
        }
    }
    Err(format!("scale_input_range: {value}"))
}
