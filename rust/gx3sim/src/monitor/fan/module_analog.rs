//! Integer command and simulated A/D channel data for a PLC's original FROM instructions.
use super::Point;
use gx3sim_engine::scan_boundary::{ModuleWordWrite, ScanRunner};
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(in crate::monitor) struct ModuleDefinition {
    speed_command: String,
    frequency: String,
    current: String,
    unit: u32,
    frequency_word: u64,
    current_word: u64,
    raw_full_scale: u16,
    rated_hz: f64,
    rated_amps: f64,
    current_channel_full_scale_amps: f64,
    ramp_hz_per_sec: f64,
}

impl ModuleDefinition {
    pub(super) fn normalize(&mut self) -> Result<(), String> {
        for name in [
            &mut self.speed_command,
            &mut self.frequency,
            &mut self.current,
        ] {
            let point = Point::parse(name)?;
            if !matches!(point.range.area.as_str(), "D" | "W") || point.range.points != 1 {
                return Err(format!(
                    "ユニット用アナログ監視点はD・Wの1ワードを指定してください: {name}"
                ));
            }
            *name = point.name;
        }
        if self.frequency_word == self.current_word
            || self.raw_full_scale == 0
            || [
                self.rated_hz,
                self.rated_amps,
                self.current_channel_full_scale_amps,
                self.ramp_hz_per_sec,
            ]
            .iter()
            .any(|value| !value.is_finite() || *value <= 0.0)
            || self.rated_amps > self.current_channel_full_scale_amps
        {
            return Err("アナログユニットのチャンネルまたはスケールの設定が不正です".into());
        }
        Ok(())
    }

    pub(super) fn names(&self) -> [&str; 3] {
        [&self.speed_command, &self.frequency, &self.current]
    }
}

pub(super) struct ModuleAnalog {
    command: Point,
    unit: u32,
    frequency_word: u64,
    current_word: u64,
    full_scale: f64,
    rated_hz: f64,
    rated_amps: f64,
    current_channel_full_scale_amps: f64,
    ramp_hz_per_sec: f64,
}

impl ModuleAnalog {
    pub(super) fn new(definition: &ModuleDefinition) -> Result<Self, String> {
        Ok(Self {
            command: Point::parse(&definition.speed_command)?,
            unit: definition.unit,
            frequency_word: definition.frequency_word,
            current_word: definition.current_word,
            full_scale: f64::from(definition.raw_full_scale),
            rated_hz: definition.rated_hz,
            rated_amps: definition.rated_amps,
            current_channel_full_scale_amps: definition.current_channel_full_scale_amps,
            ramp_hz_per_sec: definition.ramp_hz_per_sec,
        })
    }

    pub(super) fn inputs(
        &self,
        runner: &ScanRunner,
        running: bool,
        frozen: bool,
        elapsed_ns: u64,
    ) -> Result<Vec<ModuleWordWrite>, String> {
        let get = |address| runner.module_word(self.unit, address);
        let (frequency, current) = if !running {
            (0, 0)
        } else if frozen {
            (get(self.frequency_word)?, get(self.current_word)?)
        } else {
            let command = runner
                .observe_end(std::slice::from_ref(&self.command.range))?
                .pop()
                .ok_or("周波数指令を取得できません")??[0];
            let target = f64::from(command).min(self.full_scale);
            let from = f64::from(get(self.frequency_word)?).min(self.full_scale);
            let delta = (self.ramp_hz_per_sec / self.rated_hz)
                * (elapsed_ns as f64 / 1e9)
                * self.full_scale;
            let frequency = (from + (target - from).clamp(-delta, delta)).round();
            let current =
                (frequency * self.rated_amps / self.current_channel_full_scale_amps).round();
            (frequency as u16, current as u16)
        };
        Ok(vec![
            ModuleWordWrite {
                unit: self.unit,
                address: self.frequency_word,
                value: frequency,
            },
            ModuleWordWrite {
                unit: self.unit,
                address: self.current_word,
                value: current,
            },
        ])
    }
}
