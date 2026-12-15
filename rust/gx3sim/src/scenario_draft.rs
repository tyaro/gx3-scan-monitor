//! 試験台本の下書き（段階を作る）。
//!
//! 人が承認した入力の分類（`classification.json`）に、決まった試験の型
//! （初期状態・運転回路・警報接点・アンサー故障）を当てはめ、出力ごとの原因
//! の表（`cause_table`）の事実で期待値を決める。意味は分類からだけ取り、型の
//! 意図と回路の事実が食い違うところは期待値にせず問いにする。
use crate::cause_table::{self, InputStatus};
use gx3sim_ir::TrialIr;
use gx3sim_reader::Options;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const USAGE: &str = "gx3sim --scenario-draft <標準GX3> [--tree-from <圧縮GX3>] --classification <分類.json> [--json <台本.json>]";
/// Settle margin after the longest timer path (a few scans).
const MARGIN_MS: u64 = 100;
/// Timer unit when the project does not state one.
const DEFAULT_UNIT_MS: f64 = 100.0;
/// Longest timer a stage waits for. A timer with a longer preset does not
/// finish within the draft: while it runs its value is unknown, so the
/// devices that depend on it are not expected (question `long_timer`).
const MAX_WAIT_MS: u64 = 60_000;
const MAX_ROUNDS: usize = 4;
const MAX_ITERATIONS: usize = 64;
const SYSTEM_NOTE: &str = "シミュレータの値のまま。期待値の計算では値を決めない";
const HEARTBEAT_NOTE: &str =
    "生存信号。段階の期待値にしない。試験全体で ON と OFF を繰り返すことを別に確かめる";

// ---------------------------------------------------------------- 分類

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawClassification {
    version: u32,
    inputs: BTreeMap<String, InputClass>,
    #[serde(default)]
    circuits: BTreeMap<String, RawCircuit>,
    /// A list of outputs (all alarms) or an object `{"B200": "status",
    /// "B210": "alarm", "B220": "heartbeat"}`.
    #[serde(default)]
    observe: Value,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Category {
    Answer,
    ControlBox,
    Remote,
    AlarmContact,
    Breaker,
    UnitStatus,
    Other,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum InputRole {
    Start,
    Stop,
    CentralSelect,
    Reset,
    Bypass,
    LampTest,
    Other,
}

impl InputRole {
    fn key(self) -> &'static str {
        match self {
            InputRole::Start => "start",
            InputRole::Stop => "stop",
            InputRole::CentralSelect => "central_select",
            InputRole::Reset => "reset",
            InputRole::Bypass => "bypass",
            InputRole::LampTest => "lamp_test",
            InputRole::Other => "other",
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct InputClass {
    category: Category,
    #[serde(default)]
    role: Option<InputRole>,
    #[serde(default)]
    circuit: Option<String>,
    #[serde(default)]
    normal: Option<bool>,
    #[serde(default)]
    comment: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCircuit {
    command: String,
    #[serde(default)]
    answer: Option<String>,
    #[serde(default)]
    status: Vec<String>,
}

struct Circuit {
    name: String,
    command: String,
    answer: Option<String>,
    status: Vec<String>,
}

struct Classification {
    inputs: BTreeMap<String, InputClass>,
    circuits: Vec<Circuit>,
    observe: Vec<String>,
    /// Observed outputs that are a status (not an alarm): fact-based
    /// expectations only, never an alarm intent.
    observe_status: BTreeSet<String>,
    /// Observed outputs that keep toggling by themselves. They never enter
    /// `observe`: a single value of a stage says nothing about them.
    heartbeats: BTreeSet<String>,
    status: BTreeMap<String, InputStatus>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ObserveRole {
    Alarm,
    Status,
    Heartbeat,
}

/// The observed outputs with the role of each.
fn observe_roles(value: &Value) -> Result<Vec<(String, ObserveRole)>, String> {
    match value {
        Value::Null => Ok(vec![]),
        Value::Array(items) => items
            .iter()
            .map(|item| match item.as_str() {
                Some(text) => Ok((text.to_owned(), ObserveRole::Alarm)),
                None => Err(format!("observe の項目は番地の文字列です: {item}")),
            })
            .collect(),
        Value::Object(map) => map
            .iter()
            .map(|(key, role)| match role.as_str() {
                Some("alarm") => Ok((key.clone(), ObserveRole::Alarm)),
                Some("status") => Ok((key.clone(), ObserveRole::Status)),
                Some("heartbeat") => Ok((key.clone(), ObserveRole::Heartbeat)),
                _ => Err(format!(
                    "observe の {key} の役は alarm・status・heartbeat のどれかです: {role}"
                )),
            })
            .collect(),
        _ => Err(
            "observe は番地の配列か、番地から役（alarm・status・heartbeat）への対応です".into(),
        ),
    }
}

fn canonical(ir: &TrialIr, text: &str, what: &str) -> Result<String, String> {
    cause_table::canonical_device(ir, text)
        .ok_or_else(|| format!("{what}の番地を読めません: {text}"))
}

fn parse_classification(ir: &TrialIr, text: &str) -> Result<Classification, String> {
    let raw: RawClassification =
        serde_json::from_str(text).map_err(|error| format!("分類のJSONを読めません: {error}"))?;
    if raw.version != 2 {
        return Err(format!("分類の version は 2 だけです: {}", raw.version));
    }
    let mut inputs = BTreeMap::new();
    for (key, class) in raw.inputs {
        let name = canonical(ir, &key, "入力")?;
        if is_system(&name) {
            return Err(format!(
                "{name} はシステムの番地なので、試験の入力に分類できません"
            ));
        }
        if let Some(circuit) = &class.circuit {
            if !raw.circuits.contains_key(circuit) {
                return Err(format!("{key} の回路 {circuit} が circuits にありません"));
            }
        }
        match class.category {
            Category::Answer => {
                if class.circuit.is_none() {
                    return Err(format!("アンサー {key} に circuit がありません"));
                }
            }
            _ if class.normal.is_none() => {
                return Err(format!("{key} に normal（ふだんの値）がありません"))
            }
            _ => {}
        }
        if class.role.is_some()
            && !matches!(
                class.category,
                Category::ControlBox | Category::Remote | Category::Other
            )
        {
            return Err(format!(
                "{key} の role は control_box・remote・other の入力にだけ書けます"
            ));
        }
        if inputs.insert(name.clone(), class).is_some() {
            return Err(format!("入力 {name} が二度あります"));
        }
    }
    let mut circuits = Vec::new();
    for (name, raw_circuit) in raw.circuits {
        let command = canonical(ir, &raw_circuit.command, "指令")?;
        let answer = match &raw_circuit.answer {
            Some(text) => {
                let answer = canonical(ir, text, "アンサー")?;
                match inputs.get(&answer) {
                    Some(class)
                        if class.category == Category::Answer
                            && class.circuit.as_deref() == Some(name.as_str()) => {}
                    _ => {
                        return Err(format!(
                            "回路 {name} のアンサー {answer} は inputs に category answer・circuit {name} で書いてください"
                        ))
                    }
                }
                Some(answer)
            }
            None => None,
        };
        let status = raw_circuit
            .status
            .iter()
            .map(|text| canonical(ir, text, "状態"))
            .collect::<Result<Vec<_>, _>>()?;
        circuits.push(Circuit {
            name,
            command,
            answer,
            status,
        });
    }
    for (name, class) in &inputs {
        if class.category == Category::Answer
            && !circuits
                .iter()
                .any(|circuit| circuit.answer.as_deref() == Some(name.as_str()))
        {
            return Err(format!(
                "アンサー {name} がどの回路の answer にもありません"
            ));
        }
    }
    let mut observe = Vec::new();
    let mut observe_status = BTreeSet::new();
    let mut heartbeats = BTreeSet::new();
    for (text, role) in observe_roles(&raw.observe)? {
        let name = canonical(ir, &text, "監視出力")?;
        match role {
            ObserveRole::Heartbeat => {
                heartbeats.insert(name);
                continue;
            }
            ObserveRole::Status => {
                observe_status.insert(name.clone());
            }
            ObserveRole::Alarm => {}
        }
        observe.push(name);
    }
    let mut names: Vec<String> = inputs.keys().cloned().collect();
    let mut outputs: Vec<String> = observe.clone();
    for circuit in &circuits {
        outputs.push(circuit.command.clone());
        outputs.extend(circuit.status.iter().cloned());
    }
    if let Some(name) = outputs.iter().find(|name| heartbeats.contains(*name)) {
        return Err(format!(
            "{name} は生存信号（heartbeat）なので、回路の指令・状態やほかの役の監視出力にはできません"
        ));
    }
    outputs.extend(heartbeats.iter().cloned());
    names.extend(outputs.iter().cloned());
    let status = cause_table::input_status(ir, &names);
    for name in inputs.keys() {
        if let Some(InputStatus::Written(reason)) = status.get(name) {
            return Err(format!(
                "{name} は回路が書くので試験の入力にできません（{reason}）"
            ));
        }
    }
    for name in &outputs {
        if !matches!(status.get(name), Some(InputStatus::Written(_))) {
            return Err(format!("{name} を書く回路がありません"));
        }
    }
    Ok(Classification {
        inputs,
        circuits,
        observe,
        observe_status,
        heartbeats,
        status,
    })
}

// ---------------------------------------------------------------- 事実

#[derive(Clone, Debug)]
enum Term {
    Const(bool),
    Var(String),
    /// A rising (`true`) or falling edge of a device; `None` device for an
    /// edge of a whole condition (`MEP`), which is unknown while it changes.
    Edge(bool, Option<String>),
    Unknown,
    Not(Box<Term>),
    And(Vec<Term>),
    Or(Vec<Term>),
}

fn term(tree: &Value) -> Term {
    if let Some(value) = tree.get("const").and_then(Value::as_bool) {
        return Term::Const(value);
    }
    if let Some(name) = tree.get("var").and_then(Value::as_str) {
        return Term::Var(name.to_owned());
    }
    if let Some(text) = tree.get("atom").and_then(Value::as_str) {
        if tree["reason"] != "edge" {
            return Term::Unknown;
        }
        let (rising, rest) = if let Some(rest) = text.strip_prefix('↑') {
            (true, rest)
        } else if let Some(rest) = text.strip_prefix('↓') {
            (false, rest)
        } else {
            return Term::Edge(text.starts_with("MEP") || text.starts_with("EGP"), None);
        };
        let rest = rest.strip_suffix("[前回]").unwrap_or(rest);
        let plain = !rest.is_empty() && rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '.');
        return Term::Edge(rising, plain.then(|| rest.to_owned()));
    }
    if let Some(inner) = tree.get("not") {
        return Term::Not(Box::new(term(inner)));
    }
    for (key, is_and) in [("and", true), ("or", false)] {
        if let Some(items) = tree.get(key).and_then(Value::as_array) {
            let items = items.iter().map(term).collect();
            return if is_and {
                Term::And(items)
            } else {
                Term::Or(items)
            };
        }
    }
    Term::Unknown
}

impl Term {
    /// Devices read, with whether they appear negated.
    fn leaves(&self, negated: bool, out: &mut Vec<(String, bool)>) {
        match self {
            Term::Var(name) | Term::Edge(_, Some(name)) => out.push((name.clone(), negated)),
            Term::Not(inner) => inner.leaves(!negated, out),
            Term::And(items) | Term::Or(items) => {
                items.iter().for_each(|item| item.leaves(negated, out))
            }
            _ => {}
        }
    }
}

#[derive(Clone, Debug)]
struct Slot {
    text: String,
    term: Term,
}

fn slot_text(slot: &Option<Slot>) -> &str {
    slot.as_ref().map_or("-", |slot| slot.text.as_str())
}

#[derive(Clone, Debug)]
struct Entry {
    device: String,
    mode: String,
    counter: bool,
    start: Option<Slot>,
    hold: Option<Slot>,
    common: Option<Slot>,
    reset: Option<Slot>,
    settled: bool,
    unsettled: Vec<String>,
    preset: Option<String>,
    unit_ms: Option<String>,
    /// Every device the slots read (other than itself).
    refs: BTreeSet<String>,
}

impl Entry {
    fn from_json(value: &Value) -> Self {
        let slot = |key: &str| -> Option<Slot> {
            let item = value.get(key)?;
            Some(Slot {
                text: item["text"].as_str()?.to_owned(),
                term: term(&item["tree"]),
            })
        };
        let device = value["device"].as_str().unwrap_or_default().to_owned();
        let mut entry = Entry {
            mode: value["mode"].as_str().unwrap_or_default().to_owned(),
            counter: value["kind"] == "counter",
            start: slot("start"),
            hold: slot("hold"),
            common: slot("common"),
            reset: slot("reset"),
            settled: value["settled"].as_bool().unwrap_or(false),
            unsettled: value["unsettled_reasons"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            preset: value["preset"].as_str().map(str::to_owned),
            unit_ms: value["unit_ms"].as_str().map(str::to_owned),
            refs: BTreeSet::new(),
            device,
        };
        let mut leaves = Vec::new();
        for slot in entry.slots() {
            slot.term.leaves(false, &mut leaves);
        }
        entry.refs = leaves
            .into_iter()
            .map(|(name, _)| name)
            .filter(|name| *name != entry.device)
            .collect();
        entry
    }

    fn slots(&self) -> impl Iterator<Item = &Slot> {
        [&self.start, &self.hold, &self.common, &self.reset]
            .into_iter()
            .flatten()
    }

    fn is_latch(&self) -> bool {
        matches!(self.mode.as_str(), "self_hold" | "set_reset")
    }

    /// The cause in one line for a basis.
    fn cause(&self) -> String {
        let text = slot_text;
        match self.mode.as_str() {
            "out" => text(&self.start).to_owned(),
            "self_hold" if self.hold.is_some() => {
                let common = match &self.common {
                    Some(common) if Some(&common.text) != self.hold.as_ref().map(|h| &h.text) => {
                        format!("、共通 {}", common.text)
                    }
                    _ => String::new(),
                };
                format!(
                    "入る {}{common}、保持 {}",
                    text(&self.start),
                    text(&self.hold)
                )
            }
            "self_hold" => format!("自己保持 {}", text(&self.start)),
            "set_reset" => format!("SET {}、RST {}", text(&self.start), text(&self.reset)),
            "timer" => format!(
                "コイル {}、設定 {}",
                text(&self.start),
                self.preset.as_deref().unwrap_or("?")
            ),
            mode => format!("({mode})"),
        }
    }
}

struct Facts {
    entries: BTreeMap<String, Entry>,
    /// Confirmed inputs read by any entry.
    inputs: BTreeSet<String>,
}

fn names(value: &Value) -> impl Iterator<Item = String> + '_ {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
}

fn build_facts(ir: &TrialIr, roots: &[String]) -> Result<Facts, String> {
    let mut facts = Facts {
        entries: BTreeMap::new(),
        inputs: BTreeSet::new(),
    };
    let mut pending: Vec<String> = roots.to_vec();
    for _ in 0..MAX_ROUNDS {
        pending.retain(|name| !facts.entries.contains_key(name));
        pending.sort();
        pending.dedup();
        if pending.is_empty() {
            break;
        }
        let report = cause_table::report(ir, &pending)?;
        let mut next = Vec::new();
        for output in report["outputs"].as_array().into_iter().flatten() {
            let nested = output["latches"]
                .as_array()
                .into_iter()
                .flatten()
                .chain(output["timers"].as_array().into_iter().flatten());
            for value in std::iter::once(output).chain(nested) {
                facts.inputs.extend(names(&value["inputs"]));
                for previous in value["previous_scan"].as_array().into_iter().flatten() {
                    if let Some(name) = previous["device"].as_str() {
                        next.push(name.to_owned());
                    }
                }
                let entry = Entry::from_json(value);
                facts.entries.entry(entry.device.clone()).or_insert(entry);
            }
        }
        pending = next;
    }
    Ok(facts)
}

// ---------------------------------------------------------------- 評価

#[derive(Clone, Default)]
struct State {
    /// Values the test drives.
    inputs: BTreeMap<String, bool>,
    /// Answers held by a fault.
    faults: BTreeMap<String, bool>,
    /// Entries and answers; `None` when the facts cannot tell.
    values: BTreeMap<String, Option<bool>>,
}

fn k_not(a: Option<bool>) -> Option<bool> {
    a.map(|v| !v)
}

fn k_and(items: impl IntoIterator<Item = Option<bool>>) -> Option<bool> {
    let mut all = Some(true);
    for item in items {
        match item {
            Some(false) => return Some(false),
            None => all = None,
            Some(true) => {}
        }
    }
    all
}

fn k_or(items: impl IntoIterator<Item = Option<bool>>) -> Option<bool> {
    k_not(k_and(items.into_iter().map(k_not)))
}

fn on_off(value: bool) -> &'static str {
    if value {
        "ON"
    } else {
        "OFF"
    }
}

#[derive(Clone, Debug)]
enum Action {
    Set(Vec<(String, bool)>),
    Pulse(Vec<(String, bool)>),
    Fault(&'static str, String),
}

impl Action {
    fn to_json(&self) -> Value {
        let map = |items: &[(String, bool)]| -> Value {
            Value::Object(
                items
                    .iter()
                    .map(|(name, value)| (name.clone(), json!(value)))
                    .collect::<Map<_, _>>(),
            )
        };
        match self {
            Action::Set(items) => json!({ "set": map(items) }),
            Action::Pulse(items) => json!({ "pulse": map(items) }),
            Action::Fault(action, feedback) => {
                json!({ "fault": { "action": action, "feedback": feedback } })
            }
        }
    }

    fn devices(&self) -> Vec<String> {
        match self {
            Action::Set(items) | Action::Pulse(items) => {
                items.iter().map(|(name, _)| name.clone()).collect()
            }
            Action::Fault(_, feedback) => vec![feedback.clone()],
        }
    }
}

// ---------------------------------------------------------------- 下書き

struct Draft<'a> {
    cls: &'a Classification,
    facts: Facts,
    /// Answer -> command it follows.
    answer_of: BTreeMap<String, String>,
    state: State,
    rest: State,
    stages: Vec<Value>,
    questions: Vec<Value>,
    touched: BTreeSet<String>,
    reasons: BTreeMap<String, String>,
    timer_ms: BTreeMap<String, Option<u64>>,
    /// Every timer stays unfinished (the initial stage waits for none).
    hold_timers: bool,
    /// Long timers already asked about.
    long_asked: BTreeSet<String>,
    /// System devices (SM/SD/SB/SW) read by the causes.
    system: BTreeSet<String>,
}

/// SM, SD, SB and SW: the simulator gives them, the test does not.
fn is_system(name: &str) -> bool {
    gx3sim_reader::device::parse(name)
        .is_some_and(|device| matches!(device.area, "SM" | "SD" | "SB" | "SW"))
}

#[derive(Clone)]
struct Mark {
    stages: usize,
    questions: usize,
    state: State,
    touched: BTreeSet<String>,
    long_asked: BTreeSet<String>,
}

impl<'a> Draft<'a> {
    fn new(cls: &'a Classification, facts: Facts) -> Self {
        let answer_of = cls
            .circuits
            .iter()
            .filter_map(|c| Some((c.answer.clone()?, c.command.clone())))
            .collect::<BTreeMap<_, _>>();
        let mut state = State::default();
        for name in facts.entries.keys().chain(answer_of.keys()) {
            state.values.insert(name.clone(), Some(false));
        }
        for name in cls.inputs.keys() {
            if !answer_of.contains_key(name) {
                state.inputs.insert(name.clone(), false);
            }
        }
        let mut draft = Draft {
            cls,
            facts,
            answer_of,
            rest: state.clone(),
            state,
            stages: Vec::new(),
            questions: Vec::new(),
            touched: BTreeSet::new(),
            reasons: BTreeMap::new(),
            timer_ms: BTreeMap::new(),
            hold_timers: false,
            long_asked: BTreeSet::new(),
            system: BTreeSet::new(),
        };
        draft.check_facts();
        draft
    }

    fn question(&mut self, kind: &str, devices: &[&str], text: String, facts: Vec<String>) {
        let item = json!({ "kind": kind, "devices": devices, "text": text, "facts": facts });
        if !self.questions.iter().any(|q| {
            q["kind"] == kind && q["devices"] == item["devices"] && q["text"] == item["text"]
        }) {
            self.questions.push(item);
        }
    }

    fn confirmed(&self, name: &str) -> bool {
        matches!(self.cls.status.get(name), Some(InputStatus::Confirmed))
    }

    /// Questions that do not depend on a template: unconfirmed classified
    /// inputs, unclassified inputs, outputs whose cause is not settled and
    /// timers whose preset is not a constant.
    fn check_facts(&mut self) {
        let unconfirmed: Vec<(String, Vec<String>)> = self
            .cls
            .status
            .iter()
            .filter(|(name, _)| self.cls.inputs.contains_key(*name))
            .filter_map(|(name, status)| match status {
                InputStatus::Unconfirmed(reasons) => Some((name.clone(), reasons.clone())),
                _ => None,
            })
            .collect();
        for (name, reasons) in unconfirmed {
            self.question(
                "unconfirmed_input",
                &[&name],
                format!("{name} は未確認の入力（解析できない部分が書くかもしれない）なので、試験から書かず段階を作らない"),
                reasons,
            );
        }
        let unclassified: Vec<String> = self
            .facts
            .inputs
            .iter()
            .filter(|name| !self.cls.inputs.contains_key(*name))
            .cloned()
            .collect();
        let (system, unclassified): (Vec<String>, Vec<String>) =
            unclassified.into_iter().partition(|name| is_system(name));
        self.system.extend(system);
        for name in unclassified {
            self.question(
                "unclassified_input",
                &[&name],
                format!(
                    "{name} は分類にない入力なので、試験では動かさず、値は決まらないものとして扱う"
                ),
                vec![],
            );
        }
        let mut watched: Vec<String> = self.cls.observe.clone();
        for circuit in &self.cls.circuits {
            watched.push(circuit.command.clone());
            watched.extend(circuit.status.iter().cloned());
        }
        for name in watched {
            let Some(entry) = self.facts.entries.get(&name) else {
                continue;
            };
            if !entry.settled {
                let reasons = entry.unsettled.clone();
                self.question(
                    "unsettled_output",
                    &[&name],
                    format!("{name} の原因が決まらないので期待値にしない"),
                    reasons,
                );
            }
        }
        let timers: Vec<Entry> = self
            .facts
            .entries
            .values()
            .filter(|entry| entry.mode == "timer" && !entry.counter)
            .cloned()
            .collect();
        for entry in timers {
            let unit = entry
                .unit_ms
                .as_deref()
                .and_then(|unit| unit.parse::<f64>().ok());
            let preset = entry
                .preset
                .as_deref()
                .and_then(|preset| preset.strip_prefix('K'))
                .and_then(|digits| digits.parse::<f64>().ok());
            let ms = preset.map(|preset| (preset * unit.unwrap_or(DEFAULT_UNIT_MS)).ceil() as u64);
            if ms.is_none() {
                self.question(
                    "timer_preset_unknown",
                    &[&entry.device],
                    format!(
                        "{} の設定値 {} が定数でないので、待ち時間に入れない",
                        entry.device,
                        entry.preset.as_deref().unwrap_or("?")
                    ),
                    vec![entry.cause()],
                );
            }
            self.timer_ms.insert(entry.device.clone(), ms);
        }
    }

    // ------------------------------------------------ 評価

    fn lookup(&self, state: &State, name: &str) -> Option<bool> {
        if let Some(value) = state.values.get(name) {
            return *value;
        }
        if self.cls.inputs.contains_key(name) {
            return if self.confirmed(name) {
                state.inputs.get(name).copied()
            } else {
                None
            };
        }
        // Unclassified inputs and system devices (other than the constants
        // the cause table folds): the test does not fix them, so no
        // expectation may depend on them.
        None
    }

    fn eval(&self, term: &Term, cur: &State, old: &State, moving: bool) -> Option<bool> {
        match term {
            Term::Const(value) => Some(*value),
            Term::Var(name) => self.lookup(cur, name),
            Term::Edge(rising, device) => {
                if !moving {
                    return Some(false);
                }
                let name = device.as_deref()?;
                let (before, after) = (self.lookup(old, name), self.lookup(cur, name));
                if *rising {
                    k_and([k_not(before), after])
                } else {
                    k_and([before, k_not(after)])
                }
            }
            Term::Unknown => None,
            Term::Not(inner) => k_not(self.eval(inner, cur, old, moving)),
            Term::And(items) => k_and(items.iter().map(|i| self.eval(i, cur, old, moving))),
            Term::Or(items) => k_or(items.iter().map(|i| self.eval(i, cur, old, moving))),
        }
    }

    fn eval_entry(
        &self,
        entry: &Entry,
        cur: &State,
        old: &State,
        moving: bool,
        timers_run: bool,
    ) -> Option<bool> {
        if !entry.settled {
            return None;
        }
        let me = cur.values.get(&entry.device).copied().flatten();
        let slot = |slot: &Option<Slot>, default: bool| match slot {
            Some(slot) => self.eval(&slot.term, cur, old, moving),
            None => Some(default),
        };
        match entry.mode.as_str() {
            "out" => slot(&entry.start, false),
            "self_hold" if entry.hold.is_some() => k_or([
                k_and([slot(&entry.start, false), slot(&entry.common, true)]),
                k_and([me, slot(&entry.hold, true)]),
            ]),
            "self_hold" => slot(&entry.start, false),
            "set_reset" => {
                let set = slot(&entry.start, false);
                let reset = slot(&entry.reset, false);
                match (set, reset) {
                    (Some(false), Some(false)) => me,
                    (Some(true), Some(false)) => Some(true),
                    (Some(false), Some(true)) => Some(false),
                    _ => None,
                }
            }
            "timer" if entry.counter => None,
            "timer" if !timers_run => me,
            "timer" => {
                let coil = k_and([slot(&entry.start, false), k_not(slot(&entry.reset, false))]);
                if matches!(self.timer_ms.get(&entry.device), Some(None)) {
                    // Preset not a constant: while energized, finished or
                    // not is unknown.
                    match coil {
                        Some(false) => Some(false),
                        _ => None,
                    }
                } else if self.hold_timers || self.is_long(&entry.device) {
                    // Still running: done or not depends on the time spent.
                    match coil {
                        Some(false) => Some(false),
                        Some(true) if me == Some(true) => Some(true),
                        _ => None,
                    }
                } else {
                    coil
                }
            }
            _ => None,
        }
    }

    fn is_long(&self, name: &str) -> bool {
        matches!(self.timer_ms.get(name), Some(Some(ms)) if *ms > MAX_WAIT_MS)
    }

    fn coil(&self, entry: &Entry, state: &State) -> Option<bool> {
        let slot = |slot: &Option<Slot>| match slot {
            Some(slot) => self.eval(&slot.term, state, state, false),
            None => Some(false),
        };
        k_and([slot(&entry.start), k_not(slot(&entry.reset))])
    }

    /// Evaluate until nothing changes. `moving` makes edges of the inputs
    /// just changed visible (one scan); `timers_run` lets timers finish.
    fn phase(&mut self, before: &State, moving: bool, timers_run: bool) {
        let mut changed = BTreeSet::new();
        for _ in 0..MAX_ITERATIONS {
            changed.clear();
            let mut next = self.state.values.clone();
            for (name, entry) in &self.facts.entries {
                let value = self.eval_entry(entry, &self.state, before, moving, timers_run);
                if next.get(name) != Some(&value) {
                    changed.insert(name.clone());
                    next.insert(name.clone(), value);
                }
                // Later entries see this value in the same pass.
                self.state.values.insert(name.clone(), value);
            }
            for (answer, command) in &self.answer_of {
                let value = match self.state.faults.get(answer) {
                    Some(stuck) => Some(*stuck),
                    None if timers_run => self.lookup(&self.state, command),
                    None => self.state.values.get(answer).copied().flatten(),
                };
                if next.get(answer) != Some(&value) {
                    changed.insert(answer.clone());
                }
                next.insert(answer.clone(), value);
                self.state.values.insert(answer.clone(), value);
            }
            self.state.values = next;
            if changed.is_empty() {
                return;
            }
        }
        // Oscillation: the facts do not settle.
        for name in changed {
            self.state.values.insert(name, None);
        }
    }

    fn apply(&mut self, actions: &[Action]) {
        for action in actions {
            if let Action::Fault(kind, feedback) = action {
                match *kind {
                    "fan_stuck_off" => self.state.faults.insert(feedback.clone(), false),
                    "fan_stuck_on" => self.state.faults.insert(feedback.clone(), true),
                    _ => self.state.faults.remove(feedback),
                };
            }
        }
        let sets: Vec<_> = actions
            .iter()
            .filter_map(|a| match a {
                Action::Set(items) => Some(items.clone()),
                _ => None,
            })
            .flatten()
            .collect();
        if !sets.is_empty() {
            let before = self.state.clone();
            self.state.inputs.extend(sets);
            self.phase(&before, true, false);
        }
        let pulses: Vec<_> = actions
            .iter()
            .filter_map(|a| match a {
                Action::Pulse(items) => Some(items.clone()),
                _ => None,
            })
            .flatten()
            .collect();
        if !pulses.is_empty() {
            let before = self.state.clone();
            self.state.inputs.extend(pulses.iter().cloned());
            self.phase(&before, true, false);
            let before = self.state.clone();
            for (name, value) in &pulses {
                self.state.inputs.insert(name.clone(), !value);
            }
            self.phase(&before, true, false);
        }
        let before = self.state.clone();
        self.phase(&before, false, true);
    }

    // ------------------------------------------------ 関係

    /// Every device a device's cause reads, through entries. Entries in
    /// `stop` are not looked into.
    fn reach_without(&self, name: &str, stop: &BTreeSet<String>) -> BTreeSet<String> {
        let mut seen = BTreeSet::new();
        let mut todo = vec![name.to_owned()];
        while let Some(current) = todo.pop() {
            if current != name && stop.contains(&current) {
                continue;
            }
            let Some(entry) = self.facts.entries.get(&current) else {
                continue;
            };
            for next in &entry.refs {
                if seen.insert(next.clone()) {
                    todo.push(next.clone());
                }
            }
        }
        seen
    }

    fn reach(&self, name: &str) -> BTreeSet<String> {
        self.reach_without(name, &BTreeSet::new())
    }

    /// Longest chain of the timers in `rose` on a device's cause, in ms,
    /// with its timers.
    fn delay(
        &self,
        name: &str,
        rose: &BTreeSet<String>,
        visiting: &mut Vec<String>,
    ) -> (u64, Vec<String>) {
        if visiting.iter().any(|v| v == name) {
            return (0, vec![]);
        }
        let Some(entry) = self.facts.entries.get(name) else {
            return (0, vec![]);
        };
        visiting.push(name.to_owned());
        let mut best = (0, vec![]);
        for child in &entry.refs {
            let found = self.delay(child, rose, visiting);
            if found.0 > best.0 {
                best = found;
            }
        }
        visiting.pop();
        if !rose.contains(name) {
            return best;
        }
        if let Some(Some(ms)) = self.timer_ms.get(name) {
            best.0 += ms;
            best.1.insert(0, format!("{name}={ms}ms"));
        }
        best
    }

    fn latch_line(&self, entry: &Entry) -> String {
        let text = slot_text;
        format!(
            "{} は {} で入り、{} で解除",
            entry.device,
            text(&entry.start),
            text(&entry.reset)
        )
    }

    fn fact_line(&self, name: &str, value: bool) -> String {
        if let Some(command) = self.answer_of.get(name) {
            return match self.state.faults.get(name) {
                Some(stuck) => format!(
                    "{name} はアンサー（{} に固着） → {}",
                    on_off(*stuck),
                    on_off(value)
                ),
                None => format!("{name} はアンサー（{command} に従う） → {}", on_off(value)),
            };
        }
        match self.facts.entries.get(name) {
            Some(entry) => format!("{name} = {} → {}", entry.cause(), on_off(value)),
            None => format!("{name} → {}", on_off(value)),
        }
    }

    // ------------------------------------------------ 段階

    fn mark(&self) -> Mark {
        Mark {
            stages: self.stages.len(),
            questions: self.questions.len(),
            state: self.state.clone(),
            touched: self.touched.clone(),
            long_asked: self.long_asked.clone(),
        }
    }

    fn restore(&mut self, mark: Mark) {
        self.stages.truncate(mark.stages);
        self.questions.truncate(mark.questions);
        self.state = mark.state;
        self.touched = mark.touched;
        self.long_asked = mark.long_asked;
    }

    /// Apply the actions, then expect what the facts give: `intent` devices
    /// only when the facts agree with the template, other watched outputs
    /// whenever they are known (all of them when `all`, else those that
    /// changed or read an acted device).
    fn stage(
        &mut self,
        template: &str,
        label: String,
        actions: Vec<Action>,
        intent: Vec<(String, bool)>,
        all: bool,
    ) {
        let before = self.state.clone();
        self.apply(&actions);
        let acted: BTreeSet<String> = actions.iter().flat_map(Action::devices).collect();
        let mut expect = BTreeMap::new();
        let mut basis = Vec::new();
        let mut unknown = Vec::new();
        for (name, want) in &intent {
            match self.lookup(&self.state, name) {
                Some(value) if value == *want => {
                    expect.insert(name.clone(), value);
                }
                Some(value) => {
                    let fact = self.fact_line(name, value);
                    self.question(
                        "intent_mismatch",
                        &[name],
                        format!(
                            "段階「{label}」で {name} は型では {} だが、回路の事実では {}",
                            on_off(*want),
                            on_off(value)
                        ),
                        vec![fact],
                    );
                    basis.push(format!("{name} は型と事実が違うので期待値にしない（問い）"));
                }
                None => unknown.push(name.clone()),
            }
        }
        let mut watched: Vec<String> = self.cls.observe.clone();
        if all {
            for circuit in &self.cls.circuits {
                watched.extend(circuit.status.iter().cloned());
                watched.extend(circuit.answer.iter().cloned());
            }
        }
        for name in watched {
            if expect.contains_key(&name) || intent.iter().any(|(n, _)| *n == name) {
                continue;
            }
            let after = self.lookup(&self.state, &name);
            let relevant = all
                || after != self.lookup(&before, &name)
                || self.reach(&name).iter().any(|d| acted.contains(d));
            if !relevant {
                continue;
            }
            match after {
                Some(value) => {
                    expect.insert(name, value);
                }
                None => unknown.push(name),
            }
        }
        for (name, value) in &expect {
            basis.push(self.fact_line(name, *value));
        }
        let mut latches = BTreeSet::new();
        for name in expect.keys() {
            for dev in std::iter::once(name.clone()).chain(self.reach(name)) {
                if let Some(entry) = self.facts.entries.get(&dev) {
                    if (entry.is_latch() || entry.mode == "timer")
                        && !expect.contains_key(&dev)
                        && (all || self.reach(&dev).iter().any(|d| acted.contains(d)))
                    {
                        latches.insert(dev);
                    }
                }
            }
        }
        for dev in latches {
            let entry = &self.facts.entries[&dev];
            let line = if entry.is_latch() {
                self.latch_line(entry)
            } else {
                format!("{dev} は {}", entry.cause())
            };
            basis.push(line);
        }
        unknown.sort();
        unknown.dedup();
        // Timers still running after the wait (long ones; all of them in
        // the initial stage) leave what depends on them unknown.
        let running: Vec<String> = self
            .facts
            .entries
            .values()
            .filter(|e| e.mode == "timer" && !e.counter && e.settled)
            .filter(|e| self.hold_timers || self.is_long(&e.device))
            .filter(|e| {
                self.state
                    .values
                    .get(&e.device)
                    .copied()
                    .flatten()
                    .is_none()
                    && self.coil(e, &self.state) == Some(true)
            })
            .map(|e| e.device.clone())
            .collect();
        for name in unknown {
            let timer = running
                .iter()
                .find(|t| **t == name || self.reach(&name).contains(*t))
                .cloned();
            let Some(timer) = timer else {
                basis.push(format!("{name} は事実から値が決まらないので期待値にしない"));
                continue;
            };
            if !self.is_long(&timer) {
                basis.push(format!(
                    "{name} はタイマ {timer} の途中なので、この段階では期待値にしない（タイマを待たない）"
                ));
                continue;
            }
            let entry = &self.facts.entries[&timer];
            let ms = self.timer_ms[&timer].unwrap_or_default();
            let preset = entry.preset.clone().unwrap_or_else(|| "?".into());
            let cause = entry.cause();
            basis.push(format!(
                "{name} は {timer}（{ms} ms）の途中で変わるので期待値にしない（待ちの上限 {MAX_WAIT_MS} ms を超える）"
            ));
            if self.long_asked.insert(timer.clone()) {
                self.question(
                    "long_timer",
                    &[&timer, &name],
                    format!(
                        "{timer}（設定 {preset}、{ms} ms）は待ちの上限 {MAX_WAIT_MS} ms より長いので待たない。{name} などそれを待つ出力は、その段階では期待値にしない"
                    ),
                    vec![format!("{timer} = {cause}")],
                );
            }
        }
        // Wait only for the timers that finished in this stage, on the
        // cause of an expected device that changed.
        let rose: BTreeSet<String> = self
            .facts
            .entries
            .values()
            .filter(|e| e.mode == "timer" && !e.counter)
            .filter(|e| {
                self.lookup(&before, &e.device) != Some(true)
                    && self.lookup(&self.state, &e.device) == Some(true)
            })
            .map(|e| e.device.clone())
            .collect();
        let mut longest = (0, vec![]);
        for (name, value) in &expect {
            if self.lookup(&before, name) == Some(*value) {
                continue;
            }
            let found = self.delay(name, &rose, &mut vec![]);
            if found.0 > longest.0 {
                longest = found;
            }
        }
        let settle_ms = longest.0 + MARGIN_MS;
        basis.push(if longest.1.is_empty() {
            format!("待ち {settle_ms} ms: タイマなし（数スキャン分）")
        } else {
            format!(
                "待ち {settle_ms} ms: {} + 余裕 {MARGIN_MS} ms",
                longest.1.join(" + ")
            )
        });
        self.touched.extend(acted);
        let id = format!("s{:02}", self.stages.len() + 1);
        self.stages.push(json!({
            "id": id,
            "label": label,
            "template": template,
            "actions": actions.iter().map(Action::to_json).collect::<Vec<_>>(),
            "settle_ms": settle_ms,
            "expect": expect,
            "basis": basis,
        }));
    }

    fn circuit_intent(
        &self,
        circuit: &Circuit,
        command: bool,
        answer: bool,
    ) -> Vec<(String, bool)> {
        let mut intent = vec![(circuit.command.clone(), command)];
        if let Some(name) = &circuit.answer {
            intent.push((name.clone(), answer));
        }
        for name in &circuit.status {
            intent.push((name.clone(), answer));
        }
        intent
    }

    /// A confirmed classified input of a circuit with this role.
    fn find(&self, circuit: &str, category: Option<Category>, role: InputRole) -> Option<String> {
        self.cls
            .inputs
            .iter()
            .find(|(name, class)| {
                class.circuit.as_deref() == Some(circuit)
                    && class.role == Some(role)
                    && category.is_none_or(|c| class.category == c)
                    && self.confirmed(name)
            })
            .map(|(name, _)| name.clone())
    }

    fn active(&self, name: &str) -> bool {
        !self.cls.inputs[name].normal.unwrap_or(false)
    }

    fn pulse(&self, name: &str) -> Vec<Action> {
        vec![Action::Pulse(vec![(name.to_owned(), self.active(name))])]
    }

    fn local(&self, circuit: &Circuit) -> (Option<String>, Option<String>) {
        (
            self.find(&circuit.name, Some(Category::ControlBox), InputRole::Start),
            self.find(&circuit.name, Some(Category::ControlBox), InputRole::Stop),
        )
    }

    // ------------------------------------------------ 型

    fn initial(&mut self) {
        let sets: Vec<(String, bool)> = self
            .cls
            .inputs
            .iter()
            .filter(|(name, class)| class.category != Category::Answer && self.confirmed(name))
            .map(|(name, class)| (name.clone(), class.normal.unwrap_or(false)))
            .collect();
        let intent = self
            .cls
            .circuits
            .iter()
            .map(|c| (c.command.clone(), false))
            .collect();
        self.hold_timers = true;
        self.stage(
            "initial",
            "初期状態（すべての入力をふだんの値にする）".into(),
            vec![Action::Set(sets)],
            intent,
            true,
        );
        self.hold_timers = false;
        if let Some(stage) = self.stages.last_mut() {
            let basis = stage["basis"].as_array_mut().unwrap();
            basis.push(json!(
                "起動直後の保持はすべて OFF とする（シミュレータの初期値）"
            ));
            basis.push(json!(
                "初期状態ではタイマを待たない（タイマの途中の値に従う出力は期待値にしない）"
            ));
        }
        // Inputs set here are not "touched" by a template.
        self.touched.clear();
        self.rest = self.state.clone();
    }

    /// Stop must break the run when it leaves its resting value. Checked
    /// on the facts: start the circuit (in central select for a remote
    /// stop), then set the stop off its resting value.
    fn check_stop(
        &mut self,
        circuit: &Circuit,
        stop: &str,
        start: Option<&str>,
        select: Option<&str>,
    ) {
        let command = circuit.command.clone();
        if !self.reach(&command).contains(stop) {
            self.question(
                "stop_not_found",
                &[stop, &command],
                format!("停止 {stop} が {command} の条件に現れない"),
                vec![],
            );
            return;
        }
        let Some(start) = start else {
            return;
        };
        let normal = self.cls.inputs[stop].normal.unwrap_or(false);
        let prepare: Vec<Action> = select
            .map(|select| Action::Set(vec![(select.to_owned(), self.active(select))]))
            .into_iter()
            .collect();
        let pressed = Action::Set(vec![(stop.to_owned(), !normal)]);
        let mark = self.mark();
        self.apply(&prepare);
        self.apply(&self.pulse(start));
        let wrong = if self.lookup(&self.state, &command) == Some(true) {
            self.apply(std::slice::from_ref(&pressed));
            (self.lookup(&self.state, &command) == Some(true)).then(|| {
                format!(
                    "{start} で入れたあと {stop} を {} にしても切れない",
                    on_off(!normal)
                )
            })
        } else {
            // Not running with the stop at rest: does it run the other way?
            self.restore(mark.clone());
            self.apply(&prepare);
            self.apply(std::slice::from_ref(&pressed));
            self.apply(&self.pulse(start));
            (self.lookup(&self.state, &command) == Some(true)).then(|| {
                format!(
                    "{stop} がふだんの値では {start} で入らず、{} にすると入る",
                    on_off(!normal)
                )
            })
        };
        self.restore(mark);
        let Some(wrong) = wrong else {
            return;
        };
        let cause = self
            .facts
            .entries
            .get(&command)
            .map(Entry::cause)
            .unwrap_or_default();
        let rest = if normal { "ON（NC）" } else { "OFF（NO）" };
        self.question(
            "stop_polarity",
            &[stop, &command],
            format!("停止 {stop} はふだん {rest} と分類したが、回路の事実では {wrong}"),
            vec![format!("{command} = {cause}")],
        );
    }

    fn run_circuit(&mut self, index: usize) {
        let circuit = &self.cls.circuits[index];
        let name = circuit.name.clone();
        let (start, stop) = self.local(circuit);
        let select = self.find(&name, None, InputRole::CentralSelect);
        let remote_start = self.find(&name, Some(Category::Remote), InputRole::Start);
        let remote_stop = self.find(&name, Some(Category::Remote), InputRole::Stop);
        if let Some(stop) = &stop {
            self.check_stop(circuit, stop, start.as_deref(), None);
        }
        if let Some(stop) = &remote_stop {
            self.check_stop(circuit, stop, remote_start.as_deref(), select.as_deref());
        }
        let on = self.circuit_intent(circuit, true, true);
        let off = self.circuit_intent(circuit, false, false);
        match (&start, &stop) {
            (Some(start), Some(stop)) => {
                self.stage(
                    "run_circuit",
                    format!("{name} 現場起動（{start}）"),
                    self.pulse(start),
                    on.clone(),
                    false,
                );
                self.stage(
                    "run_circuit",
                    format!("{name} 現場停止（{stop}）"),
                    self.pulse(stop),
                    off.clone(),
                    false,
                );
            }
            _ => self.question(
                "missing_role",
                &[&circuit.command],
                format!(
                    "回路 {name} に確認済みの現場の起動・停止（control_box の start・stop）がない"
                ),
                vec![],
            ),
        }
        let remote = match (&remote_start, &remote_stop) {
            (Some(a), Some(b)) => Some((a.clone(), b.clone())),
            _ => None,
        };
        let Some(select) = select else {
            if let Some((rs, rp)) = remote {
                self.stage(
                    "run_circuit",
                    format!("{name} 遠隔起動（{rs}）"),
                    self.pulse(&rs),
                    on.clone(),
                    false,
                );
                self.stage(
                    "run_circuit",
                    format!("{name} 遠隔停止（{rp}）"),
                    self.pulse(&rp),
                    off.clone(),
                    false,
                );
            }
            return;
        };
        let command = circuit.command.clone();
        let active = self.active(&select);
        self.stage(
            "run_circuit",
            format!("{name} 中央選択（{select} を入れる）"),
            vec![Action::Set(vec![(select.clone(), active)])],
            off.clone(),
            false,
        );
        if let Some(start) = &start {
            let mark = self.mark();
            self.apply(&self.pulse(start));
            let fact = self.lookup(&self.state, &command);
            let cause = self
                .facts
                .entries
                .get(&command)
                .map(Entry::cause)
                .unwrap_or_default();
            self.restore(mark);
            match fact {
                Some(false) => self.stage(
                    "run_circuit",
                    format!("{name} 中央選択中の現場起動は無視される（{start}）"),
                    self.pulse(start),
                    off.clone(),
                    false,
                ),
                Some(true) => self.question(
                    "local_not_blocked",
                    &[start, &select, &command],
                    format!("中央選択（{select}）中も現場起動 {start} で {command} が入る"),
                    vec![format!("{command} = {cause}")],
                ),
                None => self.question(
                    "local_not_blocked",
                    &[start, &select, &command],
                    format!("中央選択（{select}）中に現場起動 {start} で {command} が入るか事実から決まらない"),
                    vec![format!("{command} = {cause}")],
                ),
            }
        }
        match remote {
            Some((rs, rp)) => {
                self.stage(
                    "run_circuit",
                    format!("{name} 遠隔起動（{rs}）"),
                    self.pulse(&rs),
                    on.clone(),
                    false,
                );
                self.stage(
                    "run_circuit",
                    format!("{name} 遠隔停止（{rp}）"),
                    self.pulse(&rp),
                    off.clone(),
                    false,
                );
            }
            None => self.question(
                "missing_role",
                &[&select, &command],
                format!("回路 {name} は中央選択 {select} があるのに、確認済みの遠隔の起動・停止（remote の start・stop）がない"),
                vec![],
            ),
        }
        self.stage(
            "run_circuit",
            format!("{name} 現場に戻す（{select} を戻す）"),
            vec![Action::Set(vec![(select.clone(), !active)])],
            off,
            false,
        );
    }

    fn start_stop(&mut self, circuit: usize, template: &str, label: &str, run: bool) {
        let c = &self.cls.circuits[circuit];
        let (start, stop) = self.local(c);
        let Some(input) = (if run { start } else { stop }) else {
            return;
        };
        let name = c.name.clone();
        let intent = self.circuit_intent(c, run, run);
        let what = if run { "起動" } else { "停止" };
        self.stage(
            template,
            format!("{label}{name} を{what}（{input}）"),
            self.pulse(&input),
            intent,
            false,
        );
    }

    fn command_on(&self, circuit: usize) -> bool {
        self.lookup(&self.state, &self.cls.circuits[circuit].command) == Some(true)
    }

    /// Returns false when a latch the contact sets has no reset input.
    fn alarm(&mut self, contact: &str) -> bool {
        let class = self.cls.inputs[contact].clone();
        let normal = class.normal.unwrap_or(false);
        let commands: BTreeSet<String> = self
            .cls
            .circuits
            .iter()
            .map(|c| c.command.clone())
            .collect();
        let statuses: BTreeSet<String> = self
            .cls
            .circuits
            .iter()
            .flat_map(|c| c.status.iter().cloned())
            .collect();
        let affected: Vec<String> = self
            .cls
            .observe
            .iter()
            .filter(|o| self.reach(o).contains(contact))
            .cloned()
            .collect();
        if affected.is_empty() {
            self.question(
                "no_effect",
                &[contact],
                format!("{contact} はどの監視出力にも効かない"),
                vec![],
            );
            self.reasons
                .insert(contact.to_owned(), "どの監視出力にも効かない".into());
            return true;
        }
        let alarms: Vec<String> = affected
            .iter()
            .filter(|o| !statuses.contains(*o) && !self.cls.observe_status.contains(*o))
            .filter(|o| self.reach_without(o, &commands).contains(contact))
            .cloned()
            .collect();
        let blocked: Vec<usize> = (0..self.cls.circuits.len())
            .filter(|&i| self.reach(&self.cls.circuits[i].command).contains(contact))
            .collect();
        let title = match &class.comment {
            Some(comment) => format!("{contact}（{comment}）"),
            None => contact.to_owned(),
        };
        // (a) run the circuits the contact stops.
        for &i in &blocked {
            self.start_stop(i, "alarm_contact", &format!("{title} の前に "), true);
        }
        // (b) contact off normal.
        let mut intent = Vec::new();
        for o in &alarms {
            if let Some(rest) = self.lookup(&self.rest, o) {
                intent.push((o.clone(), !rest));
            }
        }
        for &i in &blocked {
            intent.extend(self.circuit_intent(&self.cls.circuits[i], false, false));
        }
        self.stage(
            "alarm_contact",
            format!("{title} を異常にする"),
            vec![Action::Set(vec![(contact.to_owned(), !normal)])],
            intent,
            false,
        );
        // (c) contact back to normal: what stays is what latches.
        self.stage(
            "alarm_contact",
            format!("{title} を戻す"),
            vec![Action::Set(vec![(contact.to_owned(), normal)])],
            vec![],
            false,
        );
        for o in &alarms {
            let (now, rest) = (self.lookup(&self.state, o), self.lookup(&self.rest, o));
            if now.is_some() && now == rest {
                self.question(
                    "not_latched",
                    &[o, contact],
                    format!("{o} は {contact} を戻すと消える（保持しない）"),
                    vec![self.fact_line(o, now.unwrap())],
                );
            }
        }
        let mut owners: BTreeSet<String> = alarms.iter().cloned().collect();
        for &i in &blocked {
            owners.insert(self.cls.circuits[i].command.clone());
        }
        let holding: Vec<String> = owners
            .iter()
            .flat_map(|o| {
                // The owner itself may be the latch (LD X20, SET B210).
                let mut found = self.reach(o);
                found.insert(o.clone());
                found
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter(|l| self.facts.entries.get(l).is_some_and(Entry::is_latch))
            .filter(|l| !commands.contains(l))
            .filter(|l| self.reach(l).contains(contact))
            .filter(|l| {
                let (now, rest) = (self.lookup(&self.state, l), self.lookup(&self.rest, l));
                now.is_some() && rest.is_some() && now != rest
            })
            .collect();
        if !holding.is_empty() {
            // (d) the latch keeps the circuit from starting.
            for &i in &blocked {
                let command = self.cls.circuits[i].command.clone();
                let reach = self.reach(&command);
                if !holding.iter().any(|l| reach.contains(l)) {
                    continue;
                }
                let c = &self.cls.circuits[i];
                let (Some(start), _) = self.local(c) else {
                    continue;
                };
                let name = c.name.clone();
                let intent = self.circuit_intent(c, false, false);
                self.stage(
                    "alarm_contact",
                    format!("{title} の警報中は {name} を起動できない（{start}）"),
                    self.pulse(&start),
                    intent,
                    false,
                );
            }
            // (e) reset.
            let mut resets = BTreeSet::new();
            let mut facts = Vec::new();
            for l in &holding {
                let entry = &self.facts.entries[l];
                facts.push(self.latch_line(entry));
                let Some(slot) = &entry.reset else { continue };
                let mut leaves = Vec::new();
                slot.term.leaves(false, &mut leaves);
                for (name, _) in leaves {
                    let is_reset = self
                        .cls
                        .inputs
                        .get(&name)
                        .is_some_and(|class| class.role == Some(InputRole::Reset));
                    if is_reset && self.confirmed(&name) {
                        resets.insert(name);
                    }
                }
            }
            if resets.is_empty() {
                let mut devices: Vec<&str> = holding.iter().map(String::as_str).collect();
                devices.push(contact);
                self.question(
                    "no_reset",
                    &devices,
                    format!(
                        "{} を解除する条件に、確認済みの復帰（role reset）の入力がない",
                        holding.join("・")
                    ),
                    facts,
                );
                return false;
            }
            let mut intent = Vec::new();
            for o in &alarms {
                if let Some(rest) = self.lookup(&self.rest, o) {
                    intent.push((o.clone(), rest));
                }
            }
            let pulses = resets
                .iter()
                .map(|name| (name.clone(), self.active(name)))
                .collect::<Vec<_>>();
            let names = resets.iter().cloned().collect::<Vec<_>>().join("・");
            self.stage(
                "alarm_contact",
                format!("{title} の警報を復帰する（{names}）"),
                vec![Action::Pulse(pulses)],
                intent,
                false,
            );
        }
        // (f) runs again, then stop.
        for &i in &blocked {
            self.start_stop(i, "alarm_contact", &format!("{title} の復帰後に "), true);
            self.start_stop(i, "alarm_contact", &format!("{title} の試験の後に "), false);
        }
        for i in 0..self.cls.circuits.len() {
            if self.command_on(i) {
                self.start_stop(i, "alarm_contact", &format!("{title} の試験の後に "), false);
            }
        }
        true
    }

    fn alarms(&mut self) {
        let contacts: Vec<String> = self
            .cls
            .inputs
            .iter()
            .filter(|(name, class)| {
                matches!(
                    class.category,
                    Category::AlarmContact | Category::Breaker | Category::UnitStatus
                ) && self.confirmed(name)
            })
            .map(|(name, _)| name.clone())
            .collect();
        let mut deferred = Vec::new();
        for contact in contacts {
            let mark = self.mark();
            if !self.alarm(&contact) {
                self.restore(mark);
                deferred.push(contact);
            }
        }
        // A latch nobody can reset would spoil the stages after it.
        for contact in deferred {
            self.alarm(&contact);
        }
    }

    fn bypasses(&mut self) {
        let inputs: Vec<String> = self
            .cls
            .inputs
            .iter()
            .filter(|(name, class)| class.role == Some(InputRole::Bypass) && self.confirmed(name))
            .map(|(name, _)| name.clone())
            .collect();
        for input in inputs {
            self.bypass(&input);
        }
    }

    /// The command of each circuit (with its answer and status) at its fact
    /// value after the actions.
    fn fact_intent(&mut self, circuits: &[usize], actions: &[Action]) -> Vec<(String, bool)> {
        let mark = self.mark();
        self.apply(actions);
        let values: Vec<Option<bool>> = circuits
            .iter()
            .map(|&i| self.lookup(&self.state, &self.cls.circuits[i].command))
            .collect();
        self.restore(mark);
        circuits
            .iter()
            .zip(values)
            .filter_map(|(&i, value)| {
                value.map(|v| self.circuit_intent(&self.cls.circuits[i], v, v))
            })
            .flatten()
            .collect()
    }

    /// With the circuit running, set the bypass off its resting value and
    /// back: alarms that read it (and no alarm contact) change from the
    /// initial state; the command and the other outputs follow the facts.
    fn bypass(&mut self, input: &str) {
        let class = self.cls.inputs[input].clone();
        let normal = class.normal.unwrap_or(false);
        let circuits: Vec<usize> = (0..self.cls.circuits.len())
            .filter(|&i| {
                let circuit = &self.cls.circuits[i];
                class.circuit.as_deref() == Some(circuit.name.as_str())
                    || self.reach(&circuit.command).contains(input)
            })
            .collect();
        let statuses: BTreeSet<String> = self
            .cls
            .circuits
            .iter()
            .flat_map(|c| c.status.iter().cloned())
            .collect();
        let alarms: Vec<String> = self
            .cls
            .observe
            .iter()
            .filter(|o| !statuses.contains(*o) && !self.cls.observe_status.contains(*o))
            .filter(|o| {
                // An alarm the bypass only masks follows its contact (at
                // rest here), so it gets its fact value, not the intent.
                let reach = self.reach(o);
                reach.contains(input)
                    && !reach.iter().any(|d| {
                        self.cls.inputs.get(d).is_some_and(|c| {
                            matches!(
                                c.category,
                                Category::AlarmContact | Category::Breaker | Category::UnitStatus
                            )
                        })
                    })
            })
            .cloned()
            .collect();
        let title = match &class.comment {
            Some(comment) => format!("{input}（{comment}）"),
            None => input.to_owned(),
        };
        for &i in &circuits {
            self.start_stop(i, "bypass", &format!("{title} のバイパスの前に "), true);
        }
        let on = vec![Action::Set(vec![(input.to_owned(), !normal)])];
        let mut intent = Vec::new();
        for o in &alarms {
            if let Some(rest) = self.lookup(&self.rest, o) {
                intent.push((o.clone(), !rest));
            }
        }
        intent.extend(self.fact_intent(&circuits, &on));
        self.stage(
            "bypass",
            format!("{title} をバイパスにする"),
            on,
            intent,
            false,
        );
        let off = vec![Action::Set(vec![(input.to_owned(), normal)])];
        let intent = self.fact_intent(&circuits, &off);
        self.stage(
            "bypass",
            format!("{title} のバイパスを戻す"),
            off,
            intent,
            false,
        );
        for i in 0..self.cls.circuits.len() {
            if self.command_on(i) {
                self.start_stop(i, "bypass", &format!("{title} の試験の後に "), false);
            }
        }
    }

    fn answer_faults(&mut self, index: usize) {
        let circuit = &self.cls.circuits[index];
        let Some(answer) = circuit.answer.clone() else {
            return;
        };
        if !self.confirmed(&answer) {
            return;
        }
        let (Some(start), Some(stop)) = self.local(circuit) else {
            return;
        };
        let name = circuit.name.clone();
        let command = circuit.command.clone();
        let intent = |command_on: bool, answer_on: bool| -> Vec<(String, bool)> {
            self.circuit_intent(&self.cls.circuits[index], command_on, answer_on)
        };
        let steps = [
            (
                format!("{name} 起動時にアンサーOFF固着（{answer}、{start}）"),
                vec![
                    Action::Fault("fan_stuck_off", answer.clone()),
                    Action::Pulse(vec![(start.clone(), self.active(&start))]),
                ],
                intent(true, false),
            ),
            (
                format!("{name} アンサー復帰（{answer} が {command} に従う）"),
                vec![Action::Fault("fan_recover", answer.clone())],
                intent(true, true),
            ),
            (
                format!("{name} 停止時にアンサーON固着（{answer}、{stop}）"),
                vec![
                    Action::Fault("fan_stuck_on", answer.clone()),
                    Action::Pulse(vec![(stop.clone(), self.active(&stop))]),
                ],
                intent(false, true),
            ),
            (
                format!("{name} アンサー復帰（{answer} が {command} に従う）"),
                vec![Action::Fault("fan_recover", answer.clone())],
                intent(false, false),
            ),
        ];
        for (label, actions, intent) in steps {
            self.stage("answer_fault", label, actions, intent, false);
        }
    }

    fn uncovered(&self) -> Vec<Value> {
        self.cls
            .inputs
            .iter()
            .filter(|(name, _)| self.confirmed(name) && !self.touched.contains(*name))
            .map(|(name, class)| {
                let reason = self.reasons.get(name).cloned().unwrap_or_else(|| {
                    match (class.category, class.role) {
                        (Category::Other, _) => "型のない分類（other）".to_owned(),
                        (_, Some(role))
                            if matches!(role, InputRole::LampTest | InputRole::Other) =>
                        {
                            format!("型のない役（{}）", role.key())
                        }
                        (_, Some(InputRole::Reset)) => "どの保持の解除にも使わなかった".to_owned(),
                        _ if class.circuit.is_none()
                            && matches!(
                                class.category,
                                Category::ControlBox | Category::Remote
                            ) =>
                        {
                            "回路に結びついていない".to_owned()
                        }
                        _ => "どの型でも使わなかった".to_owned(),
                    }
                });
                json!({ "device": name, "reason": reason, "comment": class.comment })
            })
            .collect()
    }
}

/// Build the draft scenario for a project and a classification.
fn draft(ir: &TrialIr, classification: &str) -> Result<Value, String> {
    let cls = parse_classification(ir, classification)?;
    let mut roots: Vec<String> = cls.observe.clone();
    for circuit in &cls.circuits {
        roots.push(circuit.command.clone());
        roots.extend(circuit.status.iter().cloned());
    }
    let facts = build_facts(ir, &roots)?;
    let mut draft = Draft::new(&cls, facts);
    draft.initial();
    for index in 0..cls.circuits.len() {
        draft.run_circuit(index);
    }
    draft.alarms();
    draft.bypasses();
    for index in 0..cls.circuits.len() {
        draft.answer_faults(index);
    }
    let uncovered = draft.uncovered();
    let system: Vec<Value> = draft
        .system
        .iter()
        .map(|name| json!({ "device": name, "note": SYSTEM_NOTE }))
        .collect();
    let heartbeats: Vec<Value> = cls
        .heartbeats
        .iter()
        .map(|name| json!({ "device": name, "note": HEARTBEAT_NOTE }))
        .collect();
    Ok(json!({
        "version": 1,
        "stages": draft.stages,
        "questions": draft.questions,
        "uncovered": uncovered,
        "system_devices": system,
        "heartbeats": heartbeats,
    }))
}

fn summary(scenario: &Value) -> String {
    let list = |key: &str| scenario[key].as_array().cloned().unwrap_or_default();
    let (stages, questions, uncovered) = (list("stages"), list("questions"), list("uncovered"));
    let mut out = format!(
        "段階 {} 件、問い {} 件、触れない入力 {} 件\n",
        stages.len(),
        questions.len(),
        uncovered.len()
    );
    for stage in &stages {
        out.push_str(&format!(
            "  {} [{}] {}（待ち {} ms、期待 {} 点）\n",
            stage["id"].as_str().unwrap_or("?"),
            stage["template"].as_str().unwrap_or("?"),
            stage["label"].as_str().unwrap_or("?"),
            stage["settle_ms"],
            stage["expect"].as_object().map_or(0, Map::len)
        ));
    }
    if !questions.is_empty() {
        out.push_str("問い:\n");
        for q in &questions {
            out.push_str(&format!(
                "  - [{}] {}\n",
                q["kind"].as_str().unwrap_or("?"),
                q["text"].as_str().unwrap_or("?")
            ));
        }
    }
    let system = list("system_devices");
    if !system.is_empty() {
        let names: Vec<&str> = system.iter().filter_map(|d| d["device"].as_str()).collect();
        out.push_str(&format!(
            "システムの番地（{SYSTEM_NOTE}）: {}\n",
            names.join("、")
        ));
    }
    let heartbeats = list("heartbeats");
    if !heartbeats.is_empty() {
        let names: Vec<&str> = heartbeats
            .iter()
            .filter_map(|d| d["device"].as_str())
            .collect();
        out.push_str(&format!("{HEARTBEAT_NOTE}: {}\n", names.join("、")));
    }
    if !uncovered.is_empty() {
        out.push_str("触れない入力:\n");
        for item in &uncovered {
            out.push_str(&format!(
                "  - {}: {}\n",
                item["device"].as_str().unwrap_or("?"),
                item["reason"].as_str().unwrap_or("?")
            ));
        }
    }
    out
}

pub(crate) fn run(args: impl Iterator<Item = std::ffi::OsString>) -> Result<(), String> {
    let mut project = None;
    let mut tree = None;
    let mut classification = None;
    let mut json_path = None;
    let mut args = args.map(|arg| arg.to_string_lossy().into_owned());
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--tree-from" => tree = Some(PathBuf::from(args.next().ok_or(USAGE)?)),
            "--classification" => classification = Some(PathBuf::from(args.next().ok_or(USAGE)?)),
            "--json" => json_path = Some(PathBuf::from(args.next().ok_or(USAGE)?)),
            _ if project.is_none() => project = Some(PathBuf::from(arg)),
            _ => return Err(USAGE.into()),
        }
    }
    let (Some(project), Some(classification)) = (project, classification) else {
        return Err(USAGE.into());
    };
    let text = std::fs::read_to_string(&classification)
        .map_err(|error| format!("{} を読めません: {error}", classification.display()))?;
    let options = Options {
        tree_from: tree,
        ..Options::default()
    };
    let scenario = analyse(&project, &options, &text)?;
    print!("{}", summary(&scenario));
    if let Some(path) = json_path {
        let text = serde_json::to_string_pretty(&scenario).map_err(|error| error.to_string())?;
        std::fs::write(&path, text)
            .map_err(|error| format!("{} に書けません: {error}", path.display()))?;
    }
    Ok(())
}

fn analyse(project: &Path, options: &Options, classification: &str) -> Result<Value, String> {
    let (_, ir) = gx3sim_reader::convert(project, options)?;
    draft(&ir, classification)
}

#[cfg(test)]
mod tests;
