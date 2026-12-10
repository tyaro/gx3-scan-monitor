//! Versioned host envelope and atomic local storage for a single PLC state.
use super::fan::AnswerFault;
use super::session::{Input, View};
use super::{error, Host, Message};
use axum::body::Bytes;
use axum::extract::{RawQuery, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use tokio::sync::oneshot;

pub(super) const FILE_LIMIT: usize = 64 * 1024 * 1024;
const HEADER_LIMIT: usize = 256 * 1024;
const MAGIC: &[u8] = b"GX3ST01\n";
const CHECKSUM_LEN: usize = 32;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Bookmark {
    pub profile: [u8; 32],
    pub cursor: u64,
    pub end: usize,
    pub virtual_time_ns: u64,
    pub applied_through: u64,
    pub pending_inputs: Vec<Input>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fan_started_at_ns: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fan_stuck_off: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fan_stuck_off_at_end: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fan_stuck_on: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fan_stuck_on_at_end: bool,
    /// Further answers, keyed by feedback address.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fan_answer_started_at_ns: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fan_answer_faults: BTreeMap<String, AnswerFault>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fan_answer_faults_at_end: BTreeMap<String, AnswerFault>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fan_analog_frozen: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fan_analog_frozen_at_end: bool,
}

pub(super) fn encode(bookmark: &Bookmark, engine: &[u8]) -> Result<Vec<u8>, String> {
    encode_envelope(MAGIC, bookmark, engine)
}

pub(super) fn encode_envelope(
    magic: &[u8],
    bookmark: &impl Serialize,
    engine: &[u8],
) -> Result<Vec<u8>, String> {
    let header = serde_json::to_vec(bookmark).map_err(|error| error.to_string())?;
    let size = magic.len() + 4 + header.len() + engine.len() + CHECKSUM_LEN;
    if header.len() > HEADER_LIMIT || size > FILE_LIMIT {
        return Err("状態ファイルが容量上限（64 MiB）を超えています".into());
    }
    let mut file = Vec::with_capacity(size);
    file.extend_from_slice(magic);
    file.extend_from_slice(&(header.len() as u32).to_le_bytes());
    file.extend_from_slice(&header);
    file.extend_from_slice(engine);
    let checksum = Sha256::digest(&file);
    file.extend_from_slice(&checksum);
    Ok(file)
}

pub(super) fn decode(file: &[u8]) -> Result<(Bookmark, &[u8]), String> {
    decode_envelope(MAGIC, file)
}

pub(super) fn decode_envelope<'a, T: serde::de::DeserializeOwned>(
    magic: &[u8],
    file: &'a [u8],
) -> Result<(T, &'a [u8]), String> {
    if file.len() > FILE_LIMIT {
        return Err("状態ファイルが容量上限（64 MiB）を超えています".into());
    }
    let invalid = || "状態ファイルの形式または版が一致しません".to_owned();
    let payload = file.strip_prefix(magic).ok_or_else(invalid)?;
    let (content, checksum) = payload
        .split_at_checked(payload.len().saturating_sub(CHECKSUM_LEN))
        .ok_or_else(invalid)?;
    if checksum.len() != CHECKSUM_LEN {
        return Err(invalid());
    }
    let expected: [u8; CHECKSUM_LEN] = Sha256::digest(&file[..file.len() - CHECKSUM_LEN]).into();
    if expected.as_slice() != checksum {
        return Err("状態ファイルのチェックサムが一致しません".into());
    }
    let (size, content) = content.split_at_checked(4).ok_or_else(invalid)?;
    let size = u32::from_le_bytes(size.try_into().map_err(|_| invalid())?) as usize;
    if size > HEADER_LIMIT {
        return Err(invalid());
    }
    let (header, engine) = content.split_at_checked(size).ok_or_else(invalid)?;
    let bookmark = serde_json::from_slice(header).map_err(|_| invalid())?;
    Ok((bookmark, engine))
}

pub(super) fn state_path(path: PathBuf) -> Result<PathBuf, String> {
    if path.extension().and_then(|ext| ext.to_str()) != Some("gx3state") {
        return Err("保存・再開には .gx3state ファイルを指定してください".into());
    }
    Ok(path)
}

pub(super) fn read_file(path: &Path) -> Result<Vec<u8>, String> {
    let read_error = |error| format!("状態ファイルを読み込めません: {error}");
    if !path.metadata().map_err(read_error)?.is_file() {
        return Err("通常の状態ファイルを指定してください".into());
    }
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take(FILE_LIMIT as u64 + 1).read_to_end(&mut bytes))
        .map_err(read_error)?;
    if bytes.len() > FILE_LIMIT {
        return Err("状態ファイルが容量上限（64 MiB）を超えています".into());
    }
    Ok(bytes)
}

pub(super) fn save_file(path: &Path, file: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let write_error = |error| format!("状態ファイルを保存できません: {error}");
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(write_error)?;
    temp.write_all(file)
        .and_then(|_| temp.as_file().sync_all())
        .map_err(write_error)?;
    temp.persist(path)
        .map_err(|error| write_error(error.error))?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SaveRequest {
    pub generation: u64,
    pub expected_cursor: u64,
    #[serde(default)]
    pub save_and_exit: bool,
}

pub(super) type Saved = Result<Option<Vec<u8>>, String>;
pub(super) type Restored = Result<View, String>;

pub(super) async fn save(State(host): State<Host>, Json(request): Json<SaveRequest>) -> Response {
    let destination = if request.save_and_exit {
        let Some(path) = &host.checkpoint_destination else {
            return error(StatusCode::CONFLICT, "終了前の保存先が設定されていません");
        };
        Some((path.clone(), host.shutdown.clone()))
    } else {
        None
    };
    let (send, receive) = oneshot::channel();
    if *host.shutdown.borrow()
        || host
            .commands
            .try_send(Message::SaveCheckpoint(request, destination, send))
            .is_err()
    {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "現在は状態ファイルを保存できません",
        );
    }
    match receive.await {
        Ok(Ok(Some(file))) => (
            [
                (header::CONTENT_TYPE, "application/octet-stream"),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=scan-monitor.gx3state",
                ),
                (header::CACHE_CONTROL, "no-store"),
            ],
            file,
        )
            .into_response(),
        Ok(Ok(None)) => StatusCode::NO_CONTENT.into_response(),
        Ok(Err(message)) => error(StatusCode::CONFLICT, &message),
        Err(_) => error(StatusCode::SERVICE_UNAVAILABLE, "試走を終了しました"),
    }
}

pub(super) async fn restore(
    State(host): State<Host>,
    RawQuery(query): RawQuery,
    file: Bytes,
) -> Response {
    let Some(generation) = query
        .as_deref()
        .and_then(|q| q.strip_prefix("generation="))
        .and_then(|n| n.parse::<u64>().ok())
    else {
        return error(
            StatusCode::BAD_REQUEST,
            "再開する実行世代を指定してください",
        );
    };
    let (send, receive) = oneshot::channel();
    if *host.shutdown.borrow()
        || host
            .commands
            .try_send(Message::RestoreCheckpoint(generation, file, send))
            .is_err()
    {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "現在は状態ファイルを読み込めません",
        );
    }
    match receive.await {
        Ok(Ok(view)) => Json(view).into_response(),
        Ok(Err(message)) => error(StatusCode::CONFLICT, &message),
        Err(_) => error(StatusCode::SERVICE_UNAVAILABLE, "試走を終了しました"),
    }
}
