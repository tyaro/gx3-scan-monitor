//! Single-PLC monitor session. The owner loop serializes commands and scanning.
use super::{
    checkpoint, device_monitor, fan::{AnswerFault, Fan, Faults}, history::History, reject_selection, Circuits, Message,
};
use crate::slmp::{RemoteControl, RunClear, REMOTE_STATE};
use gx3sim_engine::scan_boundary::{AccessUnit, DeviceRange, DeviceWrite, ScanIo, ScanRunner};
use gx3sim_engine::Engine;
use gx3sim_ir::TrialIr;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;

pub(crate) struct Point {
    pub name: String,
    kind: &'static str,
    pub(crate) range: DeviceRange,
}

impl Point {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let raw = raw.to_ascii_uppercase();
        let (base, suffix) = raw
            .split_once(':')
            .map_or((raw.as_str(), None), |(base, suffix)| (base, Some(suffix)));
        if let Some(point) = Self::long_register(base, suffix) {
            return point.ok_or_else(|| format!("監視点の型が未対応です: {raw}"));
        }
        let device = gx3sim_reader::device::parse(base)
            .ok_or_else(|| format!("監視番地が不正です: {raw}"))?;
        let (kind, points, unit) = match (device.bit, suffix) {
            (true, None) => ("bool", 1, AccessUnit::Bit),
            (false, None | Some("U")) => ("u16", 1, AccessUnit::Word),
            (false, Some("S")) => ("i16", 1, AccessUnit::Word),
            (false, Some("D")) => ("i32", 2, AccessUnit::Word),
            (false, Some("UD")) => ("u32", 2, AccessUnit::Word),
            (false, Some("E")) => ("f32", 2, AccessUnit::Word),
            _ => return Err(format!("監視点の型が未対応です: {raw}")),
        };
        let name = match suffix {
            Some(suffix @ ("E" | "S" | "D" | "UD")) => format!("{}:{suffix}", device.name()),
            _ => device.name(),
        };
        Ok(Self {
            name,
            kind,
            range: DeviceRange {
                area: device.area.into(),
                start: device.address,
                points,
                unit,
            },
        })
    }

    /// `LZ0`, always a signed 32-bit value: `None` for another device, `Some(None)` for a type or
    /// number a long index register does not have.
    fn long_register(base: &str, suffix: Option<&str>) -> Option<Option<Self>> {
        let digits = base.strip_prefix("LZ")?;
        if digits.is_empty() || !digits.bytes().all(|digit| digit.is_ascii_digit()) {
            return None;
        }
        let point = || {
            let number = digits.parse().ok().filter(|_| matches!(suffix, None | Some("D")))?;
            let range = DeviceRange::long_register(number)?;
            Some(Self { name: format!("LZ{number}"), kind: "i32", range })
        };
        Some(point())
    }

    /// `ZR0-ZR10239`: one contiguous word range, inclusive, for SLMP write permission.
    pub fn parse_span(raw: &str) -> Result<Self, String> {
        const SPAN_LIMIT: usize = 1 << 20;
        let raw = raw.to_ascii_uppercase();
        let invalid = || format!("書込み範囲は 先頭-末尾 の形で、同じ種類のワードデバイスを指定してください: {raw}");
        let (first, last) = raw.split_once('-').ok_or_else(invalid)?;
        let first = gx3sim_reader::device::parse(first).ok_or_else(invalid)?;
        let last = gx3sim_reader::device::parse(last).ok_or_else(invalid)?;
        if first.bit || last.bit || first.area != last.area {
            return Err(invalid());
        }
        let points = last
            .address
            .checked_sub(first.address)
            .and_then(|offset| usize::try_from(offset).ok())
            .map(|offset| offset + 1)
            .filter(|points| *points <= SPAN_LIMIT)
            .ok_or_else(|| format!("書込み範囲は先頭から末尾へ{SPAN_LIMIT}ワードまでです: {raw}"))?;
        Ok(Self {
            name: format!("{}-{}", first.name(), last.name()),
            kind: "u16",
            range: DeviceRange {
                area: first.area.into(),
                start: first.address,
                points,
                unit: AccessUnit::Word,
            },
        })
    }

    /// SM and SB stand for states the trial has no source for (a self-diagnosis error, a low
    /// battery, a link error). The clock relays (SM210-SM213) and the relays the simulator
    /// drives itself (SM400-SM413) are not inputs.
    pub fn validate_input(&self) -> Result<(), String> {
        let driven = self.range.area == "SM" && matches!(self.range.start, 210..=213 | 400..=413);
        if !driven
            && matches!(self.range.area.as_str(), "X" | "M" | "B" | "SB" | "SM" | "D" | "W" | "ZR" | "SW")
            && self
                .range
                .start
                .checked_add(self.range.points as u32 - 1)
                .is_some()
        {
            Ok(())
        } else {
            Err(format!("手動入力に指定できない番地です: {}", self.name))
        }
    }

    /// SLMP may also write the clock set data (SD210-SD216) and the clock relays a client
    /// requests (SM210 set, SM213 read), so a hub can set the PLC clock directly.
    pub fn validate_slmp_write(&self) -> Result<(), String> {
        let last = self.range.start.saturating_add(self.range.points as u32 - 1);
        let clock = match self.range.area.as_str() {
            "SD" => (210..=216).contains(&self.range.start) && last <= 216,
            "SM" => self.range.points == 1 && matches!(self.range.start, 210 | 213),
            _ => false,
        };
        if clock {
            Ok(())
        } else {
            self.validate_input()
                .map_err(|_| format!("SLMPで書き込めない番地です（入力に使える番地か、SD210〜SD216・SM210・SM213）: {}", self.name))
        }
    }

    pub fn overlaps(&self, other: &Self) -> bool {
        let last = self
            .range
            .start
            .saturating_add(self.range.points as u32 - 1);
        let other_last = other
            .range
            .start
            .saturating_add(other.range.points as u32 - 1);
        self.range.area == other.range.area
            && self.range.start <= other_last
            && other.range.start <= last
    }

    pub(crate) fn value(&self, words: Result<Vec<u16>, String>) -> Value {
        let result = words.and_then(|words| match (self.kind, words.as_slice()) {
            ("bool", [bit]) => Ok(json!(*bit != 0)),
            ("u16", [word]) => Ok(json!(word)),
            ("i16", [word]) => Ok(json!(*word as i16)),
            ("i32", [low, high]) => Ok(json!((u32::from(*low) | (u32::from(*high) << 16)) as i32)),
            ("u32", [low, high]) => Ok(json!(u32::from(*low) | (u32::from(*high) << 16))),
            ("f32", [low, high]) => {
                let value = f32::from_bits(u32::from(*low) | (u32::from(*high) << 16));
                if value.is_finite() {
                    Ok(json!(value))
                } else {
                    Err("finite_real_required".into())
                }
            }
            _ => Err("unexpected_device_width".into()),
        });
        match result {
            Ok(value) => json!({"name": self.name, "type": self.kind, "value": value}),
            Err(reason) => json!({"name": self.name, "type": self.kind, "reason": reason}),
        }
    }

    pub(crate) fn write(&self, value: &Value) -> Result<DeviceWrite, String> {
        let values = match self.kind {
            "bool" => value.as_bool().map(|bit| vec![u16::from(bit)]),
            "u16" => value
                .as_u64()
                .and_then(|word| u16::try_from(word).ok())
                .map(|word| vec![word]),
            "i16" => value
                .as_i64()
                .and_then(|word| i16::try_from(word).ok())
                .map(|word| vec![word as u16]),
            "i32" => value
                .as_i64()
                .and_then(|word| i32::try_from(word).ok())
                .map(|word| vec![word as u16, (word >> 16) as u16]),
            "u32" => value
                .as_u64()
                .and_then(|word| u32::try_from(word).ok())
                .map(|word| vec![word as u16, (word >> 16) as u16]),
            "f32" => value
                .as_f64()
                .map(|x| x as f32)
                .filter(|x| x.is_finite())
                .map(|x| {
                    let bits = x.to_bits();
                    vec![bits as u16, (bits >> 16) as u16]
                }),
            _ => None,
        }
        .ok_or_else(|| format!("{} に {} の値を指定してください", self.name, self.kind))?;
        Ok(DeviceWrite {
            area: self.range.area.clone(),
            start: self.range.start,
            unit: self.range.unit,
            values,
        })
    }
}

#[derive(Clone, Serialize)]
pub(crate) struct View {
    run_id: u8,
    pub(super) project_id: Option<u64>,
    pub(super) generation: u64,
    cursor: Option<u64>,
    end: Option<usize>,
    state: &'static str,
    scan_ms: Option<f64>,
    diagnostic: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    latest_operation_warning: Option<WarningAtEnd>,
    frame: Option<Arc<Frame>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fc_trace: Option<Arc<gx3sim_engine::fc_trace::Trace>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    address_trace: Option<Arc<gx3sim_engine::AddressTrace>>,
    manual_inputs: Vec<String>,
    manual_input_types: BTreeMap<String, &'static str>,
    pending_inputs: Vec<Input>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scenario: Option<super::scenario::Progress>,
    #[serde(flatten)]
    fan_faults: Faults,
    checkpoint_available: bool,
}

impl View {
    pub fn loading() -> Self {
        Self {
            run_id: 1,
            project_id: None,
            generation: 0,
            cursor: None,
            end: None,
            state: "loading",
            scan_ms: None,
            diagnostic: None,
            latest_operation_warning: None,
            frame: None,
            fc_trace: None,
            address_trace: None,
            manual_inputs: vec![],
            manual_input_types: BTreeMap::new(),
            pending_inputs: vec![],
            scenario: None,
            fan_faults: Faults::default(),
            checkpoint_available: false,
        }
    }

    pub fn is_available(&self) -> bool {
        matches!(self.state, "paused" | "running" | "failed")
    }

    pub(super) fn idle() -> Self {
        Self {
            state: "idle",
            ..Self::loading()
        }
    }

    pub(super) fn select(id: u64, generation: u64) -> Self {
        Self {
            project_id: Some(id),
            generation,
            ..Self::loading()
        }
    }

    pub(super) fn unavailable(mut self, error: String) -> Self {
        self.state = "unavailable";
        self.diagnostic = Some(error);
        self
    }
}

#[derive(Clone, Serialize)]
pub(super) struct WarningAtEnd {
    pub end: usize,
    #[serde(flatten)]
    pub warnings: gx3sim_engine::OperationWarnings,
}

#[derive(Clone, Serialize)]
struct Frame {
    version: u8,
    run_id: u8,
    generation: u64,
    station_id: u8,
    cursor: u64,
    end: usize,
    virtual_time_ns: u64,
    applied_through: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    digest: Option<String>,
    #[serde(flatten)]
    fan_faults: Faults,
    points: Vec<Value>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Input {
    pub(super) name: String,
    pub(super) value: Value,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Command {
    generation: u64,
    expected_cursor: Option<u64>,
    op_id: String,
    action: Action,
    #[serde(default)]
    inputs: Vec<Input>,
    #[serde(default)]
    trace_fc: Option<String>,
    #[serde(default)]
    trace_addresses: bool,
    /// Target answer of a fan sensor fault; absent means the primary answer.
    #[serde(default)]
    feedback: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Action {
    Step,
    Run,
    Pause,
    Reset,
    Restart,
    Reserve,
    FanStuckOff,
    FanStuckOn,
    FanRecover,
    FanFreezeAnalog,
    FanRecoverAnalog,
}

pub(crate) type Reply = Result<View, Box<(String, View)>>;
pub(crate) struct Session {
    doc: TrialIr,
    profile: [u8; 32],
    runner: ScanRunner,
    points: Vec<Point>,
    ranges: Vec<DeviceRange>,
    history: History,
    manual: Vec<Point>,
    reserved: BTreeMap<String, Input>,
    scenario: Option<super::scenario::Scenario>,
    receipts: VecDeque<(Command, Reply)>,
    view: View,
    period: Duration,
    timing: bool,
    end_digests: bool,
    device_limits: BTreeMap<String, u32>,
    watch_labels: Option<gx3sim_reader::input_labels::InputLabels>,
    // Labels published to SLMP label access, set on every runner this session installs.
    slmp_labels: Vec<(String, String, &'static str)>,
    pub(super) fan: Option<Fan>,
    pub(super) valve: Option<super::valve::Valve>,
    pub(super) sample_controls: bool,
    loopback_socket: Option<super::LoopbackSocket>,
}

impl Session {
    pub(super) fn io(&self) -> ScanIo {
        self.runner.io()
    }

    pub(super) fn configure_loopback_socket(&mut self, socket: super::LoopbackSocket) -> Result<(), String> {
        self.runner.configure_loopback_socket(socket.0, socket.1, socket.2)?;
        self.loopback_socket = Some(socket);
        Ok(())
    }

    pub fn new(
        doc: TrialIr,
        points: Vec<Point>,
        manual: Vec<Point>,
        circuits: &Circuits,
        profile: [u8; 32],
        timing: bool,
        end_digests: bool,
    ) -> Result<Self, String> {
        let period = Duration::try_from_secs_f64(doc.trial.scan_ms / 1000.0)
            .ok()
            .filter(|d| !d.is_zero())
            .ok_or("スキャン周期が範囲外です")?;
        let runner = ScanRunner::new(Engine::new(&doc)?);
        let mut ranges: Vec<_> = points.iter().map(|point| point.range.clone()).collect();
        let history = History::new(&points, circuits, &mut ranges);
        let view = View {
            state: "paused",
            scan_ms: Some(doc.trial.scan_ms),
            manual_inputs: manual.iter().map(|point| point.name.clone()).collect(),
            manual_input_types: manual
                .iter()
                .map(|point| (point.name.clone(), point.kind))
                .collect(),
            ..View::loading()
        };
        Ok(Self {
            doc,
            profile,
            runner,
            loopback_socket: None,
            points,
            ranges,
            history,
            manual,
            reserved: BTreeMap::new(),
            scenario: None,
            receipts: VecDeque::new(),
            view,
            period,
            timing,
            end_digests,
            device_limits: BTreeMap::new(),
            watch_labels: None,
            slmp_labels: Vec::new(),
            fan: None,
            valve: None,
            sample_controls: false,
        })
    }

    pub(super) fn load_device_limits(&mut self, path: &std::path::Path) {
        if let Some(archive) = gx3sim_reader::archive::Archive::open(path)
            .ok()
            .filter(|archive| archive.sha256() == self.doc.source.sha256)
        {
            self.device_limits = device_monitor::limits_from_archive(&archive);
            self.watch_labels = gx3sim_reader::input_labels::InputLabels::from_archive(&archive).ok();
        }
    }

    /// Publish every external-access label of the loaded GX3 or IEC XML to SLMP label access.
    pub(super) fn enable_slmp_labels(&mut self, path: &std::path::Path) -> Result<(), String> {
        self.slmp_labels = if crate::project_input::is_plcopen(path) {
            let (sha256, leaves) = gx3sim_reader::plcopen::external_leaves(path)?;
            if sha256 != self.doc.source.sha256 {
                return Err("読み込んでいる間にXMLが変わりました。開き直してください".into());
            }
            leaves
        } else {
            self.watch_labels.as_ref().map(|labels| labels.external_leaves()).unwrap_or_default()
        };
        for skipped in self.runner.set_labels(self.slmp_labels.clone())? {
            eprintln!("SLMPのラベルアクセスから除外しました: {skipped}");
        }
        Ok(())
    }

    fn watch_values(&self, project: u64, generation: u64, rows: &[super::WatchItem]) -> Result<Value, String> {
        if self.view.project_id != Some(project) || self.view.generation != generation {
            return Err("原本または実行世代が変わりました".into());
        }
        let frame = self.view.frame.as_ref().ok_or("最初のスキャンの完了を待っています")?;
        let points = rows.iter().map(|row| {
            self.watch_value(row).unwrap_or_else(|reason| json!({ "reason": reason }))
        }).collect::<Vec<_>>();
        Ok(json!({"project_id":project,"generation":generation,"cursor":frame.cursor,"end":frame.end,"points":points}))
    }

    fn watch_value(&self, row: &super::WatchItem) -> Result<Value, String> {
        let raw = row.name.trim();
        let typed = match row.kind.as_str() {
            "auto" => raw.to_owned(),
            "word" => format!("{raw}:U"),
            "signed_word" => format!("{raw}:S"),
            "dword" => format!("{raw}:UD"),
            "signed_dword" => format!("{raw}:D"),
            "real" => format!("{raw}:E"),
            _ => return Err("未対応のデータ型です".into()),
        };
        if let Ok(point) = Point::parse(&typed) {
            let last = point.range.start.checked_add(point.range.points as u32 - 1)
                .ok_or("番地が範囲外です")?;
            if self.device_limits.get(&point.range.area).is_some_and(|limit| last >= *limit) {
                return Err("CPUのデバイス割付範囲外".into());
            }
            let words = self.runner.observe_end(std::slice::from_ref(&point.range))?
                .into_iter().next().ok_or("確定値を取得できません")?;
            return Ok(point.value(words));
        }
        if row.kind != "auto" {
            return Err("デバイスに対応する型を選んでください。ラベルは自動を使います。".into());
        }
        let labels = self.watch_labels.as_ref().ok_or("監視可能なデバイスまたはラベルを指定してください")?;
        let (operand, code) = labels.resolve(raw)?;
        let kind = match code {
            "Abl" => "bool",
            "A16s" => "i16",
            "A16" => "u16",
            "A32s" => "i32",
            "A32" => "u32",
            "Ar32" => "f32",
            _ => "f64",
        };
        Ok(json!({"name":raw,"type":kind,"label":true,"value":self.runner.observe_label_end(&operand,code)?}))
    }

    fn observe_devices(
        &self,
        project: u64,
        generation: u64,
        range: &device_monitor::Range,
    ) -> Result<Value, String> {
        if self.view.project_id != Some(project) || self.view.generation != generation {
            return Err("原本または実行世代が変わりました".into());
        }
        let frame = self
            .view
            .frame
            .as_ref()
            .ok_or("最初のスキャンの完了を待っています")?;
        let points = range.observe(&self.device_limits, |ranges| {
            self.runner.observe_end(ranges)
        })?;
        Ok(json!({"project_id":project,"generation":generation,
            "end":frame.end,"virtual_time_ns":frame.virtual_time_ns,"cursor":frame.cursor,
            "allocation":range.limit(&self.device_limits),"points":points}))
    }

    pub(super) fn identify(&mut self, view: &View) {
        self.view.project_id = view.project_id;
        self.view.generation = view.generation;
        if let Some(frame) = &mut self.view.frame {
            Arc::make_mut(frame).generation = view.generation;
        }
    }

    fn save_checkpoint(&self, request: checkpoint::SaveRequest) -> Result<Vec<u8>, String> {
        if request.generation != self.view.generation
            || Some(request.expected_cursor) != self.view.cursor
        {
            return Err("実行世代または表示中のENDが変わりました".into());
        }
        let frame = self
            .view
            .frame
            .as_ref()
            .filter(|_| self.view.state == "paused")
            .ok_or("確定ENDで一時停止してから保存してください")?;
        let bookmark = checkpoint::Bookmark {
            profile: self.profile,
            cursor: frame.cursor,
            end: frame.end,
            virtual_time_ns: frame.virtual_time_ns,
            applied_through: frame.applied_through,
            pending_inputs: self.view.pending_inputs.clone(),
            fan_started_at_ns: self.fan.as_ref().and_then(|fan| fan.started_at_ns[0]),
            fan_answer_started_at_ns: self
                .fan
                .as_ref()
                .map(|fan| {
                    fan.feedback_names()
                        .zip(&fan.started_at_ns)
                        .skip(1)
                        .filter_map(|(name, start)| Some((name.to_owned(), (*start)?)))
                        .collect()
                })
                .unwrap_or_default(),
            fan_stuck_off: self.view.fan_faults.fan_stuck_off,
            fan_stuck_off_at_end: frame.fan_faults.fan_stuck_off,
            fan_stuck_on: self.view.fan_faults.fan_stuck_on,
            fan_stuck_on_at_end: frame.fan_faults.fan_stuck_on,
            fan_answer_faults: self.view.fan_faults.fan_answer_faults.clone(),
            fan_answer_faults_at_end: frame.fan_faults.fan_answer_faults.clone(),
            fan_analog_frozen: self.view.fan_faults.fan_analog_frozen,
            fan_analog_frozen_at_end: frame.fan_faults.fan_analog_frozen,
        };
        checkpoint::encode(&bookmark, &self.runner.checkpoint()?)
    }

    pub(super) fn restore_checkpoint(
        &mut self,
        generation: u64,
        file: &[u8],
    ) -> Result<View, String> {
        if generation != self.view.generation {
            return Err("実行世代が変わりました".into());
        }
        if !matches!(self.view.state, "paused" | "failed") {
            return Err("試走を一時停止してから状態を読み込んでください".into());
        }
        let (bookmark, engine) = checkpoint::decode(file)?;
        if bookmark.profile != self.profile {
            return Err("状態ファイルと原本・補助ツリー・試走設定が一致しません".into());
        }
        let next_generation = generation.checked_add(1).ok_or("世代番号の上限")?;
        let reserved = self.validate_inputs(&bookmark.pending_inputs)?;
        let mut runner = ScanRunner::from_checkpoint(&self.doc, engine)?;
        if bookmark.end.checked_add(1) != Some(runner.scan_number())
            || u64::try_from(bookmark.end) != Ok(bookmark.cursor)
            || self.period.as_nanos().checked_mul(bookmark.cursor.into())
                != Some(bookmark.virtual_time_ns.into())
            || bookmark.fan_started_at_ns.is_some_and(|start| {
                self.fan.is_none()
                    || start > bookmark.virtual_time_ns
                    || u128::from(start) % self.period.as_nanos() != 0
            })
            || self.fan.is_none()
                && (bookmark.fan_stuck_off
                    || bookmark.fan_stuck_off_at_end
                    || bookmark.fan_stuck_on
                    || bookmark.fan_stuck_on_at_end
                    || !bookmark.fan_answer_started_at_ns.is_empty())
            || !self.has_analog_equipment()
                && (bookmark.fan_analog_frozen || bookmark.fan_analog_frozen_at_end)
        {
            return Err("状態ファイルの確定ENDまたは仮想時刻が不正です".into());
        }
        let faults = Faults {
            fan_stuck_off: bookmark.fan_stuck_off,
            fan_stuck_on: bookmark.fan_stuck_on,
            fan_analog_frozen: bookmark.fan_analog_frozen,
            fan_answer_faults: bookmark.fan_answer_faults,
        };
        let faults_at_end = Faults {
            fan_stuck_off: bookmark.fan_stuck_off_at_end,
            fan_stuck_on: bookmark.fan_stuck_on_at_end,
            fan_analog_frozen: bookmark.fan_analog_frozen_at_end,
            fan_answer_faults: bookmark.fan_answer_faults_at_end,
        };
        let mut started = Vec::new();
        if let Some(fan) = &self.fan {
            fan.check_faults(&faults)?;
            fan.check_faults(&faults_at_end)?;
            started = fan
                .feedback_names()
                .map(|name| bookmark.fan_answer_started_at_ns.get(name).copied())
                .collect();
            started[0] = bookmark.fan_started_at_ns;
            let known = started.iter().skip(1).flatten().count();
            if known != bookmark.fan_answer_started_at_ns.len()
                || started.iter().skip(1).flatten().any(|start| {
                    *start > bookmark.virtual_time_ns
                        || u128::from(*start) % self.period.as_nanos() != 0
                })
            {
                return Err("状態ファイルの確定ENDまたは仮想時刻が不正です".into());
            }
        } else if !faults.fan_answer_faults.is_empty() || !faults_at_end.fan_answer_faults.is_empty()
        {
            return Err("状態ファイルの運転アンサーの故障が設備モデルと一致しません".into());
        }
        // Exclusions were reported when the labels were first enabled.
        runner.set_labels(self.slmp_labels.clone())?;
        let values = runner.observe_end(&self.ranges)?;
        let digest = self.end_digests.then(|| runner.end_digest()).transpose()?;
        self.runner = runner;
        if let Some(fan) = &mut self.fan {
            fan.started_at_ns = started;
        }
        self.reserved = reserved;
        self.scenario = None;
        self.view.scenario = None;
        self.receipts.clear();
        self.history.clear();
        self.view.generation = next_generation;
        self.view.state = "paused";
        self.view.diagnostic = None;
        self.view.latest_operation_warning = None;
        self.view.pending_inputs = bookmark.pending_inputs;
        self.view.fan_faults = faults;
        self.record_end(
            bookmark.cursor,
            bookmark.end,
            bookmark.virtual_time_ns,
            bookmark.applied_through,
            values,
            digest,
            faults_at_end,
        );
        self.view.checkpoint_available = true;
        Ok(self.view.clone())
    }

    fn observe(&self, project: u64, sheet: &str, points: &[Point]) -> Result<Value, String> {
        if self.view.project_id != Some(project) {
            return Err("選択中の原本が変わりました".into());
        }
        let frame = self
            .view
            .frame
            .as_ref()
            .ok_or("スキャンの確定ENDを待っています")?;
        let ranges: Vec<_> = points.iter().map(|point| point.range.clone()).collect();
        let values = self.runner.observe_end(&ranges)?;
        let values: Vec<_> = points
            .iter()
            .zip(values)
            .map(|(point, words)| point.value(words))
            .collect();
        Ok(
            json!({"project_id": project, "sheet_id": sheet, "generation": frame.generation,
            "cursor": frame.cursor, "end": frame.end, "points": values}),
        )
    }

    fn check(&self, request: &Command) -> Result<(), String> {
        if request.op_id.is_empty() || request.op_id.len() > 128 {
            return Err("操作IDが不正です".into());
        }
        if request.generation != self.view.generation {
            return Err("実行世代が変わりました".into());
        }
        let fan_fault = matches!(
            request.action,
            Action::FanStuckOff
                | Action::FanStuckOn
                | Action::FanRecover
                | Action::FanFreezeAnalog
                | Action::FanRecoverAnalog
        );
        if request.feedback.is_some()
            && !matches!(
                request.action,
                Action::FanStuckOff | Action::FanStuckOn | Action::FanRecover
            )
        {
            return Err("運転アンサーの指定は応答の固着と解除に限ります".into());
        }
        let running_fan_input = self.view.state == "running"
            && (fan_fault || request.action == Action::Reserve && (self.sample_controls || self.loopback_socket.is_some()));
        if (fan_fault
            || matches!(
                request.action,
                Action::Step | Action::Reserve | Action::Reset | Action::Restart
            ))
            && !running_fan_input
            && request.expected_cursor != self.view.cursor
        {
            return Err("表示中のENDが変わりました".into());
        }
        if request.action != Action::Reserve && !request.inputs.is_empty() {
            return Err("入力は予約操作に指定してください".into());
        }
        if request.trace_addresses && (request.action != Action::Step || request.trace_fc.is_some()) {
            return Err("実効番地の記録は単独で1回送りを指定してください".into());
        }
        if request.trace_fc.as_ref().is_some_and(|id| {
            request.action != Action::Step
                || !(id.len() <= 20 && !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())
                    || id.len() <= 90
                        && id.strip_prefix("fbd/").is_some_and(|key| {
                            key.split_once('/').is_some_and(|(body, row)| {
                                !body.is_empty()
                                    && !row.is_empty()
                                    && body
                                        .bytes()
                                        .chain(row.bytes())
                                        .all(|b| b.is_ascii_hexdigit() || b == b'-')
                            })
                        }))
        }) {
            return Err("検算はFCまたはFBDシートを指定して1回送りしてください".into());
        }
        Ok(())
    }

    fn action(&mut self, request: &Command) -> Result<(), String> {
        self.check(request)?;
        match (request.action, self.view.state) {
            (Action::Pause, "running") => self.view.state = "paused",
            (Action::Pause, "paused") => (),
            (Action::Run, "paused") => self.view.state = "running",
            (Action::Step, "paused") => {
                self.advance(request.trace_fc.as_deref(), request.trace_addresses)?
            }
            (Action::Restart, "paused") | (Action::Reset, "paused" | "failed") => {
                let runner = if request.action == Action::Restart {
                    self.runner.restart(&self.doc)?
                } else {
                    ScanRunner::new(Engine::new(&self.doc)?)
                };
                self.install_runner(runner)?;
            }
            (Action::Reserve, "paused") => self.reserve(&request.inputs)?,
            (Action::Reserve, "running") if self.sample_controls || self.loopback_socket.is_some() => self.reserve(&request.inputs)?,
            (
                Action::FanStuckOff | Action::FanStuckOn | Action::FanRecover,
                "paused" | "running",
            ) if self.fan.is_some() => {
                let fan = self.fan.as_ref().expect("checked by the guard");
                let index = fan.answer_index(request.feedback.as_deref())?;
                let fault = match request.action {
                    Action::FanStuckOff => Some(AnswerFault::StuckOff),
                    Action::FanStuckOn => Some(AnswerFault::StuckOn),
                    _ => None,
                };
                fan.set_fault(&mut self.view.fan_faults, index, fault);
            }
            (Action::FanFreezeAnalog | Action::FanRecoverAnalog, "paused" | "running")
                if self.has_analog_equipment() =>
            {
                self.view.fan_faults.fan_analog_frozen = request.action == Action::FanFreezeAnalog;
            }
            _ => return Err("現在の試走状態では実行できない操作です".into()),
        }
        self.view.checkpoint_available = self.loopback_socket.is_none() && self.view.state == "paused" && self.view.frame.is_some();
        Ok(())
    }

    fn install_runner(&mut self, mut runner: ScanRunner) -> Result<(), String> {
        let generation = self.view.generation.checked_add(1).ok_or("世代番号の上限")?;
        if let Some((unit, connection, endpoint)) = self.loopback_socket {
            runner.configure_loopback_socket(unit, connection, endpoint)?;
        }
        // Exclusions were reported when the labels were first enabled.
        runner.set_labels(self.slmp_labels.clone())?;
        self.runner = runner;
        if let Some(fan) = &mut self.fan {
            fan.reset_started();
        }
        self.reserved.clear();
        self.scenario = None;
        self.receipts.clear();
        self.history.clear();
        self.view = View {
            project_id: self.view.project_id,
            generation,
            state: "paused",
            scan_ms: self.view.scan_ms,
            manual_inputs: self.view.manual_inputs.clone(),
            manual_input_types: self.view.manual_input_types.clone(),
            ..View::loading()
        };
        Ok(())
    }

    /// Remote RESET and RUN with clear initialize the CPU, not its clock.
    fn remote_initialize(&mut self, retain_latches: bool) -> Result<(), String> {
        let mut runner = if retain_latches && self.doc.latch_ranges.is_some() && self.runner.scan_number() != 0 {
            self.runner.restart(&self.doc)?
        } else {
            ScanRunner::new(Engine::new(&self.doc)?)
        };
        runner.keep_clock(&self.runner);
        self.install_runner(runner)
    }

    fn slmp_control(&mut self, operation: RemoteControl) -> Result<(), u16> {
        match (operation, self.view.state) {
            (RemoteControl::Stop, "running" | "paused") => self.view.state = "paused",
            (RemoteControl::Stop, "failed") => (),
            (RemoteControl::Run(RunClear::None), "running" | "paused") => self.view.state = "running",
            (RemoteControl::Run(clear), "paused") => {
                self.remote_initialize(clear == RunClear::NonLatched).map_err(|_| REMOTE_STATE)?;
                self.view.state = "running";
            }
            (RemoteControl::Reset, "paused" | "failed") => {
                self.remote_initialize(true).map_err(|_| REMOTE_STATE)?;
            }
            _ => return Err(REMOTE_STATE),
        }
        self.view.checkpoint_available = self.loopback_socket.is_none() && self.view.state == "paused" && self.view.frame.is_some();
        Ok(())
    }

    fn reserve(&mut self, inputs: &[Input]) -> Result<(), String> {
        if inputs.is_empty() {
            return Err("予約する入力を指定してください".into());
        }
        self.reserved.extend(self.validate_inputs(inputs)?);
        self.view.pending_inputs = self.reserved.values().cloned().collect();
        Ok(())
    }

    fn scenario(&mut self, operation: super::scenario::Operation) -> Result<Value, String> {
        use super::scenario::{empty_report, Operation, Scenario};
        let generation = self.view.generation;
        match operation {
            Operation::Get => {}
            Operation::Load(request) => {
                if request.generation != generation {
                    return Err("実行世代が変わりました".into());
                }
                if !matches!(self.view.state, "paused" | "running") {
                    return Err("現在の試走状態では台本を読み込めません".into());
                }
                let first_end = self.view.cursor.map_or(Some(0), |cursor| cursor.checked_add(1)).ok_or("スキャン番号の上限")?;
                let period_ns = u64::try_from(self.period.as_nanos()).map_err(|_| "スキャン周期が範囲外です")?;
                let scenario = Scenario::new(request, first_end, period_ns, |inputs| self.validate_inputs(inputs).map(drop))?;
                self.view.scenario = Some(scenario.progress());
                self.scenario = Some(scenario);
            }
            Operation::Clear(expected) => {
                if expected != generation {
                    return Err("実行世代が変わりました".into());
                }
                self.scenario = None;
                self.view.scenario = None;
            }
        }
        Ok(self.scenario.as_ref().map_or_else(|| empty_report(generation), |scenario| scenario.report(generation)))
    }

    fn validate_inputs(&self, inputs: &[Input]) -> Result<BTreeMap<String, Input>, String> {
        let mut validated = BTreeMap::new();
        for input in inputs {
            self.manual
                .iter()
                .find(|point| point.name == input.name)
                .ok_or_else(|| format!("試験設定にない入力です: {}", input.name))?
                .write(&input.value)?;
            if validated
                .insert(input.name.clone(), input.clone())
                .is_some()
            {
                return Err("同じ入力が複数あります".into());
            }
        }
        Ok(validated)
    }

    fn step(&mut self) -> Result<(), String> {
        self.advance(None, false)
    }

    fn has_analog_equipment(&self) -> bool {
        self.valve.is_some() || self.fan.as_ref().is_some_and(Fan::has_analog)
    }

    fn advance(&mut self, trace_fc: Option<&str>, trace_addresses: bool) -> Result<(), String> {
        let next = self
            .view
            .cursor
            .map_or(Some(0), |cursor| cursor.checked_add(1))
            .ok_or("スキャン番号の上限")?;
        let virtual_time_ns = u64::try_from(
            self.period
                .as_nanos()
                .checked_mul(next.into())
                .ok_or("仮想時刻の上限")?,
        )
        .map_err(|_| "仮想時刻の上限")?;
        // A scheduled step for this END overrides a reservation of the same input.
        let mut pending = self.reserved.clone();
        if let Some(scheduled) = self.scenario.as_ref().and_then(|scenario| scenario.due(next)) {
            pending.extend(scheduled.iter().map(|input| (input.name.clone(), input.clone())));
        }
        let mut inputs = self
            .manual
            .iter()
            .filter_map(|point| {
                pending
                    .get(&point.name)
                    .map(|input| point.write(&input.value))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let (fan_started, module_inputs) = if let Some(fan) = &self.fan {
            let previous_ns = self.view.frame.as_ref().map(|frame| frame.virtual_time_ns);
            let (started, feedback, module_inputs) =
                fan.input(&self.runner, previous_ns, virtual_time_ns, &self.view.fan_faults)?;
            inputs.extend(feedback);
            (started, module_inputs)
        } else {
            (Vec::new(), Vec::new())
        };
        if let Some(valve) = &self.valve {
            let elapsed = self.view.frame.as_ref().map(|frame| virtual_time_ns - frame.virtual_time_ns);
            inputs.extend(valve.inputs(&self.runner, elapsed, self.view.fan_faults.fan_analog_frozen)?);
        }
        self.reserved.clear();
        self.view.pending_inputs.clear();
        self.view.fc_trace = None;
        self.view.address_trace = None;
        let mut address_trace = None;
        let observed = match trace_fc {
            Some(pou) => self
                .runner
                .scan_with_fc_trace_and_field_inputs(&inputs, &module_inputs, &self.ranges, pou)
                .map(|(end, values, trace)| (end, values, Some(trace))),
            None if trace_addresses => {
                let (observed, trace) = self.runner.scan_with_address_trace_and_field_inputs(
                    &inputs,
                    &module_inputs,
                    &self.ranges,
                );
                address_trace = Some(Arc::new(trace));
                observed.map(|(end, values)| (end, values, None))
            }
            None => self
                .runner
                .scan_observed_with_field_inputs(&inputs, &module_inputs, &self.ranges)
                .map(|(end, values)| (end, values, None)),
        };
        let (end, values, digest, fc_trace) = match observed.and_then(
            |(end, values, fc_trace)| {
                let digest = self
                    .end_digests
                    .then(|| self.runner.end_digest())
                    .transpose()?;
                Ok((end, values, digest, fc_trace))
            },
        ) {
            Ok(result) => result,
            Err(error) => {
                self.view.state = "failed";
                self.view.diagnostic = Some(error.clone());
                self.view.address_trace = address_trace;
                self.view.checkpoint_available = false;
                return Err(error);
            }
        };
        if let Some(fan) = &mut self.fan {
            fan.started_at_ns = fan_started;
        }
        self.record_end(
            next,
            end.scan,
            virtual_time_ns,
            end.applied_through,
            values,
            digest,
            self.view.fan_faults.clone(),
        );
        self.view.fc_trace = fc_trace.map(Arc::new);
        self.view.address_trace = address_trace;
        if let Some(scenario) = &mut self.scenario {
            if scenario.applied(next, virtual_time_ns) {
                // Same as an explicit pause: the completed END can be saved.
                self.view.state = "paused";
                self.view.checkpoint_available = self.loopback_socket.is_none();
            }
            self.view.scenario = Some(scenario.progress());
        }
        if end.operation_warnings.count != 0 {
            self.view.latest_operation_warning = Some(WarningAtEnd {
                end: end.scan,
                warnings: end.operation_warnings,
            });
        }
        Ok(())
    }

    fn record_end(
        &mut self,
        next: u64,
        end: usize,
        virtual_time_ns: u64,
        applied_through: u64,
        values: Vec<Result<Vec<u16>, String>>,
        digest: Option<String>,
        fan_faults: Faults,
    ) {
        self.view.fc_trace = None;
        self.view.address_trace = None;
        self.history.push(next, end, virtual_time_ns, &values);
        self.view.end = Some(end);
        self.view.cursor = Some(next);
        self.view.frame = Some(Arc::new(Frame {
            version: 1,
            run_id: 1,
            generation: self.view.generation,
            station_id: 1,
            cursor: next,
            end,
            virtual_time_ns,
            applied_through,
            digest,
            fan_faults,
            points: self
                .points
                .iter()
                .zip(values)
                .map(|(point, words)| point.value(words))
                .collect(),
        }));
    }

    fn command(&mut self, request: Command) -> Reply {
        if let Some((seen, result)) = self.receipts.iter().find(|(seen, _)| {
            (seen.generation, &seen.op_id) == (request.generation, &request.op_id)
        }) {
            return if seen == &request {
                result.clone()
            } else {
                Err(Box::new((
                    "操作IDが別の要求で使用されました".into(),
                    self.view.clone(),
                )))
            };
        }
        let result = match self.action(&request) {
            Ok(()) => Ok(self.view.clone()),
            Err(error) => Err(Box::new((error, self.view.clone()))),
        };
        if request.generation == self.view.generation
            || matches!(request.action, Action::Reset | Action::Restart) && result.is_ok()
        {
            self.receipts.push_back((request, result.clone()));
            // The earliest results may expire. A stale cursor still rejects an old step.
            if self.receipts.len() > 256 {
                self.receipts.pop_front();
            }
        }
        result
    }

    pub fn run(
        &mut self,
        commands: &Receiver<Message>,
        updates: &watch::Sender<View>,
        shutdown: &watch::Receiver<bool>,
        slmp: Option<&watch::Sender<Option<ScanIo>>>,
    ) -> Option<Message> {
        updates.send_replace(self.view.clone());
        let mut deadline = Instant::now();
        while !*shutdown.borrow() {
            let message = if self.view.state == "running" {
                match commands.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                    Ok(message) => message,
                    Err(RecvTimeoutError::Disconnected) => break,
                    Err(RecvTimeoutError::Timeout) => {
                        let started = self.timing.then(Instant::now);
                        if let Err(error) = self.step() {
                            self.view.state = "failed";
                            self.view.diagnostic = Some(error);
                        }
                        updates.send_replace(self.view.clone());
                        if let (Some(started), "running", Some(frame)) =
                            (started, self.view.state, &self.view.frame)
                        {
                            println!(
                                "SHEET TIMING {} {} {}",
                                frame.virtual_time_ns,
                                started.elapsed().as_nanos(),
                                started.saturating_duration_since(deadline).as_nanos(),
                            );
                        }
                        deadline = deadline
                            .checked_add(self.period)
                            .unwrap_or_else(Instant::now);
                        continue;
                    }
                }
            } else {
                match commands.recv() {
                    Ok(message) => message,
                    Err(_) => break,
                }
            };
            if *shutdown.borrow() {
                break;
            }
            match message {
                Message::Shutdown => break,
                Message::Command(request, response) => {
                    let was_running = self.view.state == "running";
                    let generation = self.view.generation;
                    let result = self.command(request);
                    if let Some(slmp) = slmp.filter(|_| generation != self.view.generation) {
                        slmp.send_replace(Some(self.io()));
                    }
                    if !was_running && self.view.state == "running" {
                        deadline = Instant::now();
                    }
                    updates.send_replace(self.view.clone());
                    let _ = response.send(result);
                }
                Message::SlmpControl(operation, response) => {
                    let was_running = self.view.state == "running";
                    let generation = self.view.generation;
                    let result = self.slmp_control(operation);
                    if let Some(slmp) = slmp.filter(|_| generation != self.view.generation) {
                        slmp.send_replace(Some(self.io()));
                    }
                    if !was_running && self.view.state == "running" {
                        deadline = Instant::now();
                    }
                    updates.send_replace(self.view.clone());
                    let _ = response.send(result);
                }
                Message::Select(selection) if self.view.state == "running" => {
                    reject_selection(selection, "原本を切り替える前に一時停止してください");
                }
                Message::Prepared(..) => (),
                Message::History(request, reply) => {
                    let _ = reply.send(self.history.read(request, &self.view, &self.points));
                }
                Message::Scenario(operation, reply) => {
                    let result = self.scenario(operation);
                    updates.send_replace(self.view.clone());
                    let _ = reply.send(result);
                }
                Message::SaveCheckpoint(request, destination, reply) => {
                    let result = self.save_checkpoint(request);
                    if let Some((path, stop)) = destination {
                        let result = result.and_then(|file| checkpoint::save_file(&path, &file));
                        let saved = result.is_ok();
                        let _ = reply.send(result.map(|()| None));
                        if saved {
                            stop.send_replace(true);
                        }
                    } else {
                        let _ = reply.send(result.map(Some));
                    }
                }
                Message::RestoreCheckpoint(generation, file, reply) => {
                    let result = self.restore_checkpoint(generation, &file);
                    if let Ok(view) = &result {
                        if let Some(slmp) = slmp {
                            slmp.send_replace(Some(self.io()));
                        }
                        updates.send_replace(view.clone());
                    }
                    let _ = reply.send(result);
                }
                Message::Observe(project, sheet, points, reply) => {
                    let _ = reply.send(self.observe(project, &sheet, &points));
                }
                Message::Watch(project, generation, rows, reply) => {
                    let _ = reply.send(self.watch_values(project, generation, &rows));
                }
                Message::DeviceMonitor(project, generation, range, reply) => {
                    let result = self.observe_devices(project, generation, &range);
                    let _ = reply.send(result);
                }
                message => return Some(message),
            }
        }
        None
    }
}

#[cfg(test)]
mod checkpoint_tests {
    use super::*;
    use crate::monitor::{prepare, Config};
    use std::path::PathBuf;

    #[test]
    fn public_gx3_sample_loads_scans_and_resumes() {
        let open = || {
            let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../samples/contact-coil.gx3");
            let options = ["--watch", "M0", "--watch", "M1", "--manual-input", "M0",
                "--scan-ms", "200"]
                .into_iter()
                .map(std::ffi::OsString::from);
            prepare(Config::parse(path, options).unwrap(), "contact-coil.gx3", None)
                .unwrap()
                .session
        };
        let snapshot = |session: &Session| {
            let frame = session.view.frame.as_ref().unwrap();
            let bit = |name| {
                frame.points.iter().find(|point| point["name"] == name).unwrap()["value"]
                    .as_bool()
                    .unwrap()
            };
            (frame.end, frame.virtual_time_ns, bit("M0"), bit("M1"))
        };
        let set_input = |session: &mut Session, on| {
            session.action(&Command {
                generation: session.view.generation,
                expected_cursor: session.view.cursor,
                op_id: "sample-input".into(),
                action: Action::Reserve,
                inputs: vec![input("M0", json!(on))],
                trace_fc: None,
                trace_addresses: false, feedback: None,
            }).unwrap();
        };

        let mut live = open();
        live.step().unwrap();
        assert_eq!(snapshot(&live), (0, 0, false, false));
        set_input(&mut live, true);
        live.step().unwrap();
        assert_eq!(snapshot(&live), (1, 200_000_000, true, true));
        let file = live.save_checkpoint(checkpoint::SaveRequest {
            generation: live.view.generation,
            expected_cursor: live.view.cursor.unwrap(),
            save_and_exit: false,
        }).unwrap();
        let mut resumed = open();
        resumed.restore_checkpoint(resumed.view.generation, &file).unwrap();
        assert_eq!(snapshot(&resumed), snapshot(&live));
        for session in [&mut live, &mut resumed] {
            set_input(session, false);
            session.step().unwrap();
            assert_eq!(snapshot(session), (2, 400_000_000, false, false));
        }
    }

    /// Expected values come from the CPU simulator of GX Works3 (see tools/check_st_data_access.mjs).
    #[test]
    fn st_data_access_sample_matches_the_cpu_simulator() {
        let expected = [
            ("D0", json!(200)), ("D7", json!(201)), ("D1003", json!(33)), // constants
            ("D10", json!(22)), ("W102", json!(22)), ("D1204:D", json!(70001)), ("M105", json!(true)), // assigned arrays
            ("D22", json!(12)), ("D31", json!(203)), ("D33", json!(0x8004)), ("D36", json!(305)), // members
            ("D41", json!(5)), ("D43", json!(21844)), ("M40", json!(true)), // unsigned words
            ("D54", json!(0x3CF3)), ("D56", json!(0x0308)), // word logic
            ("D60", json!(0x8001)), ("W107", json!(16)), // bits of elements
            ("D1106", json!(502)), ("D1130", json!(0)), ("D1152", json!(7)), // block transfers
        ];
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../samples/st-data-access.gx3");
        let options = expected.iter().flat_map(|(name, _)| ["--watch", name])
            .chain(["--scan-ms", "200"])
            .map(std::ffi::OsString::from);
        let mut session = prepare(Config::parse(path, options).unwrap(), "st-data-access.gx3", None)
            .unwrap()
            .session;
        let value = |session: &Session, name: &str| {
            let frame = session.view.frame.as_ref().unwrap();
            frame.points.iter().find(|point| point["name"] == name).unwrap()["value"].clone()
        };
        session.step().unwrap();
        session.step().unwrap();
        for (name, value_) in expected {
            assert_eq!(value(&session, name), value_, "{name}");
        }
    }

    #[test]
    fn long_index_registers_are_watched_as_signed_32_bit_values() {
        let point = Point::parse("lz1").unwrap();
        assert_eq!((point.name.as_str(), point.kind, point.range.start, point.range.points), ("LZ1", "i32", 2, 2));
        assert_eq!(Point::parse("LZ01:D").unwrap().name, "LZ1");
        assert_eq!(point.value(Ok(vec![0xff9c, 0xffff]))["value"], json!(-100));
        for bad in ["LZ0:S", "LZ0:UD", "LZ0:E", "LZ", "LZA", "LZ4294967295"] {
            assert!(Point::parse(bad).is_err(), "{bad}");
        }
        // Watched only: neither the trial inputs nor SLMP write it.
        assert!(point.validate_input().is_err() && point.validate_slmp_write().is_err());

        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../samples/st-long-index.gx3");
        let options = ["--watch", "LZ0", "--watch", "LZ1", "--scan-ms", "200"].into_iter().map(std::ffi::OsString::from);
        let mut session = prepare(Config::parse(path, options).unwrap(), "st-long-index.gx3", None)
            .unwrap()
            .session;
        session.step().unwrap();
        let points = &session.view.frame.as_ref().unwrap().points;
        assert_eq!((&points[0]["value"], &points[1]["value"]), (&json!(40100), &json!(40202)));
    }

    #[test]
    fn special_relays_take_inputs_while_the_trial_runs() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../samples/contact-coil.gx3");
        let options = ["--watch", "SM52", "--watch", "SB49", "--manual-input", "SM52",
            "--manual-input", "SB49", "--scan-ms", "200"]
            .into_iter()
            .map(std::ffi::OsString::from);
        let mut session = prepare(Config::parse(path, options).unwrap(), "contact-coil.gx3", None)
            .unwrap()
            .session;
        session.step().unwrap();
        for on in [true, false] {
            session.action(&Command {
                generation: session.view.generation,
                expected_cursor: session.view.cursor,
                op_id: format!("relay-{on}"),
                action: Action::Reserve,
                inputs: vec![input("SM52", json!(on)), input("SB49", json!(on))],
                trace_fc: None,
                trace_addresses: false, feedback: None,
            }).unwrap();
            // The value stays until the next input changes it.
            for _ in 0..2 {
                session.step().unwrap();
                let points = &session.view.frame.as_ref().unwrap().points;
                assert_eq!((&points[0]["value"], &points[1]["value"]), (&json!(on), &json!(on)));
            }
        }
    }

    #[test]
    fn link_special_registers_take_inputs_while_the_trial_runs() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../samples/contact-coil.gx3");
        let options = ["--watch", "SWB0", "--manual-input", "SW0B0", "--scan-ms", "200"]
            .into_iter()
            .map(std::ffi::OsString::from);
        let mut session = prepare(Config::parse(path, options).unwrap(), "contact-coil.gx3", None)
            .unwrap()
            .session;
        session.step().unwrap();
        let value = |session: &Session| session.view.frame.as_ref().unwrap().points[0]["value"].clone();
        assert_eq!(value(&session), json!(0));
        for word in [0x8001, 2] {
            session.action(&Command {
                generation: session.view.generation,
                expected_cursor: session.view.cursor,
                op_id: format!("link-{word}"),
                action: Action::Reserve,
                inputs: vec![input("SWB0", json!(word))],
                trace_fc: None,
                trace_addresses: false, feedback: None,
            }).unwrap();
            session.step().unwrap();
            assert_eq!(value(&session), json!(word));
        }
    }

    #[test]
    fn scenario_writes_inputs_at_their_end_and_pauses_after_the_last_step() {
        use crate::monitor::scenario::Operation;
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../samples/contact-coil.gx3");
        let options = ["--watch", "M0", "--watch", "M1", "--manual-input", "M0", "--scan-ms", "200"]
            .into_iter()
            .map(std::ffi::OsString::from);
        let mut session = prepare(Config::parse(path, options).unwrap(), "contact-coil.gx3", None)
            .unwrap()
            .session;
        let m1 = |session: &Session| {
            let frame = session.view.frame.as_ref().unwrap();
            let value = frame.points.iter().find(|point| point["name"] == "M1").unwrap()["value"].as_bool().unwrap();
            (frame.end, value)
        };
        let load = |session: &mut Session, steps: Value| {
            let request = serde_json::from_value(json!({
                "generation": session.view.generation, "steps": steps, "pause_after_last": true,
            }))
            .unwrap();
            session.scenario(Operation::Load(request))
        };
        session.step().unwrap();
        assert!(load(&mut session, json!([{"end": 0, "inputs": [{"name": "M0", "value": true}]}]))
            .err().unwrap().contains("次のEND 1"));
        assert!(load(&mut session, json!([{"end": 2, "inputs": [{"name": "M1", "value": true}]}]))
            .err().unwrap().contains("試験設定にない入力"));
        let report = load(&mut session, json!([
            {"end": 2, "inputs": [{"name": "M0", "value": true}]},
            {"time_ns": 700_000_000, "inputs": [{"name": "M0", "value": false}]},
        ])).unwrap();
        assert_eq!(report["steps"][1]["end"], 4);
        assert_eq!(report["progress"]["next_end"], 2);

        session.step().unwrap();
        assert_eq!(m1(&session), (1, false));
        session.step().unwrap();
        assert_eq!(m1(&session), (2, true));
        assert_eq!(session.view.scenario.as_ref().unwrap(), &crate::monitor::scenario::Progress::for_test(2, 1, Some(4)));
        session.step().unwrap();
        assert_eq!(m1(&session), (3, true));
        // A reservation for the same END loses to the scenario, and the last step pauses the run.
        session.reserve(&[input("M0", json!(true))]).unwrap();
        session.view.state = "running";
        session.view.checkpoint_available = false;
        session.step().unwrap();
        assert_eq!((m1(&session), session.view.state), ((4, false), "paused"));
        assert!(session.view.checkpoint_available);
        let report = session.scenario(Operation::Get).unwrap();
        assert_eq!(report["done"], true);
        assert_eq!(report["steps"][0]["applied_end"], 2);
        assert_eq!(report["steps"][1]["applied_time_ns"], 800_000_000);

        let generation = session.view.generation;
        assert!(session.scenario(Operation::Clear(generation + 1)).is_err());
        assert_eq!(session.scenario(Operation::Clear(generation)).unwrap()["steps"], json!([]));
        assert!(session.view.scenario.is_none());
    }

    #[test]
    fn sample_fan_replays_startup_and_stop_across_a_checkpoint() {
        let open = |delay| crate::monitor::demo_fan::prepare(delay, None, false, &[]).unwrap().session;
        let mut live = open(400);
        let snapshot = |session: &Session| {
            let frame = session.view.frame.as_ref().unwrap();
            let point = |name| {
                frame.points.iter().find(|point| point["name"] == name).unwrap()["value"]
                    .as_bool()
                    .unwrap()
            };
            (frame.end, frame.virtual_time_ns, point("Y0"), point("X1"), point("M0"))
        };
        let reserve = |session: &mut Session, on| {
            session.action(&Command {
                generation: session.view.generation,
                expected_cursor: None,
                op_id: "fan-input".into(),
                action: Action::Reserve,
                inputs: vec![input("X0", json!(on))],
                trace_fc: None,
                trace_addresses: false, feedback: None,
            }).unwrap();
        };
        live.step().unwrap();
        live.view.state = "running";
        reserve(&mut live, true);
        live.step().unwrap();
        assert_eq!(snapshot(&live), (1, 200_000_000, true, false, false));
        live.step().unwrap();
        assert_eq!(snapshot(&live), (2, 400_000_000, true, false, false));
        live.view.state = "paused";
        let file = live.save_checkpoint(checkpoint::SaveRequest {
            generation: 0,
            expected_cursor: 2,
            save_and_exit: false,
        }).unwrap();
        let mut resumed = open(400);
        resumed.restore_checkpoint(0, &file).unwrap();
        assert_eq!(snapshot(&resumed), snapshot(&live));
        assert!(open(200).restore_checkpoint(0, &file).is_err());
        for session in [&mut live, &mut resumed] {
            session.step().unwrap();
            assert_eq!(snapshot(session), (3, 600_000_000, true, true, true));
            session.view.state = "running";
            reserve(session, false);
            session.step().unwrap();
            assert_eq!(snapshot(session), (4, 800_000_000, false, true, true));
            session.step().unwrap();
            assert_eq!(snapshot(session), (5, 1_000_000_000, false, false, false));
        }
    }

    #[test]
    fn fan_sensor_fault_and_pending_recovery_survive_a_checkpoint() {
        let open = || crate::monitor::demo_fan::prepare(400, None, false, &[]).unwrap().session;
        let apply = |session: &mut Session, action, inputs| {
            session
                .action(&Command {
                    generation: session.view.generation,
                    expected_cursor: session.view.cursor,
                    op_id: "fan-test".into(),
                    action,
                    inputs,
                    trace_fc: None,
                    trace_addresses: false,
                    feedback: None,
                })
                .unwrap();
        };
        let values = |session: &Session| {
            let frame = session.view.frame.as_ref().unwrap();
            assert_eq!(frame.points[1]["name"], "Y0");
            assert_eq!(frame.points[2]["name"], "X1");
            assert_eq!(frame.points[3]["name"], "M0");
            let bit = |index: usize| frame.points[index]["value"].as_bool().unwrap();
            (frame.end, frame.fan_faults.fan_stuck_off, bit(1), bit(2), bit(3))
        };

        let mut session = open();
        apply(&mut session, Action::Reserve, vec![input("X0", json!(true))]);
        for _ in 0..3 {
            session.step().unwrap();
        }
        assert_eq!(values(&session), (2, false, true, true, true));
        apply(&mut session, Action::Run, vec![]);
        apply(&mut session, Action::FanStuckOff, vec![]);
        assert!(session.view.fan_faults.fan_stuck_off);
        assert_eq!(values(&session), (2, false, true, true, true));
        session.step().unwrap();
        assert_eq!(values(&session), (3, true, true, false, false));
        apply(&mut session, Action::Pause, vec![]);
        apply(&mut session, Action::FanRecover, vec![]);
        let file = session
            .save_checkpoint(checkpoint::SaveRequest {
                generation: 0,
                expected_cursor: 3,
                save_and_exit: false,
            })
            .unwrap();
        let mut restored = open();
        restored.restore_checkpoint(0, &file).unwrap();
        assert!(!restored.view.fan_faults.fan_stuck_off);
        assert_eq!(values(&restored), values(&session));
        for session in [&mut session, &mut restored] {
            session.step().unwrap();
            assert_eq!(values(session), (4, false, true, true, true));
        }
    }

    #[test]
    fn fan_answers_stick_on_per_feedback_and_survive_a_checkpoint() {
        let definition = crate::monitor::fan::Definition::parse(
            r#"{"version":1,"command":"Y0","feedback":"X1","running":"M0","delay_ms":400,
            "answers":[{"command":"Y0","feedback":"X2","delay_ms":100}]}"#,
        )
        .unwrap();
        let open = || {
            let mut session =
                crate::monitor::demo_fan::prepare(400, None, false, &[]).unwrap().session;
            session.fan = Some(Fan::new(&definition).unwrap());
            session
        };
        let apply = |session: &mut Session, action, inputs, feedback: Option<&str>| {
            session.action(&Command {
                generation: session.view.generation,
                expected_cursor: session.view.cursor,
                op_id: "fan-answer-test".into(),
                action,
                inputs,
                trace_fc: None,
                trace_addresses: false,
                feedback: feedback.map(str::to_owned),
            })
        };
        let primary = |session: &Session| {
            let frame = session.view.frame.as_ref().unwrap();
            assert_eq!(frame.points[2]["name"], "X1");
            (frame.end, frame.points[2]["value"].as_bool().unwrap())
        };

        let mut session = open();
        apply(&mut session, Action::Reserve, vec![input("X0", json!(true))], None).unwrap();
        for _ in 0..3 {
            session.step().unwrap();
        }
        assert_eq!(primary(&session), (2, true));
        assert!(apply(&mut session, Action::FanStuckOn, vec![], Some("X9")).is_err());
        assert!(apply(&mut session, Action::FanFreezeAnalog, vec![], Some("X2")).is_err());
        apply(&mut session, Action::FanStuckOff, vec![], Some("x2")).unwrap();
        apply(&mut session, Action::FanStuckOn, vec![], None).unwrap();
        let faults = serde_json::to_value(&session.view).unwrap();
        assert_eq!(faults["fan_stuck_on"], true);
        assert_eq!(faults["fan_answer_faults"], json!({"X2": "stuck_off"}));
        apply(&mut session, Action::Reserve, vec![input("X0", json!(false))], None).unwrap();
        for end in 3..6 {
            session.step().unwrap();
            assert_eq!(primary(&session), (end, true), "stop jam keeps the answer ON");
        }
        assert_eq!(session.fan.as_ref().unwrap().started_at_ns, [None, None]);
        apply(&mut session, Action::Reserve, vec![input("X0", json!(true))], None).unwrap();
        session.step().unwrap();
        session.step().unwrap();
        let file = session
            .save_checkpoint(checkpoint::SaveRequest {
                generation: session.view.generation,
                expected_cursor: 7,
                save_and_exit: false,
            })
            .unwrap();
        let mut restored = open();
        restored.restore_checkpoint(0, &file).unwrap();
        assert_eq!(restored.view.fan_faults, session.view.fan_faults);
        assert_eq!(
            restored.view.frame.as_ref().unwrap().fan_faults,
            session.view.frame.as_ref().unwrap().fan_faults
        );
        assert_eq!(
            restored.fan.as_ref().unwrap().started_at_ns,
            session.fan.as_ref().unwrap().started_at_ns
        );
        assert!(session.fan.as_ref().unwrap().started_at_ns[1].is_some());
        for session in [&mut session, &mut restored] {
            apply(session, Action::FanRecover, vec![], Some("X2")).unwrap();
            apply(session, Action::FanRecover, vec![], None).unwrap();
            assert_eq!(session.view.fan_faults, Faults::default());
        }
    }

    #[test]
    fn fan_analog_follows_speed_only_while_answering_and_replays_a_frozen_reading() {
        let open = || crate::monitor::demo_fan::prepare(400, None, true, &[]).unwrap().session;
        let mut live = open();
        let apply = |session: &mut Session, action, inputs| {
            session
                .action(&Command {
                    generation: session.view.generation,
                    expected_cursor: session.view.cursor,
                    op_id: "fan-analog-test".into(),
                    action,
                    inputs,
                    trace_fc: None,
                    trace_addresses: false,
                    feedback: None,
                })
                .unwrap();
        };
        let observed = |session: &Session| {
            let frame = session.view.frame.as_ref().unwrap();
            let value = |name| frame.points.iter().find(|point| point["name"] == name).unwrap()["value"].clone();
            (frame.end, value("X1").as_bool().unwrap(), value("D102:E").as_f64().unwrap(),
                value("D104:E").as_f64().unwrap())
        };
        apply(&mut live, Action::Reserve, vec![input("X0", json!(true)), input("D100:E", json!(50))]);
        for expected in [(0, false, 0.0, 0.0), (1, false, 0.0, 0.0), (2, true, 5.0, 1.0), (3, true, 10.0, 2.0)] {
            live.step().unwrap();
            assert_eq!(observed(&live), expected);
        }
        apply(&mut live, Action::FanFreezeAnalog, vec![]);
        apply(&mut live, Action::Reserve, vec![input("D100:E", json!(-4))]);
        live.step().unwrap();
        assert_eq!(observed(&live), (4, true, 10.0, 2.0));
        let file = live.save_checkpoint(checkpoint::SaveRequest {
            generation: 0, expected_cursor: 4, save_and_exit: false
        }).unwrap();
        let mut resumed = open();
        resumed.restore_checkpoint(0, &file).unwrap();
        for session in [&mut live, &mut resumed] {
            session.step().unwrap();
            assert_eq!(observed(session), (5, true, 10.0, 2.0));
            apply(session, Action::FanRecoverAnalog, vec![]);
            session.step().unwrap();
            assert_eq!(observed(session), (6, true, 5.0, 1.0));
            session.step().unwrap();
            assert_eq!(observed(session), (7, true, 0.0, 0.0));
            apply(session, Action::Reserve, vec![input("D100:E", json!(80))]);
            for _ in 0..16 {
                session.step().unwrap();
            }
            assert_eq!(observed(session), (23, true, 60.0, 12.0));
            apply(session, Action::FanStuckOff, vec![]);
            session.step().unwrap();
            assert_eq!(observed(session), (24, false, 0.0, 0.0));
        }
    }

    #[cfg(gx3sim_private_regressions)]
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../private-regressions/gx3sim/monitor/session-1.rs"));

    fn input(name: &str, value: Value) -> Input {
        Input {
            name: name.into(),
            value,
        }
    }
}
