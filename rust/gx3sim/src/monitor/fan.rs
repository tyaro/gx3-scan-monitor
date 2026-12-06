//! A simulated field device driven by the previous PLC END.
use super::Point;
use gx3sim_engine::scan_boundary::{DeviceWrite, ModuleWordWrite, ScanRunner};
use gx3sim_ir::TrialIr;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::Path;

mod module_analog;
use module_analog::{ModuleAnalog, ModuleDefinition};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Definition {
    pub version: u8,
    pub command: String,
    pub feedback: String,
    pub running: Option<String>,
    pub delay_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub analog: Option<AnalogDefinition>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub module_analog: Option<ModuleDefinition>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AnalogDefinition {
    pub speed_command: String,
    pub frequency: String,
    pub current: String,
    pub rated_hz: f32,
    pub rated_amps: f32,
    pub ramp_hz_per_sec: f32,
}

impl AnalogDefinition {
    fn points(&self) -> Result<[Point; 3], String> {
        let real = |raw: &str| {
            let point = Point::parse(raw)?;
            if !matches!(point.range.area.as_str(), "D" | "W")
                || !point.name.ends_with(":E")
                || point.range.start == u32::MAX
            {
                return Err(format!("アナログ信号はD・WのREALを指定してください: {raw}"));
            }
            Ok(point)
        };
        let points = [
            real(&self.speed_command)?,
            real(&self.frequency)?,
            real(&self.current)?,
        ];
        if points[0].overlaps(&points[1])
            || points[0].overlaps(&points[2])
            || points[1].overlaps(&points[2])
        {
            return Err("周波数指令・実周波数・電流のREAL範囲が重複しています".into());
        }
        if [self.rated_hz, self.rated_amps, self.ramp_hz_per_sec]
            .iter()
            .any(|n| !n.is_finite() || *n <= 0.0)
        {
            return Err("定格周波数・定格電流・追従速度には正の有限値を指定してください".into());
        }
        Ok(points)
    }

    fn names(&self) -> [&str; 3] {
        [&self.speed_command, &self.frequency, &self.current]
    }
}

#[derive(Clone, Copy, Default, Serialize)]
pub(super) struct Faults {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub fan_stuck_off: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub fan_analog_frozen: bool,
}

impl Definition {
    pub fn read(path: &Path) -> Result<Self, String> {
        let data = std::fs::read_to_string(path).map_err(|error| format!("送風機設定: {error}"))?;
        Self::parse(&data)
    }

    pub(super) fn parse(data: &str) -> Result<Self, String> {
        let mut definition: Self = serde_json::from_str(data)
            .map_err(|error| format!("送風機設定のJSONが不正です: {error}"))?;
        if definition.version != 1 {
            return Err("送風機設定の version は1を指定してください".into());
        }
        if definition.delay_ms > 60_000 {
            return Err("始動遅れは0〜60000 msで指定してください".into());
        }
        definition.command = Self::plc_output(&definition.command)?.name;
        let feedback = Point::parse(&definition.feedback)?;
        if feedback.range.area != "X" {
            return Err("運転アンサーの書込先にはXのビット番地を指定してください".into());
        }
        definition.feedback = feedback.name;
        if let Some(running) = &mut definition.running {
            *running = Self::plc_output(running)?.name;
        }
        if definition.running.as_ref() == Some(&definition.command) {
            return Err("運転指令とPLC取込値には異なる番地を指定してください".into());
        }
        if let Some(analog) = &mut definition.analog {
            let [command, frequency, current] = analog.points()?;
            analog.speed_command = command.name;
            analog.frequency = frequency.name;
            analog.current = current.name;
        }
        if let Some(module) = &mut definition.module_analog {
            if definition.analog.is_some() {
                return Err("アナログ応答の割付形式は一つ選んでください".into());
            }
            module.normalize()?;
        }
        Ok(definition)
    }

    fn plc_output(name: &str) -> Result<Point, String> {
        let point = Point::parse(name)?;
        if !matches!(point.range.area.as_str(), "Y" | "M" | "B" | "L") {
            return Err(format!(
                "運転指令とPLC取込値にはY・M・B・Lのビット番地を指定してください: {name}"
            ));
        }
        Ok(point)
    }

    pub fn watch_names(&self) -> impl Iterator<Item = &str> {
        [self.command.as_str(), self.feedback.as_str()]
            .into_iter()
            .chain(self.running.as_deref())
            .chain(self.analog.iter().flat_map(AnalogDefinition::names))
            .chain(self.module_analog.iter().flat_map(ModuleDefinition::names))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_bindings_and_keeps_the_feedback_input_exclusive() {
        let config =
            r#"{"version":1,"command":"y01","feedback":"x04f","running":"m002","delay_ms":400}"#;
        let definition = Definition::parse(config).unwrap();
        assert_eq!(
            definition.watch_names().collect::<Vec<_>>(),
            ["Y1", "X4F", "M2"]
        );
        let fan = Fan::new(&definition).unwrap();
        assert!(fan.check_input(&Point::parse("X004F").unwrap()).is_err());
        assert!(fan.check_input(&Point::parse("X50").unwrap()).is_ok());
        for invalid in [
            config.replace("x04f", "D4"),
            config.replace("m002", "Y001"),
            config.replace("y01", "X1"),
            config.replace("400", "60001"),
            config.replace("\"version\":1", "\"version\":2"),
        ] {
            assert!(Definition::parse(&invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn analog_return_words_are_exclusive_including_the_second_word() {
        let config = r#"{"version":1,"command":"Y0","feedback":"X1","delay_ms":400,
            "analog":{"speed_command":"D100:E","frequency":"D102:E","current":"D104:E",
            "rated_hz":60,"rated_amps":12,"ramp_hz_per_sec":25}}"#;
        let definition = Definition::parse(config).unwrap();
        let fan = Fan::new(&definition).unwrap();
        assert!(fan.check_input(&Point::parse("D100:E").unwrap()).is_ok());
        for point in ["D101:E", "D103", "D105"] {
            assert!(
                fan.check_input(&Point::parse(point).unwrap()).is_err(),
                "{point}"
            );
        }
        assert!(Definition::parse(&config.replace("D104:E", "D103:E")).is_err());
    }
}

pub(super) struct Fan {
    command: Point,
    feedback: Point,
    delay_ns: u64,
    pub started_at_ns: Option<u64>,
    analog: Option<Analog>,
    module_analog: Option<ModuleAnalog>,
}

struct Analog {
    command: Point,
    frequency: Point,
    current: Point,
    rated_hz: f32,
    rated_amps: f32,
    ramp_hz_per_sec: f32,
}

impl Analog {
    fn new(definition: &AnalogDefinition) -> Result<Self, String> {
        let [command, frequency, current] = definition.points()?;
        Ok(Self {
            command,
            frequency,
            current,
            rated_hz: definition.rated_hz,
            rated_amps: definition.rated_amps,
            ramp_hz_per_sec: definition.ramp_hz_per_sec,
        })
    }

    fn observe(runner: &ScanRunner, point: &Point) -> Result<f32, String> {
        let words = runner
            .observe_end(std::slice::from_ref(&point.range))?
            .pop()
            .ok_or("送風機のアナログ信号を取得できません")??;
        if let [low, high] = words.as_slice() {
            let value = f32::from_bits(u32::from(*low) | u32::from(*high) << 16);
            if value.is_finite() {
                return Ok(value);
            }
        }
        Err(format!(
            "送風機のアナログ信号が有限のREALではありません: {}",
            point.name
        ))
    }

    fn inputs(
        &self,
        runner: &ScanRunner,
        running: bool,
        frozen: bool,
        elapsed_ns: u64,
    ) -> Result<[DeviceWrite; 2], String> {
        let (frequency, current) = if !running {
            (0.0, 0.0)
        } else if frozen {
            (
                Self::observe(runner, &self.frequency)?,
                Self::observe(runner, &self.current)?,
            )
        } else {
            let target = Self::observe(runner, &self.command)?.clamp(0.0, self.rated_hz);
            let previous = Self::observe(runner, &self.frequency)?.clamp(0.0, self.rated_hz);
            let delta =
                (f64::from(self.ramp_hz_per_sec) * elapsed_ns as f64 / 1_000_000_000.0) as f32;
            let frequency = previous + (target - previous).clamp(-delta, delta);
            (frequency, (frequency / self.rated_hz) * self.rated_amps)
        };
        Ok([
            self.frequency.write(&json!(frequency))?,
            self.current.write(&json!(current))?,
        ])
    }
}

impl Fan {
    pub fn new(definition: &Definition) -> Result<Self, String> {
        Ok(Self {
            command: Point::parse(&definition.command)?,
            feedback: Point::parse(&definition.feedback)?,
            delay_ns: definition.delay_ms * 1_000_000,
            started_at_ns: None,
            analog: definition.analog.as_ref().map(Analog::new).transpose()?,
            module_analog: definition
                .module_analog
                .as_ref()
                .map(ModuleAnalog::new)
                .transpose()?,
        })
    }

    pub fn has_analog(&self) -> bool {
        self.analog.is_some() || self.module_analog.is_some()
    }

    pub fn check_input(&self, point: &Point) -> Result<(), String> {
        self.check_input_range(
            &point.range.area,
            point.range.start,
            point.range.points as u32,
        )
    }

    pub fn check_trial_input(&self, doc: &TrialIr, input: &gx3sim_ir::Input) -> Result<(), String> {
        let operand = &input.operand;
        let count = match input.type_code.as_str() {
            "Ar64" => 4,
            "Ar32" | "A32" | "A32s" => 2,
            _ => 1,
        };
        if let Ok(point) = Point::parse(operand) {
            return self.check_input_range(&point.range.area, point.range.start, count);
        }
        if let Some((area, address)) = doc.label_device_aliases.get(operand) {
            return self.check_input_range(area, *address, count);
        }
        if doc.labels.declarations.contains_key(operand) {
            return Ok(());
        }
        Err(format!(
            "設備モデルと開始時・時刻指定入力の割付を照合できません: {operand}"
        ))
    }

    fn check_input_range(&self, area: &str, address: u32, count: u32) -> Result<(), String> {
        if self.feedback.range.area == area && self.feedback.range.start == address {
            return Err(format!(
                "運転アンサー {} は設備モデルが駆動します。入力の割付が重複しています",
                self.feedback.name
            ));
        }
        if let Some(analog) = &self.analog {
            for output in [&analog.frequency, &analog.current] {
                if output.range.area == area
                    && address <= output.range.start + 1
                    && output.range.start <= address.saturating_add(count - 1)
                {
                    return Err(format!(
                        "アナログ応答 {} は設備モデルが駆動します。入力の割付が重複しています",
                        output.name
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn input(
        &self,
        runner: &ScanRunner,
        previous_ns: Option<u64>,
        time_ns: u64,
        faults: Faults,
    ) -> Result<(Option<u64>, Vec<DeviceWrite>, Vec<ModuleWordWrite>), String> {
        let started = if let Some(previous_ns) = previous_ns {
            let command = runner
                .observe_end(std::slice::from_ref(&self.command.range))?
                .pop()
                .ok_or("送風機の指令を取得できません")?;
            (command?.as_slice() == [1]).then_some(self.started_at_ns.unwrap_or(previous_ns))
        } else {
            None
        };
        // The sensor can fail independently of the fan's startup.
        let on =
            !faults.fan_stuck_off && started.is_some_and(|start| time_ns - start >= self.delay_ns);
        let mut writes = vec![self.feedback.write(&json!(on))?];
        if let Some(analog) = &self.analog {
            writes.extend(analog.inputs(
                runner,
                on,
                faults.fan_analog_frozen,
                time_ns - previous_ns.unwrap_or(time_ns),
            )?);
        }
        let module_writes = self
            .module_analog
            .as_ref()
            .map(|module| {
                module.inputs(
                    runner,
                    on,
                    faults.fan_analog_frozen,
                    time_ns - previous_ns.unwrap_or(time_ns),
                )
            })
            .transpose()?
            .unwrap_or_default();
        Ok((started, writes, module_writes))
    }
}
