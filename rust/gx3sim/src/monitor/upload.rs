//! Receive browser-selected GX3 files in a caller-owned temporary directory.
use axum::extract::multipart::{Field, MultipartError};
use axum::extract::Multipart;
use axum::http::StatusCode;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use tokio::io::AsyncWriteExt;

type Error = (StatusCode, String);
const FILE_LIMIT: usize = 256 * 1024 * 1024;
const PARAM_LIMIT: usize = 4096;

pub(crate) async fn receive_st_fb_pair(
    mut form: Multipart,
    dir: &Path,
) -> Result<[PathBuf; 2], Error> {
    let mut standard = None;
    let mut compressed = None;
    let mut remaining = FILE_LIMIT;
    while let Some(field) = form.next_field().await.map_err(multipart_error)? {
        let (kind, tree, output) = match field.name() {
            Some("standard") if standard.is_none() => ("standard", false, &mut standard),
            Some("compressed") if compressed.is_none() => ("compressed", true, &mut compressed),
            _ => return Err(bad("標準GX3と圧縮GX3を1ファイルずつ指定してください")),
        };
        let name = display_name(&field)?;
        if name.contains(':') {
            return Err(bad("GX3のファイル名が不正です"));
        }
        let folder = dir.join(kind);
        tokio::fs::create_dir(&folder).await.map_err(io_error)?;
        let path = folder.join(name);
        save(field, &path, tree, &mut remaining).await?;
        *output = Some(path);
    }
    match (standard, compressed) {
        (Some(standard), Some(compressed)) => Ok([standard, compressed]),
        _ => Err(bad("標準GX3と圧縮GX3を1ファイルずつ指定してください")),
    }
}

pub(crate) async fn receive_scada_pair(
    mut form: Multipart,
    dir: &Path,
) -> Result<[PathBuf; 2], Error> {
    let mut standard = None;
    let mut tagmap = None;
    let mut remaining = FILE_LIMIT;
    while let Some(field) = form.next_field().await.map_err(multipart_error)? {
        match field.name() {
            Some("standard") if standard.is_none() => {
                display_name(&field)?;
                let path = dir.join("standard.gx3");
                save(field, &path, false, &mut remaining).await?;
                standard = Some(path);
            }
            Some("tagmap") if tagmap.is_none() => {
                let extension = field
                    .file_name()
                    .and_then(|name| Path::new(name).extension())
                    .and_then(|ext| ext.to_str())
                    .map(str::to_ascii_lowercase)
                    .filter(|ext| matches!(ext.as_str(), "fadb" | "csv"))
                    .ok_or_else(|| bad("拡張子 .fadb または .csv のファイルを指定してください"))?;
                let bytes = bounded_bytes(
                    field,
                    crate::st_fb_transfer::scada::TAGMAP_LIMIT,
                    "FADB/TAGMAP.csv は16 MiBまでです",
                )
                .await?;
                let path = dir.join("tagmap").with_extension(extension);
                tokio::fs::write(&path, bytes).await.map_err(io_error)?;
                tagmap = Some(path);
            }
            _ => return Err(bad("standard と tagmap を1ファイルずつ指定してください")),
        }
    }
    match (standard, tagmap) {
        (Some(standard), Some(tagmap)) => Ok([standard, tagmap]),
        _ => Err(bad("standard と tagmap を1ファイルずつ指定してください")),
    }
}

pub(super) struct Upload {
    pub name: String,
    pub project: PathBuf,
    pub tree: Option<PathBuf>,
    pub fan_model: Option<super::fan::Definition>,
    pub valve_model: Option<super::valve::Definition>,
    pub scan_ms: Option<f64>,
    pub initial: Option<String>,
    pub watch: Vec<String>,
    pub manual: Vec<String>,
}

impl Upload {
    fn apply_equipment(&mut self, key: &str, data: &str) -> Result<(), Error> {
        let kind = if key == "equipment_model" {
            let model: serde_json::Value = serde_json::from_str(data)
                .map_err(|error| bad(&format!("設備設定のJSONが不正です: {error}")))?;
            match (model.get("feedback"), model.get("opening")) {
                (Some(_), None) => "fan_model",
                (None, Some(_)) => "valve_model",
                _ => return Err(bad("設備設定の種類を特定できません")),
            }
        } else {
            key
        };
        match kind {
            "fan_model" if self.fan_model.is_none() => {
                self.fan_model = Some(super::fan::Definition::parse(data).map_err(|e| bad(&e))?);
            }
            "valve_model" if self.valve_model.is_none() => {
                self.valve_model = Some(super::valve::Definition::parse(data).map_err(|e| bad(&e))?);
            }
            _ => return Err(bad("同じ種類の設備設定が重複しています")),
        }
        Ok(())
    }
}

pub(super) const MAX_STATIONS: usize = 16;
pub(super) struct MultiStationUpload {
    pub name: String,
    pub project: PathBuf,
    pub tree: Option<PathBuf>,
    pub inputs: Option<PathBuf>,
}

pub(super) struct MultiUpload {
    pub stations: Vec<MultiStationUpload>,
    pub cycle_ms: u64,
    pub scan_ms: Option<f64>,
    pub initial: Option<String>,
    pub resume: Option<PathBuf>,
}

pub(super) async fn receive_multi(mut form: Multipart, dir: &Path) -> Result<MultiUpload, Error> {
    let mut stations = Vec::<MultiStationUpload>::new();
    let mut remaining = FILE_LIMIT;
    let mut cycle_ms = None;
    let mut scan_ms = None;
    let mut initial = None;
    let mut resume = None;
    while let Some(field) = form.next_field().await.map_err(multipart_error)? {
        let key = field.name().unwrap_or_default().to_owned();
        match key.as_str() {
            "project" if stations.len() < MAX_STATIONS => {
                let name = display_name(&field)?;
                let project = dir.join(format!("project-{}.gx3", stations.len()));
                save(field, &project, false, &mut remaining).await?;
                stations.push(MultiStationUpload {
                    name,
                    project,
                    tree: None,
                    inputs: None,
                });
            }
            "tree" => {
                let index = stations
                    .len()
                    .checked_sub(1)
                    .ok_or_else(|| bad("対応する標準GX3がありません"))?;
                if stations[index].tree.is_some() {
                    return Err(bad("補助ツリーは局ごとに1ファイルまでです"));
                }
                display_name(&field)?;
                let path = dir.join(format!("tree-{index}.gx3"));
                save(field, &path, true, &mut remaining).await?;
                stations[index].tree = Some(path);
            }
            "inputs" => {
                let index = stations
                    .len()
                    .checked_sub(1)
                    .ok_or_else(|| bad("対応する標準GX3がありません"))?;
                if stations[index].inputs.is_some() || field.file_name().is_none() {
                    return Err(bad("試走入力は局ごとに1ファイルまでです"));
                }
                let text = bounded_text(field, 64 * 1024).await?;
                let path = dir.join(format!("inputs-{index}.txt"));
                tokio::fs::write(&path, text).await.map_err(io_error)?;
                stations[index].inputs = Some(path);
            }
            "cycle_ms" if cycle_ms.is_none() => {
                cycle_ms = Some(
                    parameter(field)
                        .await?
                        .parse::<u64>()
                        .ok()
                        .filter(|ms| *ms > 0)
                        .ok_or_else(|| bad("リンク周期には正の整数を指定してください"))?,
                );
            }
            "scan_ms" if scan_ms.is_none() => {
                scan_ms = Some(
                    parameter(field)
                        .await?
                        .parse::<f64>()
                        .ok()
                        .filter(|ms| ms.is_finite() && *ms > 0.0)
                        .ok_or_else(|| bad("スキャン周期には正の有限値を指定してください"))?,
                );
            }
            "initial" if initial.is_none() => {
                let value = parameter(field).await?;
                if !matches!(
                    value.as_str(),
                    "zero" | "dm" | "dm+labels" | "latch" | "latch+labels"
                ) {
                    return Err(bad("初期化方式が不正です"));
                }
                initial = Some(value);
            }
            "checkpoint" if resume.is_none() && field.file_name().is_some() => {
                let bytes = bounded_bytes(
                    field,
                    super::checkpoint::FILE_LIMIT,
                    "状態ファイルのサイズが64 MiBを超えています",
                )
                .await?;
                let path = dir.join("resume.gx3state");
                tokio::fs::write(&path, bytes).await.map_err(io_error)?;
                resume = Some(path);
            }
            _ => {
                return Err(bad(
                    "アップロード項目の重複、局数上限超過、または未対応の項目です",
                ))
            }
        }
    }
    if stations.len() < 2 {
        return Err(bad("標準保存のGX3を2ファイル以上選んでください"));
    }
    Ok(MultiUpload {
        stations,
        cycle_ms: cycle_ms.unwrap_or(10),
        scan_ms,
        initial,
        resume,
    })
}

fn bad(message: &str) -> Error {
    (StatusCode::BAD_REQUEST, message.into())
}

fn multipart_error(error: MultipartError) -> Error {
    (
        error.status(),
        format!("アップロードの読み取りに失敗しました ({error})"),
    )
}

fn io_error(error: std::io::Error) -> Error {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("一時ファイルの保存に失敗しました ({error})"),
    )
}

fn display_name(field: &Field<'_>) -> Result<String, Error> {
    let name = field
        .file_name()
        .unwrap_or_default()
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default();
    if name.len() > 255
        || name.chars().any(char::is_control)
        || !Path::new(name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("gx3"))
    {
        return Err(bad("拡張子 .gx3 のファイルを指定してください"));
    }
    Ok(name.into())
}

async fn save(
    mut field: Field<'_>,
    path: &Path,
    tree: bool,
    remaining: &mut usize,
) -> Result<(), Error> {
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .await
        .map_err(io_error)?;
    let mut header = Vec::with_capacity(6);
    while let Some(chunk) = field.chunk().await.map_err(multipart_error)? {
        *remaining = remaining.checked_sub(chunk.len()).ok_or_else(|| {
            (
                StatusCode::PAYLOAD_TOO_LARGE,
                "GX3の合計サイズは256 MiBまでです".into(),
            )
        })?;
        header.extend_from_slice(&chunk[..chunk.len().min(6 - header.len())]);
        file.write_all(&chunk).await.map_err(io_error)?;
    }
    if tree && !header.starts_with(b"7z\xbc\xaf\x27\x1c") {
        return Err(bad("tree には対応する圧縮GX3を指定してください"));
    }
    if !tree && !header.starts_with(b"PK\x03\x04") && !header.starts_with(b"PK\x05\x06") {
        return Err(bad("project には標準保存のGX3を指定してください"));
    }
    file.flush().await.map_err(io_error)
}

async fn parameter(field: Field<'_>) -> Result<String, Error> {
    if field.file_name().is_some() {
        return Err(bad("試走設定には文字列を指定してください"));
    }
    bounded_text(field, PARAM_LIMIT).await
}

async fn bounded_text(field: Field<'_>, limit: usize) -> Result<String, Error> {
    let value = bounded_bytes(field, limit, "試走設定が長すぎます").await?;
    String::from_utf8(value).map_err(|_| bad("試走設定の文字コードが不正です"))
}

async fn bounded_bytes(mut field: Field<'_>, limit: usize, too_large: &str) -> Result<Vec<u8>, Error> {
    let mut value = Vec::new();
    while let Some(chunk) = field.chunk().await.map_err(multipart_error)? {
        if chunk.len() > limit - value.len() {
            return Err((StatusCode::PAYLOAD_TOO_LARGE, too_large.into()));
        }
        value.extend_from_slice(&chunk);
    }
    Ok(value)
}

pub(super) async fn receive(mut form: Multipart, dir: &Path) -> Result<Upload, Error> {
    let mut upload = Upload {
        name: String::new(),
        project: dir.join("source.gx3"),
        tree: None,
        fan_model: None,
        valve_model: None,
        scan_ms: None,
        initial: None,
        watch: Vec::new(),
        manual: Vec::new(),
    };
    let mut remaining = FILE_LIMIT;
    let mut seen = HashSet::new();
    while let Some(field) = form.next_field().await.map_err(multipart_error)? {
        let key = field
            .name()
            .ok_or_else(|| bad("項目名がありません"))?
            .to_owned();
        if !seen.insert(key.clone()) {
            return Err(bad(&format!("項目 {key} が重複しています")));
        }
        match key.as_str() {
            "project" => {
                upload.name = display_name(&field)?;
                save(field, &upload.project, false, &mut remaining).await?;
            }
            "tree" => {
                display_name(&field)?;
                let path = dir.join("tree.gx3");
                save(field, &path, true, &mut remaining).await?;
                upload.tree = Some(path);
            }
            "equipment_model" | "fan_model" | "valve_model" if field.file_name().is_some() => {
                let data = bounded_text(field, PARAM_LIMIT).await?;
                upload.apply_equipment(&key, &data)?;
            }
            "scan_ms" => {
                let value = parameter(field)
                    .await?
                    .parse::<f64>()
                    .ok()
                    .filter(|ms| ms.is_finite() && *ms > 0.0)
                    .ok_or_else(|| bad("スキャン周期には正の有限値を指定してください"))?;
                upload.scan_ms = Some(value);
            }
            "initial" => {
                let value = parameter(field).await?;
                if !matches!(
                    value.as_str(),
                    "zero" | "dm" | "dm+labels" | "latch" | "latch+labels"
                ) {
                    return Err(bad("初期化方式が不正です"));
                }
                upload.initial = Some(value);
            }
            "watch" | "manual" => {
                let points = parameter(field)
                    .await?
                    .split(|c: char| c == ',' || c.is_whitespace())
                    .filter(|part| !part.is_empty())
                    .map(str::to_owned)
                    .collect();
                if key == "watch" { upload.watch = points; }
                else { upload.manual = points; }
            }
            _ => return Err(bad("未対応のアップロード項目です")),
        }
    }
    if upload.name.is_empty() {
        return Err(bad("標準GX3 (project) を指定してください"));
    }
    Ok(upload)
}
