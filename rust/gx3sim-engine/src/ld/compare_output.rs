//! Three consecutive result bits, in less/equal/greater order.
use super::numeric_operand::NumericOperand;
use super::{Arg, LabelShapes, Memory, Result, Scalar};
use gx3sim_ir::Instruction;

pub(super) struct Comparison {
    sources: Vec<NumericOperand>,
    targets: [Arg; 3],
}
impl Comparison {
    pub(super) fn compile(i: &Instruction, types: &[&str], labels: &LabelShapes) -> Result<Self> {
        let op = i.operation.as_str();
        let zone = op.ends_with("ZCP");
        let count = if zone { 3 } else { 2 };
        let pulse = match i.condition.as_str() {
            "a" => "",
            "p" => "P",
            _ => return Err("compare condition".into()),
        };
        if types.len() != count + 1
            || types[count] != "Aba"
            || types[..count].iter().any(|&t| t != types[0])
        {
            return Err("compare width".into());
        }
        let (code, spelling) = match (op, types[0]) {
            ("CMP" | "ZCP", code @ ("A16s" | "A16u" | "A32s" | "A32u")) => (
                code,
                format!(
                    "{}{op}{pulse}{}",
                    if code.starts_with("A32") { "D" } else { "" },
                    if code.ends_with('u') { "_U" } else { "" }
                ),
            ),
            ("ECMP" | "EZCP", "Aea") => ("Ar32", format!("{op}{pulse}")),
            ("EDCMP" | "EDZCP", "Aea") => ("Ar64", format!("{op}{pulse}")),
            _ => return Err("compare signature".into()),
        };
        if i.ld_operation != spelling {
            return Err("compare LD spelling".into());
        }
        let sources = i.operands[..count]
            .iter()
            .map(|a| NumericOperand::compile(&a.operand, code, false, labels))
            .collect::<Result<_>>()?;
        let raw = &i.operands[count].operand;
        let area = raw
            .get(..1)
            .filter(|a| matches!(*a, "M" | "L"))
            .ok_or("bit_block_unresolved")?;
        let start = raw[1..]
            .parse::<u32>()
            .map_err(|_| "bit_block_unresolved")?;
        start.checked_add(2).ok_or("bit_block_unresolved")?;
        let target = |offset| Arg::parse(&format!("{area}{}", start + offset), "Abl", true);
        Ok(Self {
            sources,
            targets: [target(0u32)?, target(1u32)?, target(2u32)?],
        })
    }
    pub(super) fn run(&self, mem: &mut Memory) -> Result<()> {
        let low = self.sources[0].value(mem)?;
        let mid = self.sources[1].value(mem)?;
        let (sample, high) = if let Some(last) = self.sources.get(2) {
            (last.value(mem)?, low.max(mid))
        } else {
            (mid, low)
        };
        for (target, bit) in
            self.targets
                .iter()
                .zip([sample < low, low <= sample && sample <= high, sample > high])
        {
            mem.write(target, Scalar::Bool(bit))?;
        }
        Ok(())
    }
}
