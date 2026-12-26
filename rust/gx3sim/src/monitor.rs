//! Single-station monitor host for GX3 originals. Listens on loopback unless --listen says otherwise.
mod checkpoint;
mod demo_fan;
mod fan;
mod circuits;
mod device_monitor;
mod history;
mod multi_host;
mod multi_circuits;
mod multi_session;
mod original;
mod scenario;
mod session;
mod valve;
pub(crate) mod upload;

use crate::project_input;
use axum::extract::{DefaultBodyLimit, Multipart, Path as RoutePath, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use circuits::Circuits;
use gx3sim_engine::scan_boundary::ScanIo;
use gx3sim_reader::Options;
use gx3sim_reader::{archive::Archive, project as saved_project, tree::Tree};
use original::OriginalInfo;
use serde_json::{json, Value};
pub(crate) use session::Point;
use session::{Command, Reply, Session, View};
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::ffi::OsString;
use std::future::{Future, IntoFuture};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{oneshot, watch, OwnedSemaphorePermit, Semaphore};
use tokio_stream::wrappers::WatchStream;
use tokio_stream::StreamExt;

const USAGE: &str = "使い方: gx3sim --monitor 標準GX3 [--tree-from 圧縮GX3] [--initial 初期化方式] [--dm-member 保存メモリ] [--operation-error skip-zero|stop|skip] [--scan-ms 周期] [--set-file 入力] [--cpu-settings 設定JSON（IEC XML）] [--watch 番地] [--manual-input 番地] [--layout レイアウトJSON] [--assets 配信ディレクトリ] [--state-file 保存先.gx3state] [--resume 保存済み.gx3state] [--scan-timing] [--end-digests] [--slmp [IPアドレス:]ポート [--slmp-write 番地|先頭-末尾]... [--slmp-label-write ラベル名]... [--slmp-remote-control] [--slmp-reply-after-end]] [--listen [IPアドレス:]ポート] [--allow-host ホスト名]...\n       gx3sim --monitor --open --assets 配信ディレクトリ [--state-file 保存先.gx3state]";

const EQUIPMENT_USAGE: &str = "設備の追加: gx3sim --monitor 標準GX3 --fan-model 設備設定.json [監視オプション...]\n       gx3sim --monitor --demo-fan --assets 配信ディレクトリ [--fan-analog] [--fan-delay-ms 始動遅れ] [--resume 保存済み.gx3state] [--slmp ポート [--slmp-write 番地]...]";
type LoopbackSocket = (u32, u16, SocketAddr);
const ETHERNET_USAGE: &str = "--loopback-socket ユニット番号(16進),コネクション番号,ループバックIP:ポート";
const HTTP_DRAIN_TIMEOUT: Duration = Duration::from_secs(3);

struct Config {
    path: PathBuf,
    demo_fan_delay_ms: Option<u64>,
    demo_fan_analog: bool,
    fan_model: Option<fan::Definition>,
    valve_model: Option<valve::Definition>,
    options: Options,
    points: Vec<Point>,
    manual: Vec<Point>,
    layout: Option<PathBuf>,
    assets: Option<PathBuf>,
    state_file: Option<PathBuf>,
    resume: Option<PathBuf>,
    timing: bool,
    end_digests: bool,
    slmp_port: Option<SocketAddr>,
    slmp_writes: Vec<Point>,
    // Upper-case label names (a label and everything under it) SLMP may write.
    slmp_label_writes: Vec<String>,
    slmp_remote_control: bool,
    slmp_reply_after_end: bool,
    loopback_socket: Option<LoopbackSocket>,
    listen: SocketAddr,
    allowed_hosts: Vec<String>,
}

/// Watched devices of one run, and separately its manual inputs or SLMP write permissions.
/// An SLMP range such as `ZR0-ZR10239` counts as one, however many words it covers.
const POINT_LIMIT: usize = 4096;
/// How far the devices of the sheet shown first may fill the watched devices by themselves.
const SHEET_POINT_LIMIT: usize = 512;

impl Config {
    fn add_watch(points: &mut Vec<Point>, name: &str, manual: bool) -> Result<(), String> {
        Self::add_point(points, Point::parse(name)?, manual, false)
    }

    fn add_point(points: &mut Vec<Point>, point: Point, manual: bool, slmp: bool) -> Result<(), String> {
        if points.len() >= POINT_LIMIT || points.iter().any(|p| p.name == point.name) {
            return Err(format!(
                "監視点が上限を超えたか重複しています: {}",
                point.name
            ));
        }
        if manual {
            if points.iter().any(|p| p.overlaps(&point)) {
                return Err(format!("入力の割付範囲が重複しています: {}", point.name));
            }
            if slmp {
                point.validate_slmp_write()?;
            } else {
                point.validate_input()?;
            }
        }
        points.push(point);
        Ok(())
    }

    fn parse(path: PathBuf, mut args: impl Iterator<Item = OsString>) -> Result<Self, String> {
        let demo_fan_delay_ms = (path == Path::new("--demo-fan")).then_some(400);
        let mut config = Self {
            path,
            demo_fan_delay_ms,
            demo_fan_analog: false,
            fan_model: None,
            valve_model: None,
            options: Options::default(),
            points: vec![],
            manual: vec![],
            layout: None,
            assets: None,
            state_file: None,
            resume: None,
            timing: false,
            end_digests: false,
            slmp_port: None,
            slmp_writes: Vec::new(),
            slmp_label_writes: Vec::new(),
            slmp_remote_control: false,
            slmp_reply_after_end: false,
            loopback_socket: None,
            listen: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            allowed_hosts: Vec::new(),
        };
        while let Some(flag) = args.next() {
            let flag = flag.to_str().ok_or(USAGE)?;
            if config.demo_fan_delay_ms.is_some()
                && !matches!(flag, "--fan-delay-ms" | "--fan-analog" | "--assets" | "--state-file" | "--resume" | "--slmp" | "--slmp-write" | "--slmp-remote-control" | "--slmp-reply-after-end")
            {
                return Err(format!("送風機サンプルでは未対応の設定です: {flag}"));
            }
            match flag {
                "--fan-analog" if config.demo_fan_delay_ms.is_some() => config.demo_fan_analog = true,
                "--fan-delay-ms" if config.demo_fan_delay_ms.is_some() => {
                    config.demo_fan_delay_ms = Some(
                        project_input::argument(flag, &mut args)?
                            .parse::<u64>()
                            .ok()
                            .filter(|delay| *delay <= 60_000)
                            .ok_or("始動遅れは0〜60000 msで指定してください")?,
                    );
                }
                "--fan-model" if config.fan_model.is_none() => {
                    let path = PathBuf::from(args.next().ok_or(USAGE)?);
                    config.fan_model = Some(fan::Definition::read(&path)?);
                }
                "--valve-model" if config.valve_model.is_none() => {
                    let path = PathBuf::from(args.next().ok_or(USAGE)?);
                    let text = std::fs::read_to_string(path).map_err(|error| format!("バルブ設定: {error}"))?;
                    config.valve_model = Some(valve::Definition::parse(&text)?);
                }
                "--scan-timing" => config.timing = true,
                "--end-digests" => config.end_digests = true,
                "--slmp" if config.slmp_port.is_none() => {
                    config.slmp_port = Some(
                        listen_address(&project_input::argument(flag, &mut args)?)
                            .ok_or("監視用SLMPは ポート または IPアドレス:ポート で指定してください")?,
                    );
                }
                "--listen" => {
                    config.listen = listen_address(&project_input::argument(flag, &mut args)?)
                        .ok_or("--listen は ポート または IPアドレス:ポート で指定してください")?;
                }
                "--allow-host" => {
                    let name = project_input::argument(flag, &mut args)?;
                    if name.is_empty()
                        || name.len() > 253
                        || !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
                        || config.allowed_hosts.len() >= 16
                    {
                        return Err(format!("--allow-host にはホスト名だけを指定してください: {name}"));
                    }
                    config.allowed_hosts.push(name.to_ascii_lowercase());
                }
                "--slmp-write" => {
                    let value = project_input::argument(flag, &mut args)?;
                    let point = if value.contains('-') {
                        Point::parse_span(&value)?
                    } else {
                        Point::parse(&value)?
                    };
                    Self::add_point(&mut config.slmp_writes, point, true, true)?;
                }
                "--slmp-label-write" => {
                    let name = project_input::argument(flag, &mut args)?.to_ascii_uppercase();
                    if name.is_empty() || config.slmp_label_writes.len() >= 512 || config.slmp_label_writes.contains(&name) {
                        return Err(format!("SLMPで書き込むラベルが空か、上限を超えたか重複しています: {name}"));
                    }
                    config.slmp_label_writes.push(name);
                }
                "--slmp-remote-control" => config.slmp_remote_control = true,
                "--slmp-reply-after-end" => config.slmp_reply_after_end = true,
                "--loopback-socket" => {
                    let value = project_input::argument(flag, &mut args)?;
                    let (unit, rest) = value
                        .split_once(',')
                        .ok_or("use --loopback-socket UNIT,CONNECTION,IP:PORT")?;
                    let (connection, endpoint) = rest
                        .split_once(',')
                        .ok_or("use --loopback-socket UNIT,CONNECTION,IP:PORT")?;
                    config.loopback_socket = Some((
                        u32::from_str_radix(unit, 16).map_err(|_| "invalid Ethernet unit number")?,
                        connection.parse().map_err(|_| "invalid Ethernet connection number")?,
                        endpoint.parse().map_err(|_| "invalid Ethernet endpoint")?,
                    ));
                }
                "--tree-from" => {
                    config.options.tree_from = Some(PathBuf::from(args.next().ok_or(USAGE)?))
                }
                "--layout" => config.layout = Some(PathBuf::from(args.next().ok_or(USAGE)?)),
                "--state-file" | "--resume" => {
                    let path = checkpoint::state_path(PathBuf::from(args.next().ok_or(USAGE)?))?;
                    if flag == "--state-file" {
                        config.state_file = Some(path);
                    } else {
                        config.resume = Some(path);
                    }
                }
                "--assets" => {
                    config.assets = Some(
                        PathBuf::from(args.next().ok_or(USAGE)?)
                            .canonicalize()
                            .map_err(|e| e.to_string())?,
                    )
                }
                "--watch" | "--manual-input" => {
                    let points = if flag == "--watch" {
                        &mut config.points
                    } else {
                        &mut config.manual
                    };
                    Self::add_watch(
                        points,
                        &project_input::argument(flag, &mut args)?,
                        flag == "--manual-input",
                    )?;
                }
                "--cpu-settings" | "--initial" | "--dm-member" | "--scan-ms" | "--operation-error" | "--set"
                | "--set-file" | "--set-at" => {
                    let value = project_input::argument(flag, &mut args)?;
                    project_input::setting(&mut config.options, flag, &value)?;
                }
                _ => return Err(format!("監視ホストの設定が未対応です: {flag}")),
            }
        }
        if !config.manual.is_empty() && !config.options.timed_inputs.is_empty() {
            return Err("手動入力と時刻指定入力は別々の試走として指定してください".into());
        }
        if config.loopback_socket.is_some()
            && (config.path.as_os_str().is_empty()
                || config.state_file.is_some()
                || config.resume.is_some())
        {
            return Err(
                "--loopback-socket requires a project and cannot be combined with checkpoint files"
                    .into(),
            );
        }
        if config.resume.is_some() && config.path.as_os_str().is_empty() {
            return Err("--resume には同じ標準GX3と試走設定を指定してください".into());
        }
        if (config.fan_model.is_some() || config.valve_model.is_some()) && config.path.as_os_str().is_empty() {
            return Err("--fan-model には起動時の標準GX3を指定してください".into());
        }
        if config.slmp_port.is_none() && !config.slmp_writes.is_empty() {
            return Err("--slmp-write には --slmp を指定してください".into());
        }
        if config.slmp_port.is_none() && !config.slmp_label_writes.is_empty() {
            return Err("--slmp-label-write には --slmp を指定してください".into());
        }
        if !config.slmp_label_writes.is_empty() && !config.options.timed_inputs.is_empty() {
            return Err("時刻指定入力の試走ではSLMPを読取り専用にしてください".into());
        }
        if config.slmp_port.is_none() && config.slmp_remote_control {
            return Err("--slmp-remote-control には --slmp を指定してください".into());
        }
        if config.slmp_port.is_none() && config.slmp_reply_after_end {
            return Err("--slmp-reply-after-end には --slmp を指定してください".into());
        }
        if config.slmp_port.is_some() && config.path.as_os_str().is_empty() {
            return Err("SLMP試走には起動時の原本を指定してください".into());
        }
        if !config.slmp_writes.is_empty() && !config.options.timed_inputs.is_empty() {
            return Err("時刻指定入力の試走ではSLMPを読取り専用にしてください".into());
        }
        if let Some(point) = config.manual.iter().find(|point| {
            config
                .slmp_writes
                .iter()
                .any(|external| point.overlaps(external))
        }) {
            return Err(format!(
                "開始時入力とSLMP書込みの割付が重複しています: {}",
                point.name
            ));
        }
        Ok(config)
    }
}

struct Prepared {
    project: Value,
    original: Option<OriginalInfo>,
    layout: Option<Value>,
    circuits: Circuits,
    session: Session,
}

fn prepare(mut config: Config, name: &str, layout: Option<&Value>) -> Result<Prepared, String> {
    if let Some(delay_ms) = config.demo_fan_delay_ms {
        return demo_fan::prepare(delay_ms, config.resume.as_deref(), config.demo_fan_analog, &config.slmp_writes);
    }
    let definition = config.fan_model.take();
    let valve_definition = config.valve_model.take();
    if definition.is_some() && valve_definition.is_some() {
        return Err("送風機とバルブの設備設定は1試走につきどちらか一つを選んでください".into());
    }
    let valve = valve_definition.as_ref().map(valve::Valve::new).transpose()?;
    let fan = definition.as_ref().map(fan::Fan::new).transpose()?;
    if let Some(valve) = &valve {
        for point in config.manual.iter().chain(&config.slmp_writes) {
            valve.check_input(&point.range.area, point.range.start, point.range.points as u32)?;
        }
    }
    if let Some(fan) = &fan {
        for point in config.manual.iter().chain(&config.slmp_writes) {
            fan.check_input(point)?;
        }
    }
    let options = std::mem::take(&mut config.options);
    let tree_path = options.tree_from.clone();
    let (mut ir, mut doc) = project_input::convert(&config.path, options).map_err(|message| {
        if let Some(suffix) = message.strip_prefix(config.path.to_string_lossy().as_ref()) {
            format!("{name}{suffix}")
        } else {
            message
        }
    })?;
    if let (Some(definition), Some(fan)) = (&definition, &fan) {
        let scheduled = doc.trial.timed_inputs.iter().map(|timed| &timed.input);
        for input in doc.trial.inputs.iter().chain(scheduled) {
            fan.check_trial_input(&doc, input)?;
        }
        for name in definition.watch_names() {
            if !config.points.iter().any(|point| point.name == name) {
                Config::add_watch(&mut config.points, name, false)?;
            }
        }
        ir["equipment_fan"] = serde_json::to_value(definition).map_err(|error| error.to_string())?;
    }
    if let (Some(definition), Some(valve)) = (&valve_definition, &valve) {
        let scheduled = doc.trial.timed_inputs.iter().map(|timed| &timed.input);
        for input in doc.trial.inputs.iter().chain(scheduled) {
            let count = match input.type_code.as_str() {
                "Ar64" => 4,
                "Ar32" | "A32" | "A32s" => 2,
                _ => 1,
            };
            if let Ok(point) = Point::parse(&input.operand) {
                valve.check_input(&point.range.area, point.range.start, count)?;
            } else if let Some((area, address)) = gx3sim_ir::alias::assigned(&doc.label_device_aliases, &input.operand) {
                valve.check_input(area, *address, count)?;
            } else if !doc.labels.declarations.contains_key(&input.operand) {
                return Err(format!("バルブと入力の割付を照合できません: {}", input.operand));
            }
        }
        for name in definition.watch_names() {
            if !config.points.iter().any(|point| point.name == name) {
                Config::add_watch(&mut config.points, name, false)?;
            }
        }
        ir["equipment_valve"] = json!(definition);
    }
    let profiles = config
        .manual
        .iter()
        .map(|point| point.name.as_str())
        .collect::<Vec<_>>();
    let fingerprint = project_input::checkpoint_profile(&mut ir, &profiles)?;
    drop(ir);
    doc.source.name = name.to_owned();
    // Native conversion emits fixed_scan/event here only after confirming that
    // both their saved bodies and compiled rows consist solely of END.
    let unsupported_programs: Vec<_> = doc
        .plan
        .skipped_programs
        .iter()
        .filter(|(_, _, mode)| {
            !matches!(
                mode.as_str(),
                "standby" | "standby (unsupported executable body)" | "no_execution_type" | "fixed_scan" | "fixed_scan (no EI)" | "event"
            )
        })
        .map(|(position, name, mode)| {
            format!(
                "{} {} ({mode})",
                position,
                name.as_deref().unwrap_or("未命名")
            )
        })
        .collect();
    if doc.plan.sheets.is_empty()
        || !unsupported_programs.is_empty()
        || !doc.plan.not_run.is_empty()
    {
        let unsupported_sheets = doc
            .plan
            .not_run
            .iter()
            .map(|(key, reason)| format!("{key:?} {reason}"));
        let unsupported = unsupported_programs
            .into_iter()
            .chain(unsupported_sheets)
            .collect::<Vec<_>>()
            .join("、");
        return Err(format!(
            "{}: 実行シート {} 件、未実行プログラム {} 件、未実行シート {} 件。{}",
            doc.source.name,
            doc.plan.sheets.len(),
            doc.plan.skipped_programs.len(),
            doc.plan.not_run.len(),
            unsupported
        ));
    }
    let layout = config
        .layout
        .map(|path| {
            let data =
                std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let layout: Value =
                serde_json::from_str(&data).map_err(|e| format!("{}: {e}", path.display()))?;
            if layout["project_sha256"].as_str() != Some(&doc.source.sha256) {
                return Err("レイアウトとGX3原本のSHA-256が一致しません".to_owned());
            }
            Ok(layout)
        })
        .transpose()?
        .or_else(|| {
            layout
                .filter(|value| value["project_sha256"].as_str() == Some(&doc.source.sha256))
                .cloned()
        });
    let mut blocks = BTreeMap::new();
    for sheet in &doc.plan.sheets {
        blocks.entry((sheet.program_position, sheet.block_position)).or_insert_with(|| json!({
            "program_position": sheet.program_position, "block_position": sheet.block_position,
            "program_name": sheet.program_name, "block_name": sheet.block_name,
        }));
    }
    let diagnostics: Vec<_> = doc
        .plan
        .skipped_programs
        .iter()
        .map(|(position, name, mode)| {
            let mode = match mode.as_str() {
                "fixed_scan" | "event" => format!("{mode}（保存本文・MILともにENDのみ）"),
                "fixed_scan (no EI)" => "fixed_scan（割込みを許可する EI が無いため動きません）".to_owned(),
                other => other.to_owned(),
            };
            format!(
                "{} {}: {mode}",
                position,
                name.as_deref().unwrap_or("未命名")
            )
        })
        .collect();
    let mut project = json!({
        "name": doc.source.name, "sha256": doc.source.sha256, "tree_sha256": doc.source.tree_sha256,
        "readiness": "ready", "diagnostics": diagnostics, "blocks": blocks.into_values().collect::<Vec<_>>(),
        "scan_ms": doc.trial.scan_ms,
        "cpu_restart_supported": doc.latch_ranges.is_some(),
        "watch": config.points.iter().map(|point| &point.name).collect::<Vec<_>>(),
    });
    if let Some(definition) = definition {
        project["equipment_fan"] = json!(definition);
    }
    if let Some(definition) = valve_definition {
        project["equipment_valve"] = json!(definition);
    }
    let mut original = None;
    let circuits = match read_circuits(
        &config.path, tree_path.as_deref(), &doc, &mut project, Some(&mut original),
    ) {
        Ok(circuits) => circuits,
        Err(error) => {
            project["diagnostics"]
                .as_array_mut()
                .expect("project diagnostics")
                .push(json!(format!("シート表示: {error}")));
            Circuits::default()
        }
    };
    if config.slmp_port.is_some() {
        let watch_sheets: BTreeMap<_, _> = config
            .points
            .iter()
            .filter_map(|point| {
                circuits.sheets.iter().find_map(|(id, sheet)| {
                    let devices = sheet["devices"].as_array()?;
                    (sheet["language"] == "LD"
                        && devices
                            .iter()
                            .any(|device| device.as_str() == Some(point.name.as_str())))
                    .then_some((&point.name, id))
                })
            })
            .collect();
        project["watch_sheets"] = json!(watch_sheets);
    }
    let mut points = config.points;
    if let Some(devices) = layout
        .as_ref()
        .and_then(|layout| layout["devices"].as_array())
    {
        for name in devices.iter().filter_map(Value::as_str) {
            let point = Point::parse(name)?;
            if !points.iter().any(|p| p.name == point.name) {
                if points.len() >= POINT_LIMIT {
                    return Err("監視点の上限を超えています".into());
                }
                points.push(point);
            }
        }
    }
    if let Some(default) = project["default_sheet"]
        .as_str()
        .and_then(|id| circuits.sheets.get(id))
    {
        for name in default["devices"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if points.len() >= SHEET_POINT_LIMIT {
                break;
            }
            if let Ok(point) = Point::parse(name) {
                if !points.iter().any(|p| p.name == point.name) {
                    points.push(point);
                }
            }
        }
    }
    let mut session = Session::new(
        doc,
        points,
        config.manual,
        &circuits,
        fingerprint,
        config.timing,
        config.end_digests,
    )?;
    session.fan = fan;
    session.valve = valve;
    if let Some(socket) = config.loopback_socket {
        session.configure_loopback_socket(socket)?;
    }
    session.load_device_limits(&config.path);
    if config.slmp_port.is_some() {
        session.enable_slmp_labels(&config.path)?;
    }
    if let Some(path) = config.resume {
        session.restore_checkpoint(0, &checkpoint::read_file(&path)?)?;
    }
    Ok(Prepared {
        project,
        original,
        layout,
        circuits,
        session,
    })
}

#[derive(Clone)]
struct Project {
    info: Value,
    original: Option<Arc<OriginalInfo>>,
    layout: Option<Value>,
    sheets: Arc<BTreeMap<String, Value>>,
}

type SelectionReply = Result<Value, &'static str>;

struct Selection {
    name: String,
    config: Config,
    workspace: Option<(tempfile::TempDir, OwnedSemaphorePermit)>,
    reply: Option<oneshot::Sender<SelectionReply>>,
}

enum Message {
    Select(Box<Selection>),
    Prepared(u64, Project, Option<Box<Session>>),
    Command(Command, oneshot::Sender<Reply>),
    SlmpControl(crate::slmp::RemoteControl, mpsc::Sender<Result<(), u16>>),
    Observe(
        u64,
        String,
        Vec<Point>,
        oneshot::Sender<Result<Value, String>>,
    ),
    DeviceMonitor(u64, u64, device_monitor::Range, oneshot::Sender<Result<Value, String>>),
    Watch(u64, u64, Vec<WatchItem>, oneshot::Sender<Result<Value, String>>),
    History(history::Request, oneshot::Sender<Result<Value, String>>),
    Scenario(scenario::Operation, oneshot::Sender<Result<Value, String>>),
    SaveCheckpoint(
        checkpoint::SaveRequest,
        Option<(Arc<PathBuf>, watch::Sender<bool>)>,
        oneshot::Sender<checkpoint::Saved>,
    ),
    RestoreCheckpoint(
        u64,
        axum::body::Bytes,
        oneshot::Sender<checkpoint::Restored>,
    ),
    Shutdown,
}

fn reject_selection(selection: Box<Selection>, reason: &'static str) {
    if let Some(reply) = selection.reply {
        let _ = reply.send(Err(reason));
    }
}

fn read_circuits(
    path: &Path,
    tree_path: Option<&Path>,
    ir: &gx3sim_ir::TrialIr,
    project: &mut Value,
    original: Option<&mut Option<OriginalInfo>>,
) -> Result<Circuits, String> {
    let source = &ir.source;
    let archive = Archive::open(path)?;
    let tree = tree_path.map(Tree::open).transpose()?;
    if archive.sha256() != source.sha256
        || tree.as_ref().map(|tree| tree.sha256.as_str()) != source.tree_sha256.as_deref()
    {
        return Err("変換時と回路読込時の原本または補助ツリーの版が一致しません".into());
    }
    read_tag_fbs(&archive, project);
    let circuits = saved_project::schedule_with_tree(&archive, tree.as_ref())
        .map(|plan| Circuits::read(&archive, &plan, Some(ir), project));
    if let Some(original) = original {
        *original = Some(OriginalInfo::new(archive, Ok(tree)));
    }
    circuits
}

fn inspect_failed(
    path: &Path,
    tree_path: Option<&Path>,
    project: &mut Value,
    original: &mut Option<OriginalInfo>,
) -> Circuits {
    let Ok(archive) = Archive::open(path) else {
        return Circuits::default();
    };
    project["sha256"] = json!(archive.sha256());
    read_tag_fbs(&archive, project);
    let companion = tree_path.map(Tree::open).transpose();
    let tree = companion.as_ref().ok().and_then(Option::as_ref);
    let circuits = match saved_project::schedule_with_tree(&archive, tree) {
        Ok(plan) => inspect_viewable_circuits(&archive, tree, &plan, project),
        Err(_) => Circuits::unassigned_ladder(&archive, project),
    };
    *original = Some(OriginalInfo::new(archive, companion));
    circuits
}

fn inspect_viewable_circuits(
    archive: &Archive,
    tree: Option<&Tree>,
    plan: &saved_project::ProjectSchedule,
    project: &mut Value,
) -> Circuits {
    let mut blocks = BTreeMap::new();
    for row in plan.rows.iter().chain(&plan.standby) {
        blocks
            .entry((row.program_position, row.block_position - 1))
            .or_insert_with(|| {
                json!({
                    "program_position": row.program_position, "block_position": row.block_position - 1,
                    "program_name": row.program_name, "block_name": row.block_name,
                })
            });
    }
    if !blocks.is_empty() {
        project["readiness"] = json!("viewable");
        project["tree_sha256"] = json!(tree.map(|tree| &tree.sha256));
        project["blocks"] = json!(blocks.into_values().collect::<Vec<_>>());
    }
    Circuits::read(archive, plan, None, project)
}

fn read_tag_fbs(archive: &Archive, project: &mut Value) {
    match gx3sim_reader::tag_fbs::read(archive) {
        Ok(tags) if !tags.is_empty() => project["tag_fbs"] = json!(tags),
        Ok(_) => {}
        Err(error) => project["diagnostics"]
            .as_array_mut()
            .expect("project diagnostics")
            .push(json!(format!("タグFB設定の読取り: {error}"))),
    }
}

struct SlmpMonitor {
    address: SocketAddr,
    current: watch::Sender<Option<ScanIo>>,
    remote_control: bool,
}

struct OwnerOptions {
    checkpoint_destination: bool,
    slmp: Option<SlmpMonitor>,
}

fn run_owner(
    commands: Receiver<Message>,
    sender: SyncSender<Message>,
    projects: watch::Sender<Project>,
    updates: watch::Sender<View>,
    shutdown: watch::Receiver<bool>,
    runtime: tokio::runtime::Handle,
    options: OwnerOptions,
) {
    let OwnerOptions {
        checkpoint_destination,
        slmp,
    } = options;
    let mut session: Option<Box<Session>> = None;
    let mut known_layout = None;
    while !*shutdown.borrow() {
        let message = match &mut session {
            Some(session) => session.run(
                &commands,
                &updates,
                &shutdown,
                slmp.as_ref().map(|slmp| &slmp.current),
            ),
            None => commands.recv().ok(),
        };
        if *shutdown.borrow() {
            break;
        }
        match message {
            Some(Message::Select(selection)) => {
                let previous = updates.borrow().clone();
                let (Some(id), Some(generation)) = (
                    previous.project_id.unwrap_or(0).checked_add(1),
                    previous.generation.checked_add(1),
                ) else {
                    reject_selection(selection, "原本または実行世代の番号が上限に達しました");
                    continue;
                };
                let Selection {
                    name,
                    config,
                    workspace,
                    reply,
                } = *selection;
                session = None;
                let info = json!({"id": id, "name": name, "readiness": "loading", "diagnostics": [], "blocks": []});
                projects.send_replace(Project {
                    info: info.clone(),
                    original: None,
                    layout: None,
                    sheets: Arc::default(),
                });
                updates.send_replace(View::select(id, generation));
                if let Some(reply) = reply {
                    let _ = reply.send(Ok(info));
                }

                let sender = sender.clone();
                let layout = known_layout.clone();
                runtime.spawn_blocking(move || {
                    let path = config.path.clone();
                    let tree_path = config.options.tree_from.clone();
                    let (mut project, original, layout, circuits, session) = match prepare(config, &name, layout.as_ref()) {
                        Ok(prepared) => (prepared.project, prepared.original, prepared.layout, prepared.circuits, Some(Box::new(prepared.session))),
                        Err(message) => {
                            let mut project = json!({"name": name, "readiness": "unavailable", "diagnostics": [message], "blocks": []});
                            let mut original = None;
                            let circuits = inspect_failed(&path, tree_path.as_deref(), &mut project, &mut original);
                            (project, original, None, circuits, None)
                        }
                    };
                    project["id"] = json!(id);
                    project["has_original_info"] = json!(original.is_some());
                    project["checkpoint_destination"] = json!(checkpoint_destination);
                    drop(workspace);
                    let _ = sender.send(Message::Prepared(id, Project { info: project, original: original.map(Arc::new), layout, sheets: Arc::new(circuits.sheets) }, session));
                });
            }
            Some(Message::Prepared(id, mut project, next)) => {
                let view = updates.borrow().clone();
                if view.project_id != Some(id) {
                    continue;
                }
                if let Some(layout) = &project.layout {
                    known_layout = Some(layout.clone());
                }
                let diagnostic = project.info["diagnostics"][0].as_str().map(str::to_owned);
                if let Some(slmp) = &slmp {
                    slmp.current
                        .send_replace(next.as_ref().map(|session| session.io()));
                    if next.is_some() {
                        project.info["slmp_address"] = json!(slmp.address.to_string());
                        project.info["slmp_remote_control"] = json!(slmp.remote_control);
                    }
                }
                projects.send_replace(project);
                session = next;
                if let Some(session) = &mut session {
                    session.identify(&view);
                } else {
                    updates.send_replace(
                        view.unavailable(
                            diagnostic.unwrap_or_else(|| "原本を実行できません".into()),
                        ),
                    );
                }
            }
            Some(Message::Command(_, reply)) => {
                let _ = reply.send(Err(Box::new((
                    "原本の準備が完了していません".into(),
                    updates.borrow().clone(),
                ))));
            }
            Some(Message::SlmpControl(_, reply)) => {
                let _ = reply.send(Err(crate::slmp::REMOTE_STATE));
            }
            Some(Message::Observe(_, _, _, reply)) | Some(Message::History(_, reply)) | Some(Message::Scenario(_, reply))
            | Some(Message::DeviceMonitor(_, _, _, reply)) | Some(Message::Watch(_, _, _, reply)) => {
                let _ = reply.send(Err("原本の試走が可能になっていません".into()));
            }
            Some(Message::SaveCheckpoint(_, _, reply)) => {
                let _ = reply.send(Err("原本の準備が完了していません".into()));
            }
            Some(Message::RestoreCheckpoint(_, _, reply)) => {
                let _ = reply.send(Err("原本の準備が完了していません".into()));
            }
            Some(Message::Shutdown) | None => break,
        }
    }
}

#[derive(Clone)]
struct Host {
    authorities: Arc<[String]>,
    project: watch::Receiver<Project>,
    updates: watch::Receiver<View>,
    commands: SyncSender<Message>,
    shutdown: watch::Sender<bool>,
    assets: Option<PathBuf>,
    checkpoint_destination: Option<Arc<PathBuf>>,
    fixed_slmp_project: bool,
    uploads: Arc<Semaphore>,
    original_reads: Arc<Semaphore>,
}

fn accepts_origin(host: &Host, headers: &HeaderMap, mutation: bool) -> bool {
    accepts_known_host(&host.authorities, headers, mutation)
}

fn accepts_known_host(authorities: &[String], headers: &HeaderMap, mutation: bool) -> bool {
    let Some(authority) = headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .filter(|authority| authorities.iter().any(|known| known.eq_ignore_ascii_case(authority)))
    else {
        return false;
    };
    // HTTP clients drop the default port, so "name:80" and "name" are the same authority.
    let bare = authority.strip_suffix(":80").unwrap_or(authority);
    [format!("http://{bare}"), format!("http://{bare}:80")]
        .iter()
        .any(|origin| accepts_local_origin(authority, origin, headers, mutation))
}

/// `PORT` binds 127.0.0.1; `IP:PORT` binds that address. Host names are not resolved.
fn listen_address(value: &str) -> Option<SocketAddr> {
    match value.parse::<u16>() {
        Ok(port) => Some(SocketAddr::from((Ipv4Addr::LOCALHOST, port))),
        Err(_) => value.parse().ok(),
    }
}

/// Host headers the REST API accepts. Requests must name the bound address, or a
/// loopback name when bound to every interface, or a name given with --allow-host.
fn accepted_authorities(bound: SocketAddr, allowed_hosts: &[String]) -> Vec<String> {
    let port = bound.port();
    let mut names = vec![bound.to_string()];
    if bound.ip().is_unspecified() || bound.ip().is_loopback() {
        names.extend([format!("127.0.0.1:{port}"), format!("localhost:{port}")]);
    }
    names.extend(allowed_hosts.iter().map(|name| format!("{name}:{port}")));
    if port == 80 {
        let bare: Vec<_> = names.iter().filter_map(|name| name.strip_suffix(":80").map(str::to_owned)).collect();
        names.extend(bare);
    }
    names.dedup();
    names
}

fn accepts_local_origin(
    expected_authority: &str,
    expected_origin: &str,
    headers: &HeaderMap,
    mutation: bool,
) -> bool {
    let authority = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    let origin = headers.get(header::ORIGIN);
    authority == Some(expected_authority)
        && if mutation || origin.is_some() {
            origin.and_then(|h| h.to_str().ok()) == Some(expected_origin)
        } else {
            true
        }
}

fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"error": message}))).into_response()
}

async fn project(State(host): State<Host>) -> Json<Value> {
    Json(host.project.borrow().info.clone())
}

async fn project_by_id(State(host): State<Host>, RoutePath(id): RoutePath<u64>) -> Response {
    let project = host.project.borrow();
    if project.info["id"].as_u64() == Some(id) {
        Json(project.info.clone()).into_response()
    } else {
        error(StatusCode::NOT_FOUND, "選択中の原本が変わりました")
    }
}

async fn original_section(
    State(host): State<Host>,
    RoutePath((id, section)): RoutePath<(u64, String)>,
) -> Response {
    original_page(host, id, section, OriginalPage::default()).await
}

#[derive(Default, serde::Deserialize)]
#[serde(default)]
struct OriginalPage {
    offset: usize,
    filter: String,
}

async fn search_original_section(
    State(host): State<Host>,
    RoutePath((id, section)): RoutePath<(u64, String)>,
    Json(page): Json<OriginalPage>,
) -> Response {
    original_page(host, id, section, page).await
}

async fn original_page(host: Host, id: u64, section: String, page: OriginalPage) -> Response {
    if page.filter.len() > 256 {
        return error(StatusCode::BAD_REQUEST, "絞り込みはUTF-8で256バイト以内にしてください");
    }
    let original = {
        let project = host.project.borrow();
        if project.info["id"].as_u64() != Some(id) {
            return error(StatusCode::NOT_FOUND, "選択中の原本が変わりました");
        }
        project.original.clone()
    };
    let Some(original) = original.filter(|original| original.contains(&section)) else {
        return error(StatusCode::NOT_FOUND, "指定した原本情報を取得できません");
    };
    let Ok(slot) = host.original_reads.clone().try_acquire_owned() else {
        return error(StatusCode::TOO_MANY_REQUESTS, "原本情報を検索中です。再試行してください");
    };
    let task = tokio::task::spawn_blocking(move || {
        let _slot = slot;
        original.page(&section, page.offset, &page.filter)
    }).await;
    if host.project.borrow().info["id"].as_u64() != Some(id) {
        return error(StatusCode::NOT_FOUND, "選択中の原本が変わりました");
    }
    match task {
        Ok(value) => Json(value).into_response(),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "原本情報の検索に失敗しました"),
    }
}

async fn open_project(State(host): State<Host>, form: Multipart) -> Response {
    if host.fixed_slmp_project {
        return error(
            StatusCode::CONFLICT,
            "SLMP試走の原本を切り替えるにはホストを再起動してください",
        );
    }
    let Ok(slot) = host.uploads.clone().try_acquire_owned() else {
        return error(
            StatusCode::TOO_MANY_REQUESTS,
            "先に受け付けた原本を読み込み中です",
        );
    };
    let directory = match tempfile::Builder::new().prefix("gx3-monitor-").tempdir() {
        Ok(directory) => directory,
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                &format!("一時領域を作成できません: {e}"),
            )
        }
    };
    let mut shutdown = host.shutdown.subscribe();
    let received = tokio::select! {
        result = upload::receive(form, directory.path()) => result,
        _ = shutdown.wait_for(|stopping| *stopping) => {
            return error(StatusCode::SERVICE_UNAVAILABLE, "アプリを終了しています");
        }
    };
    let upload = match received {
        Ok(upload) => upload,
        Err((status, message)) => return error(status, &message),
    };
    let mut config = Config {
        path: upload.project,
        demo_fan_delay_ms: None,
        demo_fan_analog: false,
        fan_model: upload.fan_model,
        valve_model: upload.valve_model,
        options: Options {
            tree_from: upload.tree,
            ..Options::default()
        },
        points: vec![],
        manual: vec![],
        layout: None,
        assets: None,
        state_file: None,
        resume: None,
        timing: false,
        end_digests: false,
        slmp_port: None,
        slmp_writes: Vec::new(),
        slmp_label_writes: Vec::new(),
        slmp_remote_control: false,
        slmp_reply_after_end: false,
        loopback_socket: None,
        listen: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        allowed_hosts: Vec::new(),
    };
    if let Some(ms) = upload.scan_ms {
        config.options.scan_ms = ms;
    }
    if let Some(initial) = upload.initial {
        config.options.initial = initial;
    }
    for point in upload.watch {
        if let Err(message) = Config::add_watch(&mut config.points, &point, false) {
            return error(StatusCode::BAD_REQUEST, &message);
        }
    }
    for point in upload.manual {
        if let Err(message) = Config::add_watch(&mut config.manual, &point, true) {
            return error(StatusCode::BAD_REQUEST, &message);
        }
    }
    let (send, receive) = oneshot::channel();
    if *host.shutdown.borrow()
        || host
            .commands
            .try_send(Message::Select(Box::new(Selection {
                name: upload.name,
                config,
                workspace: Some((directory, slot)),
                reply: Some(send),
            })))
            .is_err()
    {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "原本の選択を受け付けられません",
        );
    }
    match receive.await {
        Ok(Ok(info)) => (StatusCode::ACCEPTED, Json(info)).into_response(),
        Ok(Err(message)) => error(StatusCode::CONFLICT, message),
        Err(_) => error(
            StatusCode::SERVICE_UNAVAILABLE,
            "原本の選択を受け付けられません",
        ),
    }
}

async fn layout(State(host): State<Host>) -> Response {
    layout_response(host.project.borrow().layout.clone())
}

async fn layout_by_id(State(host): State<Host>, RoutePath(id): RoutePath<u64>) -> Response {
    let project = host.project.borrow();
    if project.info["id"].as_u64() != Some(id) {
        return error(StatusCode::NOT_FOUND, "選択中の原本が変わりました");
    }
    layout_response(project.layout.clone())
}

async fn sheet(
    State(host): State<Host>,
    RoutePath((id, sheet_id)): RoutePath<(u64, String)>,
) -> Response {
    let current = host.project.borrow();
    if current.info["id"].as_u64() != Some(id) {
        return error(StatusCode::NOT_FOUND, "選択中の原本が変わりました");
    }
    match current.sheets.get(&sheet_id) {
        Some(drawing) => Json(drawing.clone()).into_response(),
        None => error(StatusCode::NOT_FOUND, "選択したシートを取得できません"),
    }
}

async fn sheet_values(
    State(host): State<Host>,
    RoutePath((id, sheet_id)): RoutePath<(u64, String)>,
) -> Response {
    let points = {
        let current = host.project.borrow();
        if current.info["id"].as_u64() != Some(id) {
            return error(StatusCode::NOT_FOUND, "選択中の原本が変わりました");
        }
        let Some(drawing) = current.sheets.get(&sheet_id) else {
            return error(StatusCode::NOT_FOUND, "選択したシートを取得できません");
        };
        drawing["devices"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .take(circuits::SHEET_WATCH_LIMIT)
            .filter_map(|name| Point::parse(name).ok())
            .collect()
    };
    let (send, receive) = oneshot::channel();
    if host
        .commands
        .try_send(Message::Observe(id, sheet_id, points, send))
        .is_err()
    {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "確定値の取得要求が混み合っています",
        );
    }
    match receive.await {
        Ok(Ok(values)) => Json(values).into_response(),
        Ok(Err(message)) => error(StatusCode::CONFLICT, &message),
        Err(_) => error(StatusCode::SERVICE_UNAVAILABLE, "試走を終了しました"),
    }
}

async fn device_values(
    State(host): State<Host>,
    RoutePath((id, generation, first, count, format)): RoutePath<(u64, u64, String, usize, String)>,
) -> Response {
    let range = match device_monitor::Range::parse(&first, count, &format) {
        Ok(range) => range,
        Err(message) => return error(StatusCode::BAD_REQUEST, &message),
    };
    let (send, receive) = oneshot::channel();
    if host.commands.try_send(Message::DeviceMonitor(id, generation, range, send)).is_err() {
        return error(StatusCode::SERVICE_UNAVAILABLE, "監視要求が混み合っています");
    }
    match receive.await {
        Ok(Ok(values)) => Json(values).into_response(),
        Ok(Err(message)) => error(StatusCode::CONFLICT, &message),
        Err(_) => error(StatusCode::SERVICE_UNAVAILABLE, "試走を終了しました"),
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct WatchItem {
    name: String,
    kind: String,
}

async fn watch_values(
    State(host): State<Host>,
    RoutePath((id, generation)): RoutePath<(u64, u64)>,
    Json(rows): Json<Vec<WatchItem>>,
) -> Response {
    if !(1..=128).contains(&rows.len()) || rows.iter().any(|row| row.name.is_empty() || row.name.len() > 256) {
        return error(StatusCode::BAD_REQUEST, "ウォッチ項目は1〜128件、名前は256バイトまでです");
    }
    let (send, receive) = oneshot::channel();
    if host.commands.try_send(Message::Watch(id, generation, rows, send)).is_err() {
        return error(StatusCode::SERVICE_UNAVAILABLE, "確定値の取得要求が混み合っています");
    }
    match receive.await {
        Ok(Ok(values)) => Json(values).into_response(),
        Ok(Err(message)) => error(StatusCode::CONFLICT, &message),
        Err(_) => error(StatusCode::SERVICE_UNAVAILABLE, "試走を終了しました"),
    }
}

fn layout_response(layout: Option<Value>) -> Response {
    match layout {
        Some(layout) => Json(layout).into_response(),
        None => error(
            StatusCode::NOT_FOUND,
            "原本の回路レイアウトは登録されていません",
        ),
    }
}

async fn current(State(host): State<Host>) -> Json<View> {
    Json(host.updates.borrow().clone())
}

async fn command(State(host): State<Host>, Json(command): Json<Command>) -> Response {
    if !host.updates.borrow().is_available() || *host.shutdown.borrow() {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "現在は試走操作を受け付けていません",
        );
    }
    let (send, receive) = oneshot::channel();
    if let Err(error_value) = host.commands.try_send(Message::Command(command, send)) {
        let message = match error_value {
            TrySendError::Full(_) => "操作が混み合っています",
            TrySendError::Disconnected(_) => "試走を開始できません",
        };
        return error(StatusCode::SERVICE_UNAVAILABLE, message);
    }
    match receive.await {
        Ok(Ok(result)) => Json(result).into_response(),
        Ok(Err(failure)) => {
            let (message, run) = *failure;
            (
                StatusCode::CONFLICT,
                Json(json!({"error": message, "run": run})),
            )
                .into_response()
        }
        Err(_) => error(StatusCode::SERVICE_UNAVAILABLE, "試走を開始できません"),
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ScenarioGeneration {
    generation: u64,
}

async fn get_scenario(State(host): State<Host>) -> Response {
    scenario_request(host, scenario::Operation::Get).await
}

async fn load_scenario(State(host): State<Host>, Json(request): Json<scenario::Request>) -> Response {
    scenario_request(host, scenario::Operation::Load(request)).await
}

async fn clear_scenario(State(host): State<Host>, Json(request): Json<ScenarioGeneration>) -> Response {
    scenario_request(host, scenario::Operation::Clear(request.generation)).await
}

async fn scenario_request(host: Host, operation: scenario::Operation) -> Response {
    if !host.updates.borrow().is_available() || *host.shutdown.borrow() {
        return error(StatusCode::SERVICE_UNAVAILABLE, "現在は試走操作を受け付けていません");
    }
    let (send, receive) = oneshot::channel();
    if let Err(error_value) = host.commands.try_send(Message::Scenario(operation, send)) {
        let message = match error_value {
            TrySendError::Full(_) => "操作が混み合っています",
            TrySendError::Disconnected(_) => "試走を開始できません",
        };
        return error(StatusCode::SERVICE_UNAVAILABLE, message);
    }
    match receive.await {
        Ok(Ok(report)) => Json(report).into_response(),
        Ok(Err(message)) => error(StatusCode::CONFLICT, &message),
        Err(_) => error(StatusCode::SERVICE_UNAVAILABLE, "試走を開始できません"),
    }
}

async fn events(State(host): State<Host>) -> impl IntoResponse {
    let stop = WatchStream::new(host.shutdown.subscribe());
    let values = WatchStream::new(host.updates);
    // Closing the sender's stream lets HTTP graceful shutdown reap browsers.
    let stream = values.map(|value| {
        let event = Event::default().event("run").json_data(&value);
        Ok::<_, Infallible>(event.unwrap_or_else(|_| {
            Event::default()
                .event("diagnostic")
                .data("frame_unavailable")
        }))
    });
    Sse::new(EndStream { stream, stop }).keep_alive(KeepAlive::default())
}

struct EndStream<S> {
    stream: S,
    stop: WatchStream<bool>,
}

impl<S: tokio_stream::Stream + Unpin> tokio_stream::Stream for EndStream<S> {
    type Item = S::Item;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        ctx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        use std::{pin::Pin, task::Poll};
        loop {
            match Pin::new(&mut self.stop).poll_next(ctx) {
                Poll::Ready(None | Some(true)) => return Poll::Ready(None),
                Poll::Ready(Some(false)) => {}
                Poll::Pending => return Pin::new(&mut self.stream).poll_next(ctx),
            }
        }
    }
}

async fn request_shutdown(State(host): State<Host>) -> StatusCode {
    host.shutdown.send_replace(true);
    StatusCode::NO_CONTENT
}

async fn serve_http(
    listener: tokio::net::TcpListener,
    app: Router,
    stop: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let (started, draining) = oneshot::channel();
    let server = axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            stop.await;
            let _ = started.send(());
        })
        .into_future();
    tokio::pin!(server);
    tokio::select! {
        result = &mut server => result,
        Ok(()) = draining => {
            // A backpressured connection may never poll its response body again.
            // The host joins the PLC owner, then dropping its runtime closes those sockets.
            tokio::time::timeout(HTTP_DRAIN_TIMEOUT, server).await.unwrap_or(Ok(()))
        }
    }
}

async fn index(State(host): State<Host>) -> Response {
    file(host.assets.as_deref(), "index.html").await
}

async fn assets(State(host): State<Host>, RoutePath(path): RoutePath<String>) -> Response {
    file(host.assets.as_deref(), &format!("assets/{path}")).await
}

async fn file(root: Option<&Path>, name: &str) -> Response {
    let Some(root) = root else {
        return error(
            StatusCode::NOT_FOUND,
            "ブラウザ画面には --assets とビルド済みディレクトリを指定してください",
        );
    };
    let path = root.join(name);
    let root = root.to_owned();
    let read = tokio::task::spawn_blocking(move || {
        let path = path.canonicalize().ok().filter(|p| p.starts_with(root))?;
        let mime = match path.extension().and_then(|ext| ext.to_str()) {
            Some("html") => "text/html; charset=utf-8",
            Some("js") => "text/javascript; charset=utf-8",
            Some("css") => "text/css; charset=utf-8",
            Some("svg") => "image/svg+xml",
            Some("woff2") => "font/woff2",
            _ => return None,
        };
        std::fs::read(path).ok().map(|body| (mime, body))
    })
    .await;
    match read {
        Ok(Some((mime, body))) => (
            [
                (header::CONTENT_TYPE, mime),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            ],
            body,
        )
            .into_response(),
        _ => error(StatusCode::NOT_FOUND, "画面のファイルがありません"),
    }
}

/// Each `--slmp-label-write` entry must name an external-access label of the project,
/// or a structure or array element above one.
fn slmp_label_writes(path: &Path, names: &[String]) -> Result<Vec<String>, String> {
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let leaves = crate::project_input::external_labels(path, None)
        .map_err(|error| format!("--slmp-label-write のラベルを原本から読めません: {error}"))?;
    for name in names {
        if !leaves.iter().any(|(leaf, _, _)| crate::slmp::label_covers(name, &leaf.to_ascii_uppercase())) {
            return Err(format!(
                "--slmp-label-write のラベルが原本にないか、外部機器からのアクセスが許可されていません: {name}"
            ));
        }
    }
    Ok(names.to_vec())
}

#[tokio::main]
async fn serve(config: Config, attached: bool) -> Result<(), String> {
    let listener = tokio::net::TcpListener::bind(config.listen)
        .await
        .map_err(|e| format!("REST {}: {e}", config.listen))?;
    let bound = listener.local_addr().map_err(|e| e.to_string())?;
    let authorities: Arc<[String]> = accepted_authorities(bound, &config.allowed_hosts).into();
    // The printed URL must be reachable from this machine, so an unspecified address becomes loopback.
    let origin = if bound.ip().is_unspecified() {
        format!("http://127.0.0.1:{}", bound.port())
    } else {
        format!("http://{bound}")
    };
    let exposed = |ip: IpAddr| !ip.is_loopback();
    if exposed(bound.ip()) || config.slmp_port.is_some_and(|address| exposed(address.ip())) {
        eprintln!("注意: REST・SLMPには認証がありません。信頼できるネットワークの中だけで使ってください。");
    }
    let asset_root = config.assets.clone();
    let (commands, receive) = mpsc::sync_channel(32);
    let slmp = config
        .slmp_port
        .map(|address| -> Result<SlmpMonitor, String> {
            let listener = TcpListener::bind(address)
                .map_err(|e| format!("監視用SLMP: {e}"))?;
            let address = listener.local_addr().map_err(|e| e.to_string())?;
            let label_writes = slmp_label_writes(&config.path, &config.slmp_label_writes)?;
            let (current, io) = watch::channel(None);
            let allowed = config
                .slmp_writes
                .iter()
                .map(|point| point.range.clone())
                .collect();
            let control = config.slmp_remote_control.then(|| {
                let commands = commands.clone();
                move |operation| {
                    let (reply, result) = mpsc::channel();
                    commands
                        .try_send(Message::SlmpControl(operation, reply))
                        .map_err(|_| crate::slmp::REMOTE_STATE)?;
                    result.recv().unwrap_or(Err(crate::slmp::REMOTE_STATE))
                }
            });
            crate::slmp::serve_monitor(listener, io, allowed, label_writes, control, config.slmp_reply_after_end)
                .map_err(|e| e.to_string())?;
            Ok(SlmpMonitor { address, current, remote_control: config.slmp_remote_control })
        })
        .transpose()?;
    let fixed_slmp_project = slmp.is_some();
    let (shutdown, mut stop) = watch::channel(false);
    let thread_shutdown = shutdown.subscribe();
    let (updates, run) = watch::channel(View::idle());
    let (project_updates, project_rx) = watch::channel(Project {
        info: json!({"id": null, "name": "", "readiness": "idle", "diagnostics": [], "blocks": []}),
        original: None,
        layout: None,
        sheets: Arc::default(),
    });
    let checkpoint_path = config.state_file.clone().map(Arc::new);
    let checkpoint_destination = checkpoint_path.is_some();
    let sender = commands.clone();
    let runtime = tokio::runtime::Handle::current();
    let engine = std::thread::spawn(move || {
        run_owner(
            receive,
            sender,
            project_updates,
            updates,
            thread_shutdown,
            runtime,
            OwnerOptions {
                checkpoint_destination,
                slmp,
            },
        );
    });
    if !config.path.as_os_str().is_empty() {
        let name = config
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let name = if config.demo_fan_delay_ms.is_some() {
            demo_fan::NAME.into()
        } else {
            name
        };
        commands
            .try_send(Message::Select(Box::new(Selection {
                name,
                config,
                workspace: None,
                reply: None,
            })))
            .map_err(|_| "試走スレッドを起動できません")?;
    }
    let host = Host {
        authorities,
        project: project_rx,
        updates: run,
        commands: commands.clone(),
        shutdown: shutdown.clone(),
        assets: asset_root,
        checkpoint_destination: checkpoint_path,
        fixed_slmp_project,
        uploads: Arc::new(Semaphore::new(2)),
        original_reads: Arc::new(Semaphore::new(2)),
    };
    let local = host.clone();
    let app = Router::new()
        .route("/", get(index))
        .route("/assets/{*path}", get(assets))
        .merge(crate::st_fb_transfer::api::routes(crate::st_fb_transfer::Service::new(
            crate::st_fb_transfer::Service::default_root(),
        )))
        .route(
            "/api/v1/projects",
            post(open_project).layer(DefaultBodyLimit::max(257 * 1024 * 1024)),
        )
        .route("/api/v1/projects/current", get(project))
        .route("/api/v1/projects/current/layout", get(layout))
        .route("/api/v1/projects/{id}", get(project_by_id))
        .route("/api/v1/projects/{id}/original/{section}", get(original_section).post(search_original_section))
        .route("/api/v1/projects/{id}/layout", get(layout_by_id))
        .route("/api/v1/projects/{id}/sheets/{sheet_id}", get(sheet))
        .route(
            "/api/v1/projects/{id}/sheets/{sheet_id}/values",
            get(sheet_values),
        )
        .route("/api/v1/runs/1", get(current))
        .route("/api/v1/projects/{id}/devices/{generation}/{first}/{count}/{format}", get(device_values))
        .route("/api/v1/projects/{id}/watch/{generation}", post(watch_values))
        .route("/api/v1/runs/1/history", get(history::index))
        .route("/api/v1/runs/1/history/{cursor}", get(history::detail))
        .route("/api/v1/runs/1/commands", post(command))
        .route(
            "/api/v1/runs/1/scenario",
            get(get_scenario)
                .put(load_scenario)
                .delete(clear_scenario)
                .layer(DefaultBodyLimit::max(scenario::BODY_LIMIT)),
        )
        .route("/api/v1/runs/1/events", get(events))
        .route(
            "/api/v1/runs/1/checkpoint",
            post(checkpoint::save)
                .put(checkpoint::restore)
                .layer(DefaultBodyLimit::max(checkpoint::FILE_LIMIT)),
        )
        .route("/api/v1/shutdown", post(request_shutdown))
        .layer(DefaultBodyLimit::max(64 * 1024))
        .layer(axum::middleware::from_fn(
            move |req: axum::extract::Request, next: axum::middleware::Next| {
                let local = local.clone();
                async move {
                    let mutation = *req.method() != axum::http::Method::GET
                        && *req.method() != axum::http::Method::HEAD;
                    if !accepts_origin(&local, req.headers(), mutation) {
                        return error(
                            StatusCode::FORBIDDEN,
                            "同じローカルの画面から操作してください",
                        );
                    }
                    next.run(req).await
                }
            },
        ))
        .with_state(host);
    println!("SCAN-monitor {origin}");
    let server = serve_http(listener, app, async move {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => (),
            _ = stop.wait_for(|stop| *stop) => (),
            _ = parent_closed(attached) => (),
        }
        shutdown.send_replace(true);
        let _ = commands.try_send(Message::Shutdown);
    })
    .await;
    let joined = tokio::task::spawn_blocking(move || engine.join())
        .await
        .map_err(|e| e.to_string())?;
    joined.map_err(|_| String::from("試走スレッドが異常終了しました"))?;
    server.map_err(|e| e.to_string())
}

async fn parent_closed(attached: bool) {
    if !attached {
        std::future::pending::<()>().await;
        return;
    }
    let (closed, waiting) = oneshot::channel();
    // Tokio must remain able to exit on API shutdown while stdin is open.
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
        let _ = closed.send(());
    });
    let _ = waiting.await;
}

pub(crate) fn run(mut args: impl Iterator<Item = OsString>) -> Result<(), String> {
    let path = args.next().ok_or(USAGE)?;
    if path == "--multi" {
        return multi_host::run(args);
    }
    if path == "--help" || path == "-h" {
        println!("{USAGE}\n{EQUIPMENT_USAGE}\n{ETHERNET_USAGE}");
        return Ok(());
    }
    let attached = path == "--open-attached";
    let path = if path == "--open" || attached {
        PathBuf::new()
    } else {
        PathBuf::from(path)
    };
    serve(Config::parse(path, args)?, attached)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_fan_only_exposes_the_selected_command_points_to_slmp() {
        let points = [Point::parse("X0").unwrap(), Point::parse("D100:E").unwrap()];
        let demo = demo_fan::prepare(400, None, true, &points).unwrap();
        assert!(demo.project["equipment_fan"]["control"].is_null());
        assert!(!demo.session.sample_controls);
        let overlap = [Point::parse("D101").unwrap()];
        assert!(demo_fan::prepare(400, None, true, &overlap).is_err());
        let feedback = [Point::parse("X1").unwrap()];
        assert!(demo_fan::prepare(400, None, true, &feedback).is_err());
        assert!(demo_fan::prepare(400, None, false, &points).is_err());
    }

    #[test]
    fn start_inputs_and_slmp_writes_must_have_disjoint_cells() {
        let parse = |manual: &str, slmp: &str| {
            Config::parse(
                PathBuf::from("trial.gx3"),
                [
                    "--manual-input",
                    manual,
                    "--slmp",
                    "0",
                    "--slmp-write",
                    slmp,
                ]
                .into_iter()
                .map(OsString::from),
            )
        };
        assert!(parse("X4F", "X58").is_ok());
        assert!(parse("B1718", "B1719").is_ok());
        assert!(parse("B1718", "B01718").err().unwrap().contains("重複"));
        assert!(parse("X4F", "X04f").err().unwrap().contains("重複"));
        assert!(parse("D10:E", "D11").err().unwrap().contains("重複"));
        assert!(parse("ZR8331", "ZR8344:E").is_ok());
        assert!(parse("ZR8344:E", "ZR8345").err().unwrap().contains("重複"));
    }

    #[test]
    fn listen_addresses_default_to_loopback_and_accept_only_known_hosts() {
        assert_eq!(listen_address("5000"), Some(SocketAddr::from((Ipv4Addr::LOCALHOST, 5000))));
        assert_eq!(listen_address("0.0.0.0:8080"), "0.0.0.0:8080".parse().ok());
        assert_eq!(listen_address("[::]:8080"), "[::]:8080".parse().ok());
        assert_eq!(listen_address("gx3sim:8080"), None);

        let headers = |host: &str, origin: Option<&str>| {
            let mut headers = HeaderMap::new();
            headers.insert(header::HOST, host.parse().unwrap());
            if let Some(origin) = origin {
                headers.insert(header::ORIGIN, origin.parse().unwrap());
            }
            headers
        };
        let loopback = accepted_authorities("127.0.0.1:8080".parse().unwrap(), &[]);
        assert!(accepts_known_host(&loopback, &headers("127.0.0.1:8080", None), false));
        assert!(accepts_known_host(&loopback, &headers("localhost:8080", Some("http://localhost:8080")), true));
        assert!(!accepts_known_host(&loopback, &headers("evil.example:8080", None), false));

        let all = accepted_authorities("0.0.0.0:8080".parse().unwrap(), &["gx3sim".into()]);
        assert!(accepts_known_host(&all, &headers("127.0.0.1:8080", None), false));
        assert!(accepts_known_host(&all, &headers("GX3SIM:8080", Some("http://GX3SIM:8080")), true));
        // A browser on another site must not drive the host, even with a known Host header.
        assert!(!accepts_known_host(&all, &headers("gx3sim:8080", Some("http://evil.example")), true));
        assert!(!accepts_known_host(&all, &headers("gx3sim:8080", None), true));
        assert!(!accepts_known_host(&all, &headers("gx3sim:9090", None), false));

        // Port 80 may be left out of Host and Origin.
        let web = accepted_authorities("0.0.0.0:80".parse().unwrap(), &["gx3sim".into()]);
        assert!(accepts_known_host(&web, &headers("gx3sim", Some("http://gx3sim")), true));
        assert!(accepts_known_host(&web, &headers("gx3sim:80", Some("http://gx3sim")), true));
        assert!(accepts_known_host(&web, &headers("127.0.0.1", None), false));
        assert!(!accepts_known_host(&web, &headers("gx3sim", Some("http://gx3sim:8080")), true));
        assert!(!accepts_known_host(&all, &headers("gx3sim", None), false));

        let parse = |args: &[&str]| Config::parse(PathBuf::from("trial.gx3"), args.iter().map(OsString::from));
        assert!(parse(&["--allow-host", "gx3sim:8080"]).err().unwrap().contains("ホスト名だけ"));
        let config = parse(&["--listen", "0.0.0.0:0", "--slmp", "0.0.0.0:5000", "--allow-host", "Sim-1"]).unwrap();
        assert_eq!(config.listen, "0.0.0.0:0".parse().unwrap());
        assert_eq!(config.slmp_port, "0.0.0.0:5000".parse().ok());
        assert_eq!(config.allowed_hosts, ["sim-1"]);
    }

    #[test]
    fn slmp_may_write_the_clock_set_data_and_relays() {
        let parse = |args: &[&str]| Config::parse(PathBuf::from("trial.gx3"), args.iter().map(OsString::from));
        assert!(parse(&["--slmp", "0", "--slmp-write", "SD210-SD216", "--slmp-write", "SM210", "--slmp-write", "SM213"]).is_ok());
        for bad in ["SD209-SD216", "SD210-SD217", "SD0", "SM211", "SM400", "SM210-SM213"] {
            assert!(parse(&["--slmp", "0", "--slmp-write", bad]).is_err(), "{bad}");
        }
        assert!(parse(&["--manual-input", "SD210"]).is_err(), "the clock set data is written over SLMP only");
        assert!(parse(&["--manual-input", "SW0B0", "--slmp", "0", "--slmp-write", "SW0B1"]).is_ok());
        assert!(parse(&["--manual-input", "SB49", "--manual-input", "SM1", "--manual-input", "SM52"]).is_ok());
        for driven in ["SM210", "SM213", "SM400", "SM402", "SM413"] {
            assert!(parse(&["--manual-input", driven]).is_err(), "{driven}");
        }
        let config = parse(&["--slmp", "0", "--slmp-label-write", "store[0]", "--slmp-label-write", "WVAL"]).unwrap();
        assert_eq!(config.slmp_label_writes, ["STORE[0]", "WVAL"]);
        assert!(parse(&["--slmp-label-write", "WVAL"]).is_err(), "label writes need --slmp");
        assert!(parse(&["--slmp", "0", "--slmp-label-write", "WVAL", "--slmp-label-write", "wval"]).is_err());
    }

    #[test]
    fn a_run_takes_up_to_4096_inputs() {
        let parse = |count: usize| {
            let args = (0..count).flat_map(|n| ["--manual-input".to_owned(), format!("D{n}")]);
            Config::parse(PathBuf::from("trial.gx3"), args.map(OsString::from))
        };
        assert_eq!(parse(4096).unwrap().manual.len(), 4096);
        assert!(parse(4097).err().unwrap().contains("上限"));

        // Each SLMP range is one permission: 4096 ranges of two words are 8192 words.
        let ranges = |count: usize| {
            let args = (0..count).flat_map(|n| ["--slmp-write".to_owned(), format!("ZR{}-ZR{}", n * 2, n * 2 + 1)]);
            let args = ["--slmp".to_owned(), "0".to_owned()].into_iter().chain(args);
            Config::parse(PathBuf::from("trial.gx3"), args.map(OsString::from))
        };
        assert_eq!(ranges(4096).unwrap().slmp_writes.len(), 4096);
        assert!(ranges(4097).err().unwrap().contains("上限"));
    }

    #[test]
    fn slmp_write_spans_cover_contiguous_words() {
        let parse = |args: &[&str]| Config::parse(PathBuf::from("trial.gx3"), args.iter().map(OsString::from));
        let config = parse(&["--slmp", "0", "--slmp-write", "zr0-ZR10239", "--slmp-write", "D100"]).unwrap();
        let span = &config.slmp_writes[0];
        assert_eq!((span.name.as_str(), span.range.area.as_str(), span.range.start, span.range.points),
            ("ZR0-ZR10239", "ZR", 0, 10240));
        assert_eq!(span.range.unit, gx3sim_engine::scan_boundary::AccessUnit::Word);
        for bad in ["M0-M15", "D0-W5", "ZR10-ZR9", "ZR0-", "ZR0-ZR1048576"] {
            assert!(parse(&["--slmp", "0", "--slmp-write", bad]).is_err(), "{bad}");
        }
        assert!(parse(&["--slmp", "0", "--slmp-write", "ZR0-ZR1048575"]).is_ok());
        let overlap = parse(&["--manual-input", "ZR5", "--slmp", "0", "--slmp-write", "ZR0-ZR9"]);
        assert!(overlap.err().unwrap().contains("重複"));
    }

    #[test]
    fn timed_inputs_allow_read_only_slmp() {
        let parse = |writable| {
            let mut args = vec!["--set-at", "0.8:D100:E=-45", "--slmp", "0"];
            if writable {
                args.extend(["--slmp-write", "D100:E"]);
            }
            Config::parse(
                PathBuf::from("trial.gx3"),
                args.into_iter().map(OsString::from),
            )
        };
        assert!(parse(false).is_ok());
        assert!(parse(true).err().unwrap().contains("読取り専用"));
    }

    #[cfg(gx3sim_private_regressions)]
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../private-regressions/gx3sim/monitor-1.rs"));
}
