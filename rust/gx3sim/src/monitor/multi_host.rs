//! Local monitor for a native multi-station CC-Link IE run.
use super::{
    accepts_local_origin, checkpoint, device_monitor, error, file, multi_circuits,
    multi_session::{MultiBookmark, MultiSession, StepTiming, TraceSnapshot},
    parent_closed, serve_http, upload, EndStream,
};
use crate::{multi, project_input};
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Multipart, Path as RoutePath, Request, State};
use axum::http::{header, Method, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use gx3sim_engine::{multi::MultiPlc, Engine};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::ffi::OsString;
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::{mpsc, Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::{oneshot, watch, Semaphore};
use tokio_stream::{wrappers::WatchStream, StreamExt};

#[derive(Serialize)]
struct InputTrace {
    station: String,
    input: String,
    output: String,
}

const USAGE: &str = "使い方: gx3sim --monitor --multi 局1.gx3 [局1の試走設定] 局2.gx3 [局2の試走設定] [--cycle-ms 周期] [--until-ms 終了時刻] [--watch 局名:番地] [--trace-input 局名:入力=送信元番地] [--assets 配信ディレクトリ] [--state-file 保存先.gx3state] [--resume 保存済み.gx3state] [--scan-timing]\n       gx3sim --monitor --multi --open --assets 配信ディレクトリ [--state-file 保存先.gx3state]";
const STATE_MAGIC: &[u8] = b"GX3MS01\n";
const COMMAND_QUEUE: usize = 32;
const HISTORY_REQUESTS: usize = 4;

struct Config {
    native: Vec<OsString>,
    open: bool,
    assets: Option<PathBuf>,
    until: Option<Duration>,
    watches: BTreeMap<String, Vec<String>>,
    input_traces: Vec<InputTrace>,
    state_file: Option<PathBuf>,
    resume: Option<PathBuf>,
    timing: bool,
}

impl Config {
    fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Self, String> {
        let mut config = Self {
            native: vec![],
            open: false,
            assets: None,
            until: None,
            watches: BTreeMap::new(),
            input_traces: vec![],
            state_file: None,
            resume: None,
            timing: false,
        };
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("--open") => config.open = true,
                Some("--scan-timing") => config.timing = true,
                Some("--assets") => {
                    let path = args
                        .next()
                        .ok_or("--assets のディレクトリを指定してください")?;
                    config.assets = Some(
                        PathBuf::from(path)
                            .canonicalize()
                            .map_err(|e| e.to_string())?,
                    );
                }
                Some("--until-ms") => {
                    let period = project_input::argument("--until-ms", &mut args)?;
                    let ms = period
                        .parse::<f64>()
                        .map_err(|_| "--until-ms は正のミリ秒を指定してください")?;
                    config.until = Some(
                        Duration::try_from_secs_f64(ms / 1000.0)
                            .ok()
                            .filter(|d| !d.is_zero())
                            .ok_or("--until-ms は正のミリ秒を指定してください")?,
                    );
                }
                Some(flag @ ("--state-file" | "--resume")) => {
                    let path = args
                        .next()
                        .ok_or_else(|| format!("{flag} に状態ファイルを指定してください"))?;
                    let path = checkpoint::state_path(PathBuf::from(path))?;
                    if flag == "--state-file" {
                        config.state_file = Some(path);
                    } else {
                        config.resume = Some(path);
                    }
                }
                Some("--watch" | "--trace-input") => {
                    let flag = arg.to_str().unwrap();
                    let spec = project_input::argument(flag, &mut args)?;
                    let (station, point) = spec
                        .split_once(':')
                        .filter(|(station, point)| !station.is_empty() && !point.is_empty())
                        .ok_or_else(|| format!("{flag} は 局名:番地 の形式で指定してください"))?;
                    let watch = if flag == "--trace-input" {
                        let (input, output) = point
                            .split_once('=')
                            .filter(|(input, output)| !input.is_empty() && !output.is_empty())
                            .ok_or(
                                "--trace-input は 局名:入力=送信元番地 の形式で指定してください",
                            )?;
                        config.input_traces.push(InputTrace {
                            station: station.into(),
                            input: input.to_ascii_uppercase(),
                            output: output.to_ascii_uppercase(),
                        });
                        input
                    } else {
                        point
                    };
                    let points = config.watches.entry(station.to_owned()).or_default();
                    if !points.iter().any(|point| point.eq_ignore_ascii_case(watch)) {
                        points.push(watch.to_ascii_uppercase());
                    }
                }
                _ => config.native.push(arg),
            }
        }
        if config.open
            && (!config.native.is_empty() || config.resume.is_some() || !config.watches.is_empty())
        {
            return Err(
                "--multi --open は起動時の原本、監視点、状態再開と同時に指定できません".into(),
            );
        }
        Ok(config)
    }
}

#[derive(Clone)]
struct Host {
    view: watch::Receiver<Arc<Value>>,
    history: watch::Receiver<Arc<HistoryFrame>>,
    history_requests: Arc<Semaphore>,
    uploads: Arc<Semaphore>,
    circuits: watch::Receiver<Option<Arc<multi_circuits::Catalog>>>,
    circuit_requests: Arc<Semaphore>,
    commands: mpsc::SyncSender<Message>,
    stop: watch::Sender<bool>,
    assets: Option<Arc<PathBuf>>,
}

#[derive(Default)]
struct HistoryFrame {
    snapshot: TraceSnapshot,
    bytes: OnceLock<Result<Bytes, serde_json::Error>>,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Action {
    Step,
    Run,
    Pause,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Command {
    action: Action,
    expected_cursor: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveRequest {
    expected_cursor: u64,
    #[serde(default)]
    save_and_exit: bool,
}

type Profile = Vec<(String, [u8; 32])>;
type Prepared = (MultiSession, Profile, Vec<String>, multi_circuits::Catalog);
type SetupReply = oneshot::Sender<Result<(), &'static str>>;

struct Staged {
    prepared: Prepared,
    projects: Vec<Value>,
}

#[derive(Deserialize)]
struct Activate {
    preview_id: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Bookmark {
    profile: Profile,
    session: MultiBookmark,
}

enum Message {
    Stage(Box<Staged>, SetupReply),
    Activate(Activate, SetupReply),
    Command(Command, oneshot::Sender<Result<Arc<Value>, &'static str>>),
    DeviceMonitor(
        String,
        device_monitor::Range,
        oneshot::Sender<Result<Value, String>>,
    ),
    Save(SaveRequest, oneshot::Sender<checkpoint::Saved>),
    Shutdown,
}

fn accepts_projects(state: &Value) -> bool {
    matches!(state["state"].as_str(), Some("idle" | "preview"))
}

async fn stage_projects(State(host): State<Host>, form: Multipart) -> Response {
    if !accepts_projects(&host.view.borrow()) {
        return error(StatusCode::CONFLICT, "試走の開始前に原本を選んでください");
    }
    let Ok(permit) = host.uploads.clone().try_acquire_owned() else {
        return error(StatusCode::TOO_MANY_REQUESTS, "選択した原本を読込み中です");
    };
    let directory = match tempfile::Builder::new().prefix("gx3-multi-").tempdir() {
        Ok(dir) => dir,
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                &format!("一時領域を作成できません: {e}"),
            )
        }
    };
    let mut stop = host.stop.subscribe();
    let files = tokio::select! {
        result = upload::receive_multi(form, directory.path()) => result,
        _ = stop.wait_for(|stopped| *stopped) => {
            return error(StatusCode::SERVICE_UNAVAILABLE, "アプリを終了しています");
        }
    };
    let files = match files {
        Ok(files) => files,
        Err((status, message)) => return error(status, &message),
    };
    let staged = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let mut staged = prepare_upload(files)?;
        staged.prepared.3.uploads = Some(directory);
        Ok::<_, String>(staged)
    })
    .await;
    let staged = match staged {
        Ok(Ok(staged)) => staged,
        Ok(Err(message)) => return error(StatusCode::UNPROCESSABLE_ENTITY, &message),
        Err(_) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "原本の読込みが異常終了しました",
            )
        }
    };
    let (send, receive) = oneshot::channel();
    deliver(&host, Message::Stage(Box::new(staged), send), receive).await
}

async fn activate_projects(State(host): State<Host>, Json(request): Json<Activate>) -> Response {
    let (send, receive) = oneshot::channel();
    deliver(&host, Message::Activate(request, send), receive).await
}

enum CircuitQuery {
    References(Option<String>),
    Sheet { id: String, sha256: String },
}

async fn station_references(
    State(host): State<Host>,
    RoutePath(station): RoutePath<String>,
) -> Response {
    station_circuit(host, station, CircuitQuery::References(None)).await
}

async fn device_references(
    State(host): State<Host>,
    RoutePath((station, device)): RoutePath<(String, String)>,
) -> Response {
    station_circuit(host, station, CircuitQuery::References(Some(device))).await
}

async fn station_sheet(
    State(host): State<Host>,
    RoutePath((station, sha256, id)): RoutePath<(String, String, String)>,
) -> Response {
    station_circuit(host, station, CircuitQuery::Sheet { id, sha256 }).await
}

async fn station_circuit(host: Host, station: String, query: CircuitQuery) -> Response {
    let catalog = host.circuits.borrow().clone();
    let Some(catalog) = catalog else {
        return error(
            StatusCode::CONFLICT,
            "試走を準備してから回路を開いてください",
        );
    };
    let Ok(permit) = host.circuit_requests.try_acquire_owned() else {
        return error(StatusCode::TOO_MANY_REQUESTS, "回路の読込み中です");
    };
    let result = tokio::task::spawn_blocking(move || -> Result<Value, (StatusCode, String)> {
        let _permit = permit;
        let source = catalog.stations.get(&station).ok_or_else(|| (StatusCode::NOT_FOUND, "局が見つかりません".into()))?;
        let (project, circuits) = source.open().map_err(|message| (StatusCode::UNPROCESSABLE_ENTITY, message.into()))?;
        if let CircuitQuery::Sheet { id, sha256 } = query {
            if Some(sha256.as_str()) != project["sha256"].as_str() {
                return Err((StatusCode::CONFLICT, "シートと原本の版が一致しません".into()));
            }
            return circuits.sheets.get(&id).cloned().ok_or_else(|| (StatusCode::NOT_FOUND, "シートが見つかりません".into()));
        }
        let matches = if let CircuitQuery::References(Some(device)) = query {
            if multi_circuits::device_base(&device).is_none() {
                return Err((StatusCode::BAD_REQUEST, "デバイス番地を指定してください".into()));
            }
            multi_circuits::references(circuits, &device)
        } else {
            circuits.sheets.values().map(|sheet| json!({
                "id":sheet["id"],"title":sheet["title"],"language":sheet["language"],"read_error":sheet["read_error"]
            })).collect()
        };
        Ok(json!({"station":station,"sha256":project["sha256"],"sheets":matches,"diagnostics":project["diagnostics"]}))
    }).await;
    match result {
        Ok(Ok(value)) => Json(value).into_response(),
        Ok(Err((status, message))) => error(status, &message),
        Err(_) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "局の回路読込みが異常終了しました",
        ),
    }
}

async fn deliver(
    host: &Host,
    message: Message,
    reply: oneshot::Receiver<Result<(), &'static str>>,
) -> Response {
    if *host.stop.borrow() || host.commands.try_send(message).is_err() {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "多局試走の操作を受け付けられません",
        );
    }
    match reply.await {
        Ok(Ok(())) => Json(host.view.borrow().clone()).into_response(),
        Ok(Err(message)) => error(StatusCode::CONFLICT, message),
        Err(_) => error(StatusCode::SERVICE_UNAVAILABLE, "多局試走を終了しました"),
    }
}

fn prepare_upload(files: upload::MultiUpload) -> Result<Staged, String> {
    use gx3sim_reader::{archive::Archive, network};
    use std::collections::HashSet;
    use std::path::Path;
    let mut args = Vec::<OsString>::new();
    let mut projects = Vec::new();
    let mut names = HashSet::new();
    for station in files.stations {
        let stem = Path::new(&station.name)
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or("GX3のファイル名が不正です")?;
        let stem = stem.strip_suffix("_標準").unwrap_or(stem);
        let base = stem
            .trim()
            .replace(|ch: char| ch.is_whitespace() || ch == ':', "_");
        let base = if base.is_empty() { "PLC" } else { &base };
        let mut name = base.to_owned();
        let mut suffix = 2;
        while !names.insert(name.clone()) {
            name = format!("{base}_{suffix}");
            suffix += 1;
        }
        let archive =
            Archive::open(&station.project).map_err(|e| format!("{}: {e}", station.name))?;
        let modules = network::modules(&archive).map_err(|e| format!("{}: {e}", station.name))?;
        let networks = modules
            .iter()
            .map(|module| {
                json!({
                    "network":module.network,"station":module.station,
                    "redundant_station":module.redundant_station,"master":module.master,
                })
            })
            .collect::<Vec<_>>();
        projects.push(json!({"name":name,"file":station.name,"networks":networks}));
        args.extend([
            station.project.into_os_string(),
            "--name".into(),
            name.into(),
        ]);
        if let Some(tree) = station.tree {
            args.extend(["--tree-from".into(), tree.into_os_string()]);
        }
        if let Some(inputs) = station.inputs {
            args.extend(["--set-file".into(), inputs.into_os_string()]);
        }
        if let Some(ms) = files.scan_ms {
            args.extend(["--scan-ms".into(), ms.to_string().into()]);
        }
        if let Some(initial) = &files.initial {
            args.extend(["--initial".into(), initial.into()]);
        }
    }
    args.extend(["--cycle-ms".into(), files.cycle_ms.to_string().into()]);
    if let Some(path) = files.resume {
        args.extend(["--resume".into(), path.into_os_string()]);
    }
    Ok(Staged {
        prepared: prepare(&mut Config::parse(args.into_iter())?)?,
        projects,
    })
}

async fn current(State(host): State<Host>) -> Json<Arc<Value>> {
    Json(host.view.borrow().clone())
}

async fn device_values(
    State(host): State<Host>,
    RoutePath((station, first, count, format)): RoutePath<(String, String, usize, String)>,
) -> Response {
    let range = match device_monitor::Range::parse(&first, count, &format) {
        Ok(range) => range,
        Err(message) => return error(StatusCode::BAD_REQUEST, &message),
    };
    let (send, receive) = oneshot::channel();
    if host
        .commands
        .try_send(Message::DeviceMonitor(station, range, send))
        .is_err()
    {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "監視要求が混み合っています",
        );
    }
    match receive.await {
        Ok(Ok(values)) => Json(values).into_response(),
        Ok(Err(message)) => error(StatusCode::CONFLICT, &message),
        Err(_) => error(StatusCode::SERVICE_UNAVAILABLE, "試走を終了しました"),
    }
}
async fn trace(State(host): State<Host>) -> Response {
    let Ok(permit) = host.history_requests.try_acquire_owned() else {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "多局試走の履歴要求が上限に達しました",
        );
    };
    let frame = host.history.borrow().clone();
    // Move the permit into the worker. A disconnected client cannot free a
    // slot while its serialization is still running.
    let encoded = tokio::task::spawn_blocking(move || {
        let bytes = frame
            .bytes
            .get_or_init(|| serde_json::to_vec(&frame.snapshot).map(Bytes::from))
            .as_ref()
            .ok()
            .cloned();
        (permit, bytes)
    })
    .await;
    let Ok((permit, Some(bytes))) = encoded else {
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "多局試走の履歴を取得できません",
        );
    };
    let len = bytes.len();
    let stream = tokio_stream::iter([Ok::<_, Infallible>(bytes)]).map(move |chunk| {
        // The stream owns the admission slot until the response body is consumed or dropped.
        let _permit = &permit;
        chunk
    });
    (
        [
            (header::CONTENT_TYPE, "application/json".into()),
            (header::CONTENT_LENGTH, len.to_string()),
        ],
        Body::from_stream(stream),
    )
        .into_response()
}

async fn command(State(host): State<Host>, Json(command): Json<Command>) -> Response {
    let (send, receive) = oneshot::channel();
    if *host.stop.borrow()
        || host
            .commands
            .try_send(Message::Command(command, send))
            .is_err()
    {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "多局試走の操作を受け付けられません",
        );
    }
    match receive.await {
        Ok(Ok(state)) => Json(state).into_response(),
        Ok(Err(message)) => error(StatusCode::CONFLICT, message),
        Err(_) => error(StatusCode::SERVICE_UNAVAILABLE, "多局試走を終了しました"),
    }
}

async fn save(State(host): State<Host>, Json(request): Json<SaveRequest>) -> Response {
    let (send, receive) = oneshot::channel();
    if *host.stop.borrow()
        || host
            .commands
            .try_send(Message::Save(request, send))
            .is_err()
    {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "現在は多局の状態を保存できません",
        );
    }
    match receive.await {
        Ok(Ok(Some(bytes))) => (
            [
                (header::CONTENT_TYPE, "application/octet-stream"),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=scan-monitor-multi.gx3state",
                ),
                (header::CACHE_CONTROL, "no-store"),
            ],
            bytes,
        )
            .into_response(),
        Ok(Ok(None)) => StatusCode::NO_CONTENT.into_response(),
        Ok(Err(message)) => error(StatusCode::CONFLICT, &message),
        Err(_) => error(StatusCode::SERVICE_UNAVAILABLE, "多局試走を終了しました"),
    }
}

async fn events(State(host): State<Host>) -> impl IntoResponse {
    let stream = WatchStream::new(host.view).map(|state| {
        Ok::<_, Infallible>(
            Event::default()
                .event("multi")
                .json_data(&state)
                .unwrap_or_else(|_| {
                    Event::default()
                        .event("diagnostic")
                        .data("frame_unavailable")
                }),
        )
    });
    Sse::new(EndStream {
        stream,
        stop: WatchStream::new(host.stop.subscribe()),
    })
    .keep_alive(KeepAlive::default())
}

async fn index(State(host): State<Host>) -> Response {
    file(host.assets.as_deref().map(PathBuf::as_path), "index.html").await
}

async fn assets(State(host): State<Host>, RoutePath(path): RoutePath<String>) -> Response {
    file(
        host.assets.as_deref().map(PathBuf::as_path),
        &format!("assets/{path}"),
    )
    .await
}

async fn shutdown(State(host): State<Host>) -> StatusCode {
    host.stop.send_replace(true);
    StatusCode::NO_CONTENT
}

fn prepare(config: &mut Config) -> Result<Prepared, String> {
    let setup = multi::load_monitor(std::mem::take(&mut config.native).into_iter())?;
    let mut names = Vec::with_capacity(setup.stations.len());
    let mut profiles = Vec::with_capacity(setup.stations.len());
    let mut accepted = Vec::with_capacity(setup.stations.len());
    let mut documents = Vec::with_capacity(setup.stations.len());
    let mut paths = Vec::with_capacity(setup.stations.len());
    let mut watches = Vec::with_capacity(setup.stations.len());
    for station in setup.stations {
        watches.push(config.watches.remove(&station.name).unwrap_or_default());
        profiles.push((station.name.clone(), station.profile.current));
        accepted.push(station.profile);
        names.push(station.name);
        documents.push(station.document);
        paths.push((station.project, station.tree));
    }
    if let Some(name) = config.watches.keys().next() {
        return Err(format!("監視設定の局がありません: {name}"));
    }
    let session = if let Some(path) = &config.resume {
        let file = checkpoint::read_file(path)?;
        let (bookmark, bytes) = checkpoint::decode_envelope::<Bookmark>(STATE_MAGIC, &file)?;
        let same = bookmark.profile.len() == profiles.len()
            && bookmark.profile.iter().zip(&profiles).zip(&accepted).all(|(((saved, profile), (name, _)), accepted)| {
                saved == name && accepted.accepts(profile)
            });
        if !same {
            return Err("状態ファイルの局構成、GX3原本または試走設定が一致しません".into());
        }
        let docs = documents.iter().collect::<Vec<_>>();
        MultiSession::from_checkpoint(
            &docs,
            names,
            &setup.networks,
            watches,
            bookmark.session,
            bytes,
        )?
    } else {
        let engines = names
            .iter()
            .zip(&documents)
            .map(|(name, doc)| Engine::new(doc).map_err(|e| format!("{name}: {e}")))
            .collect::<Result<_, _>>()?;
        let plc = MultiPlc::new(engines)
            .map_err(|e| format!("{}: {}", names[e.station], e.message))?
            .with_networks(setup.networks.clone())?;
        MultiSession::new(plc, names, &setup.networks, watches)?
    };
    let stations = profiles
        .iter()
        .zip(paths)
        .zip(documents)
        .map(|(((name, _), (path, tree)), document)| {
            (
                name.clone(),
                multi_circuits::Station::new(path, tree, document),
            )
        })
        .collect();
    let catalog = multi_circuits::Catalog {
        stations,
        uploads: None,
    };
    Ok((session, profiles, setup.diagnostics, catalog))
}

fn wait_for_projects(
    commands: &mpsc::Receiver<Message>,
    view: &watch::Sender<Arc<Value>>,
    stop: &watch::Sender<bool>,
) -> Option<(Staged, SetupReply)> {
    view.send_replace(Arc::new(json!({"state":"idle","cursor":0})));
    let mut preview = None::<Staged>;
    let mut id = 0;
    while !*stop.borrow() {
        match commands.recv().ok()? {
            Message::Stage(staged, reply) => {
                id += 1;
                let mut snapshot = staged.prepared.0.snapshot();
                snapshot["state"] = json!("preview");
                snapshot["preview_id"] = json!(id);
                snapshot["projects"] = json!(staged.projects);
                snapshot["diagnostics"] = json!(staged.prepared.2);
                preview = Some(*staged);
                view.send_replace(Arc::new(snapshot));
                let _ = reply.send(Ok(()));
            }
            Message::Activate(request, reply) => {
                if request.preview_id == id {
                    if let Some(staged) = preview.take() {
                        return Some((staged, reply));
                    }
                }
                let _ = reply.send(Err(
                    "構成の確認結果が変わりました。原本を確認し直してください",
                ));
            }
            Message::Command(_, reply) => {
                let _ = reply.send(Err("原本とリンク経路を確認してから試走を開始してください"));
            }
            Message::Save(_, reply) => {
                let _ = reply.send(Err("試走開始前の状態は保存できません".into()));
            }
            Message::DeviceMonitor(_, _, reply) => {
                let _ = reply.send(Err(
                    "原本とリンク経路を確認してから試走を開始してください".into()
                ));
            }
            Message::Shutdown => return None,
        }
    }
    None
}

fn run_owner(
    mut config: Config,
    commands: mpsc::Receiver<Message>,
    view: watch::Sender<Arc<Value>>,
    history: watch::Sender<Arc<HistoryFrame>>,
    circuits: watch::Sender<Option<Arc<multi_circuits::Catalog>>>,
    stop: watch::Sender<bool>,
) {
    let mut diagnostic = None;
    let prepared = if config.open {
        let Some((staged, reply)) = wait_for_projects(&commands, &view, &stop) else {
            return;
        };
        Ok((staged.prepared, Some((staged.projects, reply))))
    } else {
        prepare(&mut config).map(|prepared| (prepared, None))
    };
    let ((mut session, profiles, diagnostics, catalog), setup) = match prepared {
        Ok(prepared) => prepared,
        Err(message) => {
            view.send_replace(Arc::new(
                json!({"state":"failed","diagnostic":message,"cursor":0}),
            ));
            while !*stop.borrow() {
                match commands.recv() {
                    Ok(Message::Command(_, reply)) => {
                        let _ = reply.send(Err("多局試走を準備できませんでした"));
                    }
                    Ok(Message::Save(_, reply)) => {
                        let _ = reply.send(Err("多局試走を準備できませんでした".into()));
                    }
                    Ok(Message::DeviceMonitor(_, _, reply)) => {
                        let _ = reply.send(Err("多局試走を準備できませんでした".into()));
                    }
                    Ok(Message::Stage(_, reply) | Message::Activate(_, reply)) => {
                        let _ = reply.send(Err("このホストでは原本を変更できません"));
                    }
                    _ => break,
                }
            }
            return;
        }
    };
    let (projects, activated) = setup.map_or((None, None), |(projects, reply)| {
        (Some(projects), Some(reply))
    });
    let catalog = Arc::new(catalog);
    circuits.send_replace(Some(Arc::clone(&catalog)));
    let publish = |session: &MultiSession, state: &str, diagnostic: &Option<String>| {
        let mut snapshot = session.snapshot();
        snapshot["state"] = json!(state);
        snapshot["diagnostic"] = json!(diagnostic);
        snapshot["diagnostics"] = json!(diagnostics);
        if let Some(projects) = &projects {
            snapshot["projects"] = json!(projects);
        }
        snapshot["input_traces"] = json!(config.input_traces);
        snapshot["checkpoint_available"] = json!(
            matches!(state, "paused" | "completed")
                && snapshot["cursor"].as_u64().is_some_and(|cursor| cursor > 0)
        );
        snapshot["checkpoint_destination"] = json!(config.state_file.is_some());
        view.send_replace(Arc::new(snapshot));
    };
    let eligible = |session: &MultiSession| {
        session
            .next_time()
            .filter(|time| config.until.is_none_or(|end| *time < end))
    };
    let mut state = if eligible(&session).is_some() {
        "paused"
    } else {
        "completed"
    };
    let mut deadline = Instant::now();
    let mut control_turn = false;
    let publish_history = |session: &MultiSession| {
        history.send_replace(Arc::new(HistoryFrame {
            snapshot: session.trace(),
            bytes: OnceLock::new(),
        }));
    };
    publish_history(&session);
    publish(&session, state, &diagnostic);
    if let Some(reply) = activated {
        let _ = reply.send(Ok(()));
    }
    while !*stop.borrow() {
        let event = if state == "running" {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                // Start the due scan before an unbounded run of commands,
                // but allow one queued control between overdue scans.
                if std::mem::take(&mut control_turn) {
                    commands.try_recv().map_err(|error| match error {
                        mpsc::TryRecvError::Empty => mpsc::RecvTimeoutError::Timeout,
                        mpsc::TryRecvError::Disconnected => mpsc::RecvTimeoutError::Disconnected,
                    })
                } else {
                    Err(mpsc::RecvTimeoutError::Timeout)
                }
            } else {
                commands.recv_timeout(remaining)
            }
        } else {
            commands
                .recv()
                .map_err(|_| mpsc::RecvTimeoutError::Disconnected)
        };
        if *stop.borrow() {
            break;
        }
        let reply = match event {
            Ok(Message::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Ok(Message::Stage(_, reply) | Message::Activate(_, reply)) => {
                let _ = reply.send(Err("試走開始後は原本を変更できません"));
                continue;
            }
            Ok(Message::DeviceMonitor(name, range, reply)) => {
                let result = catalog
                    .stations
                    .get(&name)
                    .ok_or_else(|| "局が見つかりません".to_owned())
                    .and_then(|source| session.observe_devices(&name, &range, &source.limits));
                let _ = reply.send(result);
                continue;
            }
            Ok(Message::Save(request, reply)) => {
                let result = (|| {
                    if !matches!(state, "paused" | "completed") || request.expected_cursor == 0 {
                        return Err(
                            "状態を保存するには、最初の確定境界以降で試走を一時停止してください"
                                .into(),
                        );
                    }
                    if view.borrow()["cursor"].as_u64() != Some(request.expected_cursor) {
                        return Err("表示中の進行位置が変わりました".into());
                    }
                    let destination = if request.save_and_exit {
                        Some(
                            config
                                .state_file
                                .as_ref()
                                .ok_or("終了前の保存先が設定されていません")?,
                        )
                    } else {
                        None
                    };
                    let (bookmark, engine) = session.checkpoint()?;
                    let bookmark = Bookmark {
                        profile: profiles.clone(),
                        session: bookmark,
                    };
                    let bytes = checkpoint::encode_envelope(STATE_MAGIC, &bookmark, &engine)?;
                    if let Some(path) = destination {
                        checkpoint::save_file(path, &bytes)?;
                        stop.send_replace(true);
                        Ok(None)
                    } else {
                        Ok(Some(bytes))
                    }
                })();
                let _ = reply.send(result);
                continue;
            }
            Ok(Message::Command(command, reply)) => {
                if command.action != Action::Pause
                    && view.borrow()["cursor"].as_u64() != Some(command.expected_cursor)
                {
                    let _ = reply.send(Err("表示中の進行位置が変わりました"));
                    continue;
                }
                match (state, command.action) {
                    ("running" | "paused", Action::Pause) => state = "paused",
                    ("paused", Action::Run) => {
                        state = "running";
                        deadline = Instant::now();
                        control_turn = false;
                    }
                    ("paused", Action::Step) => (),
                    _ => {
                        let _ = reply.send(Err("現在の状態では多局試走を操作できません"));
                        continue;
                    }
                }
                if command.action != Action::Step {
                    publish(&session, state, &diagnostic);
                    let _ = reply.send(Ok(view.borrow().clone()));
                    continue;
                }
                Some(reply)
            }
            Err(mpsc::RecvTimeoutError::Timeout) => None,
        };
        let started = config.timing.then(Instant::now);
        let time = eligible(&session);
        let late = started
            .filter(|_| state == "running")
            .map_or(Duration::ZERO, |now| {
                now.saturating_duration_since(deadline)
            });
        let mut timing = StepTiming::default();
        if let Some(time) = time {
            if let Err(message) = session.step(config.timing.then_some(&mut timing)) {
                state = "failed";
                diagnostic = Some(message);
            } else if let Some(next) = eligible(&session) {
                deadline = deadline
                    .checked_add(next.saturating_sub(time))
                    .unwrap_or_else(Instant::now);
            } else {
                state = "completed";
            }
            publish_history(&session);
            control_turn = state == "running";
        } else {
            state = "completed";
        }
        let before_publish = config.timing.then(Instant::now);
        publish(&session, state, &diagnostic);
        if let (Some(time), Some(started), Some(before_publish)) = (time, started, before_publish) {
            let history = before_publish
                .duration_since(started)
                .saturating_sub(timing.engine + timing.digest + timing.observation);
            println!(
                "MONITOR TIMING {} {} {} {} {} {} {}",
                time.as_nanos(),
                timing.engine.as_nanos(),
                timing.digest.as_nanos(),
                timing.observation.as_nanos(),
                history.as_nanos(),
                before_publish.elapsed().as_nanos(),
                late.as_nanos()
            );
        }
        if let Some(reply) = reply {
            let _ = reply.send(Ok(view.borrow().clone()));
        }
    }
}

#[tokio::main]
async fn serve(mut config: Config, attached: bool) -> Result<(), String> {
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(|e| e.to_string())?;
    let authority = listener
        .local_addr()
        .map_err(|e| e.to_string())?
        .to_string();
    let origin = format!("http://{authority}");
    let (stop, mut running) = watch::channel(false);
    let (view, state) = watch::channel(Arc::new(json!({"state":"loading","cursor":0})));
    let (history, history_view) = watch::channel(Arc::new(HistoryFrame::default()));
    let (circuits, circuit_view) = watch::channel(None);
    let (commands, receive) = mpsc::sync_channel(COMMAND_QUEUE);
    let host = Host {
        view: state,
        history: history_view,
        history_requests: Arc::new(Semaphore::new(HISTORY_REQUESTS)),
        uploads: Arc::new(Semaphore::new(1)),
        circuits: circuit_view,
        circuit_requests: Arc::new(Semaphore::new(2)),
        commands: commands.clone(),
        stop: stop.clone(),
        assets: config.assets.take().map(Arc::new),
    };
    let owner_stop = stop.clone();
    let owner =
        std::thread::spawn(move || run_owner(config, receive, view, history, circuits, owner_stop));
    let app_origin = origin.clone();
    let app = Router::new()
        .route("/", get(|| async { Redirect::temporary("/multi") }))
        .route("/multi", get(index))
        .route("/assets/{*path}", get(assets))
        .route("/api/v1/multi", get(current))
        .route(
            "/api/v1/multi/projects",
            post(stage_projects).layer(DefaultBodyLimit::max(258 * 1024 * 1024 + checkpoint::FILE_LIMIT)),
        )
        .route("/api/v1/multi/projects/activate", post(activate_projects))
        .route("/api/v1/multi/commands", post(command))
        .route("/api/v1/multi/checkpoint", post(save))
        .route("/api/v1/multi/events", get(events))
        .route("/api/v1/multi/trace", get(trace))
        .route(
            "/api/v1/multi/stations/{station}/devices/{first}/{count}/{format}",
            get(device_values),
        )
        .route(
            "/api/v1/multi/stations/{station}/references",
            get(station_references),
        )
        .route(
            "/api/v1/multi/stations/{station}/references/{device}",
            get(device_references),
        )
        .route(
            "/api/v1/multi/stations/{station}/sheets/{sha256}/{id}",
            get(station_sheet),
        )
        .route("/api/v1/shutdown", post(shutdown))
        .layer(DefaultBodyLimit::max(4096))
        .layer(axum::middleware::from_fn(
            move |req: Request, next: axum::middleware::Next| {
                let allowed = accepts_local_origin(
                    &authority,
                    &app_origin,
                    req.headers(),
                    !matches!(*req.method(), Method::GET | Method::HEAD),
                );
                async move {
                    if allowed {
                        next.run(req).await
                    } else {
                        error(
                            StatusCode::FORBIDDEN,
                            "同じローカルの画面から操作してください",
                        )
                    }
                }
            },
        ))
        .with_state(host);
    println!("SCAN-monitor {origin}");
    let result = serve_http(listener, app, async move {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => (),
            _ = running.wait_for(|stop| *stop) => (),
            _ = parent_closed(attached) => (),
        }
        stop.send_replace(true);
        let _ = commands.try_send(Message::Shutdown);
    })
    .await;
    tokio::task::spawn_blocking(move || owner.join())
        .await
        .map_err(|e| e.to_string())?
        .map_err(|_| "多局試走スレッドが異常終了しました".to_owned())?;
    result.map_err(|e| e.to_string())
}

pub(super) fn run(args: impl Iterator<Item = OsString>) -> Result<(), String> {
    let mut args = args.peekable();
    if args
        .peek()
        .is_some_and(|arg| arg == "--help" || arg == "-h")
    {
        println!("{USAGE}");
        return Ok(());
    }
    if args.peek().is_some_and(|arg| arg == "--open-attached") {
        args.next();
        serve(Config::parse(std::iter::once("--open".into()).chain(args))?, true)
    } else {
        serve(Config::parse(args)?, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_host(frame: Arc<HistoryFrame>) -> (Host, mpsc::Receiver<Message>) {
        let (commands, owner) = mpsc::sync_channel(COMMAND_QUEUE);
        let (_, view) = watch::channel(Arc::new(Value::Null));
        let (_, history) = watch::channel(frame);
        let (stop, _) = watch::channel(false);
        let host = Host {
            view,
            history,
            history_requests: Arc::new(Semaphore::new(HISTORY_REQUESTS)),
            uploads: Arc::new(Semaphore::new(1)),
            circuits: watch::channel(None).1,
            circuit_requests: Arc::new(Semaphore::new(2)),
            commands,
            stop,
            assets: None,
        };
        (host, owner)
    }

    #[tokio::test]
    async fn history_response_holds_a_separate_slot_until_the_body_is_dropped() {
        let frame = Arc::new(HistoryFrame::default());
        let (host, owner) = test_host(frame.clone());
        let mut replies = Vec::new();
        for _ in 0..HISTORY_REQUESTS {
            let reply = trace(State(host.clone())).await;
            assert_eq!(reply.status(), StatusCode::OK);
            replies.push(reply);
        }
        assert_eq!(
            trace(State(host.clone())).await.status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert!(matches!(owner.try_recv(), Err(mpsc::TryRecvError::Empty)));
        assert!(frame.bytes.get().unwrap().is_ok());

        drop(replies.pop().unwrap());
        let next = trace(State(host)).await;
        assert_eq!(next.status(), StatusCode::OK);
        let payload = axum::body::to_bytes(next.into_body(), 1_024).await.unwrap();
        let body: Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(body["ticks"], json!([]));
        assert_eq!(body["cursor"], 0);
    }

    #[tokio::test]
    async fn full_control_queue_rejects_commands_and_saves_but_allows_history() {
        let (host, owner) = test_host(Arc::new(HistoryFrame::default()));
        let pause = || Command {
            action: Action::Pause,
            expected_cursor: 0,
        };
        for _ in 0..COMMAND_QUEUE {
            let (reply, _) = oneshot::channel();
            assert!(host
                .commands
                .try_send(Message::Command(pause(), reply))
                .is_ok());
        }
        assert_eq!(
            command(State(host.clone()), Json(pause())).await.status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        let save_request = SaveRequest {
            expected_cursor: 1,
            save_and_exit: false,
        };
        assert_eq!(
            save(State(host.clone()), Json(save_request)).await.status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(trace(State(host)).await.status(), StatusCode::OK);
        assert_eq!(owner.try_iter().count(), COMMAND_QUEUE);
    }
}
