//! Standalone PID uses exact fractional history, including the truncated MV change.
use super::{Arg, LabelShapes, Memory, Result, Scalar};
use gx3sim_ir::Instruction;
use num_rational::BigRational;
use num_traits::{ToPrimitive, Zero};
type Ratio = BigRational;
fn int(n: i64) -> Ratio {
    Ratio::from_integer(n.into())
}
fn ratio(n: i64, d: i64) -> Ratio {
    Ratio::new(n.into(), d.into())
}

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct History {
    last: Option<f64>,
    error: Ratio,
    pv: Ratio,
    older: Ratio,
    derivative: Ratio,
}
pub(super) struct Standalone {
    sv: Arg,
    pv: Arg,
    parameters: Arg,
    mv: Arg,
}
impl Standalone {
    pub(super) fn compile(i: &Instruction, labels: &LabelShapes) -> Result<Self> {
        let arg = |n: usize, w| Arg::for_ld(&i.operands[n].operand, "A16s", w, labels);
        Ok(Self {
            sv: arg(0, false)?,
            pv: arg(1, false)?,
            parameters: Arg::word_block(&i.operands[2].operand, "A16", false, labels)?,
            mv: arg(3, true)?,
        })
    }
    pub(super) fn off(mem: &mut Memory, site: usize) {
        if let Some(state) = mem.standalone_pid.get_mut(&site) {
            state.last = None
        }
    }
    pub(super) fn run(&self, mem: &mut Memory, site: usize, enabled: bool) -> Result<()> {
        if !enabled {
            Self::off(mem, site);
            return Ok(());
        }
        let param = |i| -> Result<i64> {
            Ok(mem
                .read(&mem.block_word_arg(&self.parameters, i)?)?
                .integer()? as i16 as i64)
        };
        let (ts, act, alpha, kp, ti, kd, td) = (
            param(0)?,
            param(1)?,
            param(2)?,
            param(3)?,
            param(4)?,
            param(5)?,
            param(6)?,
        );
        if act & !0x27 != 0 || act & 0x24 == 0x24 {
            return Err("standalone_pid_act_unsupported".into());
        }
        if ts <= 0 {
            return Err("standalone_pid_sampling: 11A0H".into());
        }
        if !(0..100).contains(&alpha) {
            return Err("standalone_pid_filter: 11A1H".into());
        }
        if kp < 0 || ti < 0 || !(0..=200).contains(&kd) || td < 0 {
            return Err("standalone_pid_parameters".into());
        }
        let pv = int(mem.read(&self.pv)?.integer()?);
        let sv = int(mem.read(&self.sv)?.integer()?);
        let now = mem.now_ms;
        let Some(history) = mem.standalone_pid.get(&site) else {
            mem.standalone_pid.insert(
                site,
                History {
                    last: Some(now),
                    older: pv.clone(),
                    pv,
                    ..Default::default()
                },
            );
            return Ok(());
        };
        let Some(last) = history.last else {
            mem.standalone_pid.get_mut(&site).unwrap().last = Some(now);
            return Ok(());
        };
        if now - last < ts as f64 {
            return Ok(());
        }
        let filtered = &pv + ratio(alpha, 100) * (&history.pv - &pv);
        let direction = int(if act & 1 != 0 { -1 } else { 1 });
        let error = &direction * (&filtered - sv);
        let integral = if ti == 0 {
            Ratio::zero()
        } else {
            ratio(ts, ti * 100) * &error
        };
        let damping = ratio(kd * td * 10, 100);
        let slope = direction * (&filtered - int(2) * &history.pv + &history.older);
        let derivative =
            (int(td * 10) * slope + &damping * &history.derivative) / (int(ts) + damping);
        let change = ratio(kp, 100) * (&error - &history.error + integral + &derivative);
        let mut mv = int(mem.read(&self.mv)?.integer()?) + Ratio::from_integer(change.to_integer());
        let mut alarm_target = None;
        if act & 0x26 != 0 {
            mem.validate_word_block(&self.parameters, 25)?;
            let (in_up, in_down, out_up, out_down) =
                (param(20)?, param(21)?, param(22)?, param(23)?);
            if act & 2 != 0 && in_up.min(in_down) < 0 || act & 4 != 0 && out_up.min(out_down) < 0 {
                return Err("standalone_pid_alarm_range: 11AEH".into());
            }
            if act & 0x20 != 0 {
                if out_up < out_down {
                    return Err("standalone_pid_output_limits: 11ADH".into());
                }
                mv = mv.clamp(int(out_down), int(out_up));
            }
            let mut alarm = 0;
            if act & 2 != 0 {
                alarm |= i64::from(&filtered - &history.pv > int(in_up))
                    | (i64::from(&history.pv - &filtered > int(in_down)) << 1)
            }
            if act & 4 != 0 {
                alarm |= (i64::from(change > int(out_up)) << 2)
                    | (i64::from(-&change > int(out_down)) << 3)
            }
            alarm_target = Some((mem.block_word_arg(&self.parameters, 24)?, alarm));
        }
        let output = mv
            .to_integer()
            .to_i16()
            .ok_or("standalone_pid_output_overflow: 11ACH")?;
        let new = History {
            last: Some(last + ((now - last) / ts as f64).floor() * ts as f64),
            older: history.pv.clone(),
            error,
            pv: filtered,
            derivative,
        };
        if let Some((target, alarm)) = alarm_target {
            mem.write(&target, Scalar::Int(alarm))?
        }
        mem.write(&self.mv, Scalar::Int(i64::from(output)))?;
        mem.standalone_pid.insert(site, new);
        Ok(())
    }
}
