//! Two simulated CPUs exchange words and complete switch requests at the issuing CPU's END.
use super::{Arg, LabelShapes, Memory, Result, Scalar};
use crate::memory::TransferValue;
use crate::Engine;
use gx3sim_ir::Instruction;

#[derive(Clone)]
struct Write {
    words: Vec<(Arg, TransferValue)>,
    status: Arg,
    bits: [Arg; 2],
}

#[derive(Clone, Default)]
pub(crate) struct Endpoint {
    control: bool,
    inhibited: bool,
    write: Option<Write>,
    switch: Option<(i64, Arg)>,
    completion: Option<[Arg; 2]>,
}

/// Two separately scheduled CPU engines with shared redundancy configuration.
pub struct RedundantPair {
    sides: [Engine; 2],
    control: usize,
    inhibited: bool,
    pub tracking: bool,
    pub matching_layout: bool,
}
impl RedundantPair {
    pub fn new(mut a: Engine, mut b: Engine) -> Self {
        a.state.memory.redundancy = Some(Endpoint::default());
        b.state.memory.redundancy = Some(Endpoint::default());
        Self {
            sides: [a, b],
            control: 0,
            inhibited: false,
            tracking: true,
            matching_layout: true,
        }
    }
    pub fn control_side(&self) -> usize {
        self.control
    }
    pub fn side(&self, index: usize) -> Option<&Engine> {
        self.sides.get(index)
    }
    pub fn scan(&mut self, side: usize) -> Result<()> {
        let [a, b] = &mut self.sides;
        let (local, peer) = match side {
            0 => (a, b),
            1 => (b, a),
            _ => return Err("redundancy_side_unavailable".into()),
        };
        let endpoint = local.state.memory.redundancy.as_mut().unwrap();
        endpoint.control = self.control == side;
        endpoint.inhibited = self.inhibited;
        local.scan()?;
        let mut endpoint = local.state.memory.redundancy.take().unwrap();
        self.inhibited = endpoint.inhibited;
        let result = endpoint.finish(
            &mut local.state.memory,
            &mut peer.state.memory,
            self.tracking,
            self.matching_layout,
        );
        local.state.memory.redundancy = Some(endpoint);
        if result? {
            self.control = 1 - side;
            self.inhibited = false
        }
        Ok(())
    }
}
fn system(mem: &mut Memory, raw: &str, value: Scalar) -> Result<()> {
    let code = if raw.starts_with("SM") { "Abl" } else { "A16" };
    mem.write(&Arg::parse(raw, code, true)?, value)
}
impl Endpoint {
    fn finish(
        &mut self,
        local: &mut Memory,
        peer: &mut Memory,
        tracking: bool,
        layout: bool,
    ) -> Result<bool> {
        if let Some(bits) = self.completion.take() {
            for bit in bits {
                local.write(&bit, Scalar::Bool(false))?
            }
        }
        system(local, "SM1643", Scalar::Bool(false))?;
        if let Some(write) = self.write.take() {
            let status = if !tracking {
                1
            } else if !layout {
                4
            } else {
                0
            };
            if status == 0 {
                for (dst, value) in write.words {
                    peer.write_transfer(&dst, value)?
                }
            }
            local.write(&write.status, Scalar::Int(status))?;
            local.write(&write.bits[0], Scalar::Bool(true))?;
            local.write(&write.bits[1], Scalar::Bool(status != 0))?;
            self.completion = Some(write.bits);
        }
        let Some((identifier, bit)) = self.switch.take() else {
            return Ok(false);
        };
        let reason = if !tracking {
            1
        } else if self.inhibited {
            10
        } else {
            0
        };
        local.write(&bit, Scalar::Bool(reason != 0))?;
        system(local, "SD1643", Scalar::Int(16))?;
        system(local, "SD1644", Scalar::Int(reason))?;
        if reason != 0 {
            system(local, "SD0", Scalar::Int(0x1bd0))?;
            return Ok(false);
        }
        system(local, "SD1650", Scalar::Int(identifier))?;
        system(peer, "SD1650", Scalar::Int(identifier))?;
        system(peer, "SM1643", Scalar::Bool(true))?;
        Ok(true)
    }
}
pub(super) enum Redundancy {
    Switch(Arg, Arg),
    Inhibit(bool),
    Write {
        spec: Arg,
        source: Arg,
        target: Arg,
        bits: [Arg; 2],
    },
}
impl Redundancy {
    pub(super) fn compile(i: &Instruction, types: &[&str], labels: &LabelShapes) -> Result<Self> {
        let raw = |n: usize| i.operands[n].operand.as_str();
        let block = |n, w| Arg::word_block(raw(n), "A16", w, labels);
        match (
            i.ld_operation.as_str(),
            i.operation.as_str(),
            i.condition.as_str(),
            types,
        ) {
            ("SP.CONTSW", "S_CONTSW", "p", ["A16", "Abl"]) => Ok(Self::Switch(
                Arg::for_ld(raw(0), "A16", false, labels)?,
                Arg::for_ld(raw(1), "Abl", true, labels)?,
            )),
            ("DCONTSW", "DCONTSW", "a", []) => Ok(Self::Inhibit(true)),
            ("ECONTSW", "ECONTSW", "a", []) => Ok(Self::Inhibit(false)),
            ("CONTWR", "CONTWR", "a", ["A16a", "A16", "A16", "Aba"])
            | ("CONTWRP", "CONTWR", "p", ["A16a", "A16", "A16", "Aba"]) => {
                let bit = Arg::for_ld(raw(3), "Abl", true, labels)?;
                let bits = if let Some(cells) = bit.declared_bit_cells(labels)? {
                    [
                        cells.first().ok_or("bit_block_unresolved")?.clone(),
                        cells.get(1).ok_or("bit_block_unresolved")?.clone(),
                    ]
                } else {
                    [bit.bit_span_at(0)?, bit.bit_span_at(1)?]
                };
                Ok(Self::Write {
                    spec: block(0, true)?,
                    source: block(1, false)?,
                    target: block(2, true)?,
                    bits,
                })
            }
            _ => Err("redundancy signature".into()),
        }
    }
    pub(super) fn run(&self, mem: &mut Memory) -> Result<()> {
        let endpoint = mem
            .redundancy
            .as_ref()
            .ok_or("redundancy_pair_unavailable")?;
        match self {
            Self::Switch(identifier, bit) => {
                if !endpoint.control || endpoint.switch.is_some() {
                    return Ok(());
                }
                let bit = mem.resolve_word_address(bit)?;
                if !mem.read(&Arg::parse("SM1646", "Abl", false)?)?.bit()? {
                    mem.write(&bit, Scalar::Bool(true))?;
                    return Err("redundancy_switch_forbidden: 1BD1H".into());
                }
                let id = mem.read(identifier)?.integer()?;
                mem.redundancy.as_mut().unwrap().switch = Some((id, bit));
            }
            Self::Inhibit(value) => {
                if !endpoint.control {
                    mem.redundancy.as_mut().unwrap().inhibited = *value
                }
            }
            Self::Write {
                spec,
                source,
                target,
                bits,
            } => {
                if endpoint.control || endpoint.write.is_some() {
                    return Ok(());
                }
                let count = mem.read(&mem.block_word_arg(spec, 0)?)?.integer()?;
                if !(1..=1024).contains(&count) {
                    return Err(format!("redundancy_word_count: 3405H: {count}"));
                }
                mem.validate_word_block(target, count as u32)?;
                mem.validate_word_block(source, count as u32)?;
                let mut words = Vec::with_capacity(count as usize);
                for offset in 0..count as u32 {
                    let cell = mem.block_word_arg(source, offset)?;
                    let dest = mem.resolve_word_address(&mem.block_word_arg(target, offset)?)?;
                    words.push((dest, mem.read_transfer(&cell)?));
                }
                let status = mem.block_word_arg(spec, 1)?;
                mem.redundancy.as_mut().unwrap().write = Some(Write {
                    words,
                    status,
                    bits: bits.clone(),
                });
            }
        }
        Ok(())
    }
}
