//! Program execution requests take effect together at END.
use super::{Arg, LabelShapes, Memory, Result, Scalar};
use gx3sim_ir::Instruction;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Mode {
    Scan,
    Standby,
    OutputOff,
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Control {
    modes: BTreeMap<String, Mode>,
    pending: BTreeMap<String, Mode>,
    #[serde(with = "crate::checkpoint::masks")]
    masks: [u16; 64],
}
impl Default for Control {
    fn default() -> Self {
        let mut masks = [u16::MAX; 64];
        masks[2] = 0xf000;
        Self {
            modes: BTreeMap::new(),
            pending: BTreeMap::new(),
            masks,
        }
    }
}
impl Control {
    pub(crate) fn configure(&mut self, plan: &gx3sim_ir::Plan) {
        let other: BTreeSet<_> = plan
            .sheets
            .iter()
            .filter(|s| s.language != "LD")
            .filter_map(|s| s.program_name.as_ref())
            .collect();
        for name in plan
            .sheets
            .iter()
            .filter(|s| s.language == "LD")
            .filter_map(|s| s.program_name.as_ref())
        {
            if !other.contains(name) {
                self.modes.entry(name.clone()).or_insert_with(|| {
                    if plan.standby_ld.contains(name) {
                        Mode::Standby
                    } else {
                        Mode::Scan
                    }
                });
            }
        }
    }
    pub(crate) fn mode(&self, name: Option<&String>) -> Mode {
        name.and_then(|n| self.modes.get(n))
            .copied()
            .unwrap_or(Mode::Scan)
    }
    pub(crate) fn allows(&self, number: u16) -> bool {
        self.masks[usize::from(number) / 16] & (1 << (number % 16)) != 0
    }

    pub(crate) fn finish(&mut self) {
        for mode in self.modes.values_mut() {
            if *mode == Mode::OutputOff {
                *mode = Mode::Standby
            }
        }
        for (name, request) in std::mem::take(&mut self.pending) {
            let current = self.modes.get_mut(&name).expect("registered program");
            if request != Mode::OutputOff || *current != Mode::Standby {
                *current = request
            }
        }
    }
    fn request(&mut self, name: &str, mode: Mode) -> Result<()> {
        if !self.modes.contains_key(name) {
            return Err(format!("program_control_target_unavailable: {name}"));
        }
        self.pending.insert(name.into(), mode);
        Ok(())
    }
}

pub(super) enum Setting {
    Masks(Vec<Arg>),
    Mask(usize, Arg),
    Mode(String, Mode),
}
impl Setting {
    pub(super) fn compile(i: &Instruction, types: &[&str], labels: &LabelShapes) -> Result<Self> {
        let raw = |n: usize| i.operands[n].operand.as_str();
        let pulse = match i.condition.as_str() {
            "a" => "",
            "p" => "P",
            _ => return Err("control condition".into()),
        };
        if i.ld_operation != format!("{}{pulse}", i.operation) {
            return Err("control mnemonic".into());
        }
        match (i.operation.as_str(), types) {
            ("IMASK", ["A16a"]) if pulse.is_empty() => Ok(Self::Masks(Arg::block_words(
                raw(0),
                "A16",
                false,
                labels,
                16,
            )?)),
            ("SIMASK", ["p", "A16"]) if pulse.is_empty() => {
                let n = raw(0)
                    .strip_prefix('I')
                    .or_else(|| raw(0).strip_prefix("d{s=I:a=")?.strip_suffix(":vt=nn}"))
                    .and_then(|s| s.parse::<usize>().ok())
                    .filter(|&n| n < 1024)
                    .ok_or("interrupt_pointer_out_of_range")?;
                Ok(Self::Mask(n, Arg::for_ld(raw(1), "A16", false, labels)?))
            }
            (op @ ("PSTOP" | "POFF" | "PSCAN"), ["Asd"]) => {
                let fields = crate::units::fields(raw(0), "c").ok_or("program_name_unreadable")?;
                let name = fields
                    .get("t")
                    .filter(|_| fields.get("s") == Some(&"String"))
                    .and_then(|s| s.strip_prefix('"')?.strip_suffix('"'))
                    .ok_or("program_name_unreadable")?;
                Ok(Self::Mode(
                    name.into(),
                    match op {
                        "PSTOP" => Mode::Standby,
                        "POFF" => Mode::OutputOff,
                        _ => Mode::Scan,
                    },
                ))
            }
            _ => Err("control signature".into()),
        }
    }
    pub(super) fn left_rail(&self) -> bool {
        !matches!(self, Self::Mode(..))
    }
    pub(super) fn run(&self, mem: &mut Memory) -> Result<()> {
        match self {
            Self::Masks(words) => {
                let values = words
                    .iter()
                    .map(|arg| mem.read(arg)?.integer())
                    .collect::<Result<Vec<_>>>()?;
                for (i, v) in values.into_iter().enumerate() {
                    mem.write(
                        &Arg::parse(&format!("SD{}", 1400 + i), "A16", true)?,
                        Scalar::Int(v),
                    )?;
                    mem.control.masks[i] = v as u16;
                }
            }
            Self::Mask(n, enable) => {
                let value = mem.read(enable)?.integer()?;
                if !matches!(value, 0 | 1) {
                    return Err(format!("interrupt_mask_value: {value}"));
                }
                let i = n / 16;
                let bit = 1 << (n % 16);
                let mask = (mem.control.masks[i] & !bit) | if value == 1 { bit } else { 0 };
                mem.write(
                    &Arg::parse(&format!("SD{}", 1400 + i), "A16", true)?,
                    Scalar::Int(i64::from(mask)),
                )?;
                mem.control.masks[i] = mask;
            }
            Self::Mode(name, mode) => mem.control.request(name, *mode)?,
        }
        Ok(())
    }
}
