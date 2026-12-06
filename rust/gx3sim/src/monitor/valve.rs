use super::Point;
use gx3sim_engine::scan_boundary::{DeviceWrite, ScanRunner};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Definition {
    pub version: u8,
    pub command: String,
    pub opening: String,
    pub measurement: String,
    pub travel_ms: u32,
    pub measurement_min: f32,
    pub measurement_max: f32,
}

impl Definition {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut definition: Self = serde_json::from_str(text)
            .map_err(|error| format!("バルブ設定のJSONが不正です: {error}"))?;
        if definition.version != 1 || definition.travel_ms == 0 || definition.travel_ms > 600_000 {
            return Err("バルブ設定の版は1、全開時間は1〜600000 msを指定してください".into());
        }
        if !definition.measurement_min.is_finite()
            || !definition.measurement_max.is_finite()
            || definition.measurement_min > definition.measurement_max
        {
            return Err("計測値の下限・上限には昇順の有限値を指定してください".into());
        }
        let valve = Valve::new(&definition)?;
        definition.command = valve.command.name;
        definition.opening = valve.opening.name;
        definition.measurement = valve.measurement.name;
        Ok(definition)
    }

    pub fn watch_names(&self) -> [&str; 3] {
        [&self.command, &self.opening, &self.measurement]
    }
}

pub(super) struct Valve {
    command: Point,
    opening: Point,
    measurement: Point,
    travel_ns: u64,
    min: f32,
    max: f32,
}

impl Valve {
    pub fn new(definition: &Definition) -> Result<Self, String> {
        let real = |name: &str| {
            let point = Point::parse(name)?;
            if !matches!(point.range.area.as_str(), "D" | "W")
                || !point.name.ends_with(":E")
                || point.range.start == u32::MAX
            {
                return Err(format!(
                    "バルブの信号はD・WのREALを指定してください: {name}"
                ));
            }
            Ok(point)
        };
        let [command, opening, measurement] = [
            real(&definition.command)?,
            real(&definition.opening)?,
            real(&definition.measurement)?,
        ];
        if command.overlaps(&opening)
            || command.overlaps(&measurement)
            || opening.overlaps(&measurement)
        {
            return Err("開度指令・実開度・計測値のREAL範囲が重複しています".into());
        }
        Ok(Self {
            command,
            opening,
            measurement,
            travel_ns: u64::from(definition.travel_ms) * 1_000_000,
            min: definition.measurement_min,
            max: definition.measurement_max,
        })
    }

    pub fn check_input(&self, area: &str, start: u32, count: u32) -> Result<(), String> {
        for point in [&self.opening, &self.measurement] {
            if point.range.area == area
                && start < point.range.start.saturating_add(2)
                && point.range.start < start.saturating_add(count)
            {
                return Err(format!(
                    "{} はバルブが駆動します。入力の割付が重複しています",
                    point.name
                ));
            }
        }
        Ok(())
    }

    pub fn inputs(
        &self,
        runner: &ScanRunner,
        elapsed_ns: Option<u64>,
        frozen: bool,
    ) -> Result<[DeviceWrite; 2], String> {
        let observe = |point: &Point| {
            let words = runner
                .observe_end(std::slice::from_ref(&point.range))?
                .pop()
                .ok_or("バルブの信号を取得できません")??;
            if let [low, high] = words.as_slice() {
                let value = f32::from_bits(u32::from(*low) | u32::from(*high) << 16);
                if value.is_finite() {
                    return Ok(value);
                }
            }
            Err(format!(
                "バルブの信号が有限のREALではありません: {}",
                point.name
            ))
        };
        let opening = if let Some(elapsed_ns) = elapsed_ns {
            let previous = observe(&self.opening)?.clamp(0.0, 100.0);
            if frozen {
                previous
            } else {
                let target = observe(&self.command)?.clamp(0.0, 100.0);
                let step = (100.0 * (elapsed_ns as f64 / self.travel_ns as f64).min(1.0)) as f32;
                previous + (target - previous).clamp(-step, step)
            }
        } else {
            0.0
        };
        let fraction = f64::from(opening) / 100.0;
        let measurement = f64::from(self.min) * (1.0 - fraction) + f64::from(self.max) * fraction;
        Ok([
            self.opening.write(&json!(opening))?,
            self.measurement.write(&json!(measurement as f32))?,
        ])
    }
}
