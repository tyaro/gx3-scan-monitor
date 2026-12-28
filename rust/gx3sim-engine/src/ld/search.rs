//! SERDATA, DMAX, DMIN and DWSUM over saved word-device blocks.
use super::{Arg, Code, LabelShapes, Memory, Result, Scalar};
use gx3sim_ir::Instruction;

enum Kind {
    Search { key: Arg, ordered: Arg },
    Min,
    Max,
    Sum,
}

pub(super) struct Search {
    kind: Kind,
    source: Arg,
    target: Arg,
    count: Arg,
    code: Code,
    stride: u32,
}

impl Search {
    pub(super) fn compile(i: &Instruction, types: &[&str], labels: &LabelShapes) -> Result<Self> {
        let pulse = match i.condition.as_str() {
            "a" => "",
            "p" => "P",
            _ => return Err("search condition".into()),
        };
        let (kind, source, code, stride, mnemonic) = match (i.operation.as_str(), types) {
            (op @ "SERDATA", [a, b, "A16a", "A16"]) if a == b && matches!(*a, "A16" | "A32") => {
                let (prefix, kind, stride) = if *a == "A16" {
                    ("", "A16s", 1)
                } else {
                    ("D", "A32s", 2)
                };
                let key = Arg::for_ld(&i.operands[0].operand, kind, false, labels)?;
                let ordered = Arg::parse("SM702", "Abl", false)?;
                (
                    Kind::Search { key, ordered },
                    1,
                    Code::parse(kind)?,
                    stride,
                    format!("{prefix}{op}{pulse}"),
                )
            }
            (op @ ("MAX" | "MIN" | "WSUM"), [a, b, "A16"])
                if matches!(*a, "A32s" | "A32u")
                    || op != "WSUM" && matches!(*a, "A16s" | "A16u") =>
            {
                let expected = if op == "WSUM" {
                    "A32a".into()
                } else {
                    format!("{a}a")
                };
                if *b != expected {
                    return Err("search result width".into());
                }
                let kind = match op {
                    "MAX" => Kind::Max,
                    "MIN" => Kind::Min,
                    _ => Kind::Sum,
                };
                let suffix = if a.ends_with('u') { "_U" } else { "" };
                let (prefix, stride) = if a.starts_with("A32") {
                    ("D", 2)
                } else {
                    ("", 1)
                };
                (
                    kind,
                    0,
                    Code::parse(a)?,
                    stride,
                    format!("{prefix}{op}{pulse}{suffix}"),
                )
            }
            _ => return Err("search signature".into()),
        };
        if i.ld_operation != mnemonic {
            return Err("search mnemonic differs from its MIL".into());
        }
        Ok(Self {
            kind,
            source: Arg::word_block(&i.operands[source].operand, "A16", false, labels)?,
            target: Arg::word_block(&i.operands[source + 1].operand, "A16", true, labels)?,
            count: Arg::for_ld(&i.operands[source + 2].operand, "A16", false, labels)?,
            code,
            stride,
        })
    }

    pub(super) fn run(&self, mem: &mut Memory) -> Result<()> {
        let count = mem.read(&self.count)?.integer()? as u32;
        if count == 0 {
            match &self.kind {
                // MAX and MIN over no points leave all three words of the target, without an error.
                Kind::Search { .. } | Kind::Max | Kind::Min => return Ok(()),
                Kind::Sum => {}
            }
        }
        mem.validate_word_block(&self.source, self.stride * count)?;
        let values = (0..count)
            .map(|i| {
                let mut arg = mem.block_word_arg(&self.source, self.stride * i)?;
                arg.code = self.code;
                mem.read(&arg)?.integer()
            })
            .collect::<Result<Vec<_>>>()?;
        let words = match self.kind {
            Kind::Search { .. } => 2,
            Kind::Max | Kind::Min => self.stride + 2,
            Kind::Sum => 4,
        };
        mem.validate_word_block(&self.target, words)?;
        let number = |index: u32, code| -> Result<Arg> {
            let mut arg = mem.block_word_arg(&self.target, index)?;
            arg.code = code;
            Ok(arg)
        };
        let first = number(0, Code::Word)?;
        let updates = match &self.kind {
            Kind::Search { key, ordered } => {
                let key = mem.read(key)?.integer()?;
                let (first_match, matches) = if mem.read(ordered)?.bit()? {
                    if !values.is_sorted() {
                        return Err("search_not_ascending: SM702".into());
                    }
                    let first = values.partition_point(|&n| n < key);
                    (first, values.partition_point(|&n| n <= key) - first)
                } else {
                    let mut index = 0;
                    let mut matches = 0;
                    for (n, &value) in values.iter().enumerate() {
                        if value == key {
                            if matches == 0 {
                                index = n;
                            }
                            matches += 1;
                        }
                    }
                    (index, matches)
                };
                let position = if matches == 0 { 0 } else { first_match + 1 };
                vec![
                    (first, position as i64),
                    (number(1, Code::Word)?, matches as i64),
                ]
            }
            Kind::Sum => {
                let total = values.into_iter().sum::<i64>();
                vec![
                    (number(0, Code::Double)?, total & 0xffff_ffff),
                    (number(2, Code::Double)?, (total >> 32) & 0xffff_ffff),
                ]
            }
            Kind::Max | Kind::Min => {
                let mut extreme = values[0];
                let (mut position, mut matches) = (1, 0);
                for (index, value) in values.into_iter().enumerate() {
                    let better = if matches!(self.kind, Kind::Max) {
                        value > extreme
                    } else {
                        value < extreme
                    };
                    if better {
                        extreme = value;
                        position = index + 1;
                        matches = 1;
                    } else if value == extreme {
                        matches += 1;
                    }
                }
                vec![
                    (number(0, self.code)?, extreme),
                    (number(self.stride, Code::Word)?, position as i64),
                    (number(self.stride + 1, Code::Word)?, matches),
                ]
            }
        };
        for (arg, value) in updates {
            mem.write(&arg, Scalar::Int(value))?;
        }
        Ok(())
    }
}
