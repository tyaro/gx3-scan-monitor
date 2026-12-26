//! A simulated field device driven by the previous PLC END.
use super::Point;
use gx3sim_engine::scan_boundary::{DeviceWrite, ModuleWordWrite, ScanRunner};
use gx3sim_ir::TrialIr;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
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
    /// Further bit answers returned automatically from PLC outputs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub answers: Vec<AnswerDefinition>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AnswerDefinition {
    pub command: String,
    pub feedback: String,
    pub delay_ms: u64,
}

const ANSWER_LIMIT: usize = 32;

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

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum AnswerFault {
    StuckOff,
    StuckOn,
}

/// Injected faults. The primary answer keeps its flat flags; further answers
/// are keyed by their feedback address.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub(super) struct Faults {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub fan_stuck_off: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub fan_stuck_on: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub fan_analog_frozen: bool,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub fan_answer_faults: BTreeMap<String, AnswerFault>,
}

impl Faults {
    pub fn primary(&self) -> Option<AnswerFault> {
        if self.fan_stuck_off {
            Some(AnswerFault::StuckOff)
        } else if self.fan_stuck_on {
            Some(AnswerFault::StuckOn)
        } else {
            None
        }
    }

    pub fn set_primary(&mut self, fault: Option<AnswerFault>) {
        self.fan_stuck_off = fault == Some(AnswerFault::StuckOff);
        self.fan_stuck_on = fault == Some(AnswerFault::StuckOn);
    }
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
        definition.feedback = feedback.name.clone();
        if let Some(running) = &mut definition.running {
            *running = Self::plc_output(running)?.name;
        }
        if definition.answers.len() > ANSWER_LIMIT {
            return Err(format!("追加の運転アンサーは{ANSWER_LIMIT}件までです"));
        }
        let mut feedbacks = vec![feedback];
        for answer in &mut definition.answers {
            if answer.delay_ms > 60_000 {
                return Err("始動遅れは0〜60000 msで指定してください".into());
            }
            answer.command = Self::plc_output(&answer.command)?.name;
            let point = Point::parse(&answer.feedback)?;
            if point.range.area != "X" {
                return Err("運転アンサーの書込先にはXのビット番地を指定してください".into());
            }
            if feedbacks.iter().any(|other| other.overlaps(&point)) {
                return Err(format!(
                    "運転アンサーの書込先が重複しています: {}",
                    point.name
                ));
            }
            answer.feedback = point.name.clone();
            feedbacks.push(point);
        }
        if let Some(running) = &definition.running {
            let commands = std::iter::once(&definition.command)
                .chain(definition.answers.iter().map(|answer| &answer.command));
            if commands.into_iter().any(|command| command == running) {
                return Err("運転指令とPLC取込値には異なる番地を指定してください".into());
            }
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
            .chain(
                self.answers
                    .iter()
                    .flat_map(|answer| [answer.command.as_str(), answer.feedback.as_str()]),
            )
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

        // Trial inputs on labels, here a member of a structure on a bit of a word.
        let mut doc: TrialIr =
            serde_json::from_str(include_str!("../../../gx3sim-engine/tests/fixtures/relay.json")).unwrap();
        let member = "I{b=l{id=_lid/1/1}:m=pl{id=_lid/2/1}}";
        let input: gx3sim_ir::Input =
            serde_json::from_value(serde_json::json!({ "operand": member, "type": "Abl", "value": 1 })).unwrap();
        for (word, free) in [(101, true), (103, false), (105, false), (106, true)] {
            doc.label_bit_aliases = [(member.to_owned(), ("D".to_owned(), word, 5))].into();
            assert_eq!(fan.check_trial_input(&doc, &input).is_ok(), free, "D{word}.5");
        }
    }

    const TWO_ANSWERS: &str = r#"{"version":1,"command":"Y70","feedback":"X50","delay_ms":400,
        "answers":[{"command":"y072","feedback":"x055","delay_ms":200}]}"#;

    /// Steps a fan through 100 ms ENDs and returns the answers of each END.
    fn run(fan: &mut Fan, faults: &Faults, commands: &[[bool; 2]], from_ns: u64) -> Vec<Vec<bool>> {
        commands
            .iter()
            .enumerate()
            .map(|(index, commands)| {
                let time_ns = from_ns + index as u64 * 100_000_000;
                let previous = time_ns.checked_sub(100_000_000);
                let response = fan.respond(commands, previous, time_ns, faults);
                fan.started_at_ns = response.started;
                response.feedback
            })
            .collect()
    }

    #[test]
    fn definitions_without_answers_load_unchanged() {
        let config = r#"{"version":1,"command":"Y0","feedback":"X1","delay_ms":400}"#;
        let definition = Definition::parse(config).unwrap();
        assert!(definition.answers.is_empty());
        assert_eq!(
            serde_json::to_string(&definition)
                .unwrap()
                .contains("answers"),
            false
        );
        assert_eq!(
            Fan::new(&definition)
                .unwrap()
                .feedback_names()
                .collect::<Vec<_>>(),
            ["X1"]
        );
    }

    #[test]
    fn further_answers_follow_their_own_command_and_delay() {
        let definition = Definition::parse(TWO_ANSWERS).unwrap();
        assert_eq!(
            definition.watch_names().collect::<Vec<_>>(),
            ["Y70", "X50", "Y72", "X55"]
        );
        let mut fan = Fan::new(&definition).unwrap();
        assert!(fan.check_input(&Point::parse("X55").unwrap()).is_err());
        let on = [true, true];
        let answers = run(
            &mut fan,
            &Faults::default(),
            &[on, on, on, on, on, on, [false, false]],
            0,
        );
        let primary: Vec<_> = answers.iter().map(|a| a[0]).collect();
        let second: Vec<_> = answers.iter().map(|a| a[1]).collect();
        // The command counts from the END before the first observed ON.
        assert_eq!(primary, [false, false, false, false, true, true, false]);
        assert_eq!(second, [false, false, true, true, true, true, false]);
    }

    #[test]
    fn duplicate_or_overlapping_feedback_is_rejected() {
        for invalid in [
            TWO_ANSWERS.replace("x055", "X50"),
            TWO_ANSWERS.replace("x055", "D55"),
            TWO_ANSWERS.replace("y072", "X72"),
            TWO_ANSWERS.replace("200", "60001"),
            TWO_ANSWERS.replace("\"delay_ms\":200", "\"delay_ms\":200,\"extra\":1"),
            TWO_ANSWERS.replace("\"delay_ms\":400", "\"delay_ms\":400,\"running\":\"Y72\""),
        ] {
            assert!(Definition::parse(&invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn stuck_on_keeps_an_answer_on_after_stop_until_recovered() {
        let mut fan = Fan::new(&Definition::parse(TWO_ANSWERS).unwrap()).unwrap();
        let mut faults = Faults::default();
        let on = [true, true];
        run(&mut fan, &faults, &[on, on, on, on, on, on], 0);
        let index = fan.answer_index(Some("x55")).unwrap();
        assert_eq!(index, 1);
        fan.set_fault(&mut faults, index, Some(AnswerFault::StuckOn));
        assert_eq!(
            serde_json::to_value(&faults).unwrap(),
            json!({"fan_answer_faults": {"X55": "stuck_on"}})
        );
        let off = [false, false];
        let answers = run(&mut fan, &faults, &[off, off], 600_000_000);
        assert_eq!(answers, [[false, true], [false, true]]);
        fan.set_fault(&mut faults, index, None);
        assert_eq!(faults, Faults::default());
        assert_eq!(
            run(&mut fan, &faults, &[off], 800_000_000),
            [[false, false]]
        );
    }

    #[test]
    fn faults_target_one_answer_and_default_to_the_primary() {
        let fan = Fan::new(&Definition::parse(TWO_ANSWERS).unwrap()).unwrap();
        let mut faults = Faults::default();
        assert!(fan.answer_index(Some("X56")).is_err());
        fan.set_fault(
            &mut faults,
            fan.answer_index(None).unwrap(),
            Some(AnswerFault::StuckOff),
        );
        fan.set_fault(&mut faults, 1, Some(AnswerFault::StuckOff));
        fan.set_fault(&mut faults, 0, Some(AnswerFault::StuckOn));
        assert!(faults.fan_stuck_on && !faults.fan_stuck_off);
        assert_eq!(fan.fault(&faults, 1), Some(AnswerFault::StuckOff));
        fan.check_faults(&faults).unwrap();
        // Start jam on the second answer, stop jam on the primary.
        let response = fan.respond(&[false, true], Some(0), 1_000_000_000, &faults);
        assert_eq!(response.feedback, [true, false]);
        assert!(
            !response.primary_running,
            "a stuck-on sensor does not start the fan"
        );
        let mut unknown = faults.clone();
        unknown
            .fan_answer_faults
            .insert("X50".into(), AnswerFault::StuckOn);
        assert!(fan.check_faults(&unknown).is_err());
    }
}

pub(super) struct Fan {
    /// The primary answer comes first.
    answers: Vec<Answer>,
    /// When each answer's command was first seen ON, in answer order.
    pub started_at_ns: Vec<Option<u64>>,
    analog: Option<Analog>,
    module_analog: Option<ModuleAnalog>,
}

struct Answer {
    command: Point,
    feedback: Point,
    delay_ns: u64,
}

/// One END's answer evaluation, before the writes are built.
struct Response {
    started: Vec<Option<u64>>,
    /// Whether the primary fan is really running (drives the analog parts).
    primary_running: bool,
    feedback: Vec<bool>,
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
        let primary = Answer {
            command: Point::parse(&definition.command)?,
            feedback: Point::parse(&definition.feedback)?,
            delay_ns: definition.delay_ms * 1_000_000,
        };
        let answers = std::iter::once(Ok(primary))
            .chain(definition.answers.iter().map(|answer| {
                Ok(Answer {
                    command: Point::parse(&answer.command)?,
                    feedback: Point::parse(&answer.feedback)?,
                    delay_ns: answer.delay_ms * 1_000_000,
                })
            }))
            .collect::<Result<Vec<_>, String>>()?;
        Ok(Self {
            started_at_ns: vec![None; answers.len()],
            answers,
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
        if let Some((area, address)) = doc.assigned_device(operand) {
            return self.check_input_range(area, address, count);
        }
        if doc.labels.declarations.contains_key(operand) {
            return Ok(());
        }
        Err(format!(
            "設備モデルと開始時・時刻指定入力の割付を照合できません: {operand}"
        ))
    }

    fn check_input_range(&self, area: &str, address: u32, count: u32) -> Result<(), String> {
        for answer in &self.answers {
            let feedback = &answer.feedback;
            if feedback.range.area == area
                && address <= feedback.range.start
                && feedback.range.start <= address.saturating_add(count - 1)
            {
                return Err(format!(
                    "運転アンサー {} は設備モデルが駆動します。入力の割付が重複しています",
                    feedback.name
                ));
            }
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

    /// Feedback addresses in answer order; the primary answer comes first.
    pub fn feedback_names(&self) -> impl Iterator<Item = &str> {
        self.answers
            .iter()
            .map(|answer| answer.feedback.name.as_str())
    }

    pub fn reset_started(&mut self) {
        self.started_at_ns
            .iter_mut()
            .for_each(|start| *start = None);
    }

    /// Resolves a fault target; `None` is the primary answer.
    pub fn answer_index(&self, feedback: Option<&str>) -> Result<usize, String> {
        let Some(raw) = feedback else {
            return Ok(0);
        };
        let name = Point::parse(raw)
            .map(|point| point.name)
            .unwrap_or_else(|_| raw.to_owned());
        self.answers
            .iter()
            .position(|answer| answer.feedback.name == name)
            .ok_or_else(|| format!("設備モデルにない運転アンサーです: {raw}"))
    }

    pub fn fault(&self, faults: &Faults, index: usize) -> Option<AnswerFault> {
        if index == 0 {
            faults.primary()
        } else {
            faults
                .fan_answer_faults
                .get(&self.answers[index].feedback.name)
                .copied()
        }
    }

    pub fn set_fault(&self, faults: &mut Faults, index: usize, fault: Option<AnswerFault>) {
        if index == 0 {
            faults.set_primary(fault);
            return;
        }
        let name = self.answers[index].feedback.name.clone();
        match fault {
            Some(fault) => faults.fan_answer_faults.insert(name, fault),
            None => faults.fan_answer_faults.remove(&name),
        };
    }

    /// Checks faults read back from a saved state against this model.
    pub fn check_faults(&self, faults: &Faults) -> Result<(), String> {
        let extra = |name: &String| self.answer_index(Some(name)).is_ok_and(|index| index != 0);
        if faults.fan_stuck_off && faults.fan_stuck_on
            || !faults.fan_answer_faults.keys().all(extra)
        {
            return Err("状態ファイルの運転アンサーの故障が設備モデルと一致しません".into());
        }
        Ok(())
    }

    /// Answer i is ON once its command has stayed ON for its delay and goes
    /// OFF as soon as the command is OFF; a fault overrides the sensor only.
    fn respond(
        &self,
        commands: &[bool],
        previous_ns: Option<u64>,
        time_ns: u64,
        faults: &Faults,
    ) -> Response {
        let started: Vec<_> = self
            .answers
            .iter()
            .enumerate()
            .map(|(index, _)| {
                let previous_ns = previous_ns?;
                commands[index].then_some(self.started_at_ns[index].unwrap_or(previous_ns))
            })
            .collect();
        let running: Vec<_> = self
            .answers
            .iter()
            .zip(&started)
            .map(|(answer, start)| start.is_some_and(|start| time_ns - start >= answer.delay_ns))
            .collect();
        let feedback = running
            .iter()
            .enumerate()
            .map(|(index, running)| match self.fault(faults, index) {
                Some(AnswerFault::StuckOff) => false,
                Some(AnswerFault::StuckOn) => true,
                None => *running,
            })
            .collect();
        // A stuck-off sensor also hides the analog return; a stuck-on sensor
        // does not start the fan, so the analog return follows the command.
        let primary_running = running[0] && !faults.fan_stuck_off;
        Response {
            started,
            primary_running,
            feedback,
        }
    }

    pub fn input(
        &self,
        runner: &ScanRunner,
        previous_ns: Option<u64>,
        time_ns: u64,
        faults: &Faults,
    ) -> Result<(Vec<Option<u64>>, Vec<DeviceWrite>, Vec<ModuleWordWrite>), String> {
        let commands = if previous_ns.is_some() {
            let ranges: Vec<_> = self
                .answers
                .iter()
                .map(|answer| answer.command.range.clone())
                .collect();
            runner
                .observe_end(&ranges)?
                .into_iter()
                .map(|words| Ok(words?.as_slice() == [1]))
                .collect::<Result<Vec<_>, String>>()?
        } else {
            vec![false; self.answers.len()]
        };
        if commands.len() != self.answers.len() {
            return Err("送風機の指令を取得できません".into());
        }
        let response = self.respond(&commands, previous_ns, time_ns, faults);
        let on = response.primary_running;
        let mut writes = self
            .answers
            .iter()
            .zip(&response.feedback)
            .map(|(answer, on)| answer.feedback.write(&json!(on)))
            .collect::<Result<Vec<_>, _>>()?;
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
        Ok((response.started, writes, module_writes))
    }
}
