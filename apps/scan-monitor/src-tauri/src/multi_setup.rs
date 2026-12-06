use std::{
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

use reqwest::multipart::{Form, Part};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{ipc::CapabilityBuilder, AppHandle, Manager, Url, WebviewWindow};

const GX3_LIMIT: usize = 256 * 1024 * 1024;
const INPUT_LIMIT: usize = 64 * 1024;
const STATE_LIMIT: usize = 64 * 1024 * 1024;

#[derive(Default)]
pub struct ActiveOrigin(Mutex<Option<String>>);

pub fn allow(app: &AppHandle, url: &Url) -> tauri::Result<()> {
    let origin = url.origin().ascii_serialization();
    app.add_capability(
        CapabilityBuilder::new(format!("multi-setup-{}", url.port().expect("host port")))
            .webview("multi")
            .local(false)
            .remote(format!("{origin}/*"))
            .permission("allow-pick-multi-files")
            .permission("allow-validate-multi-setup")
            .permission("allow-stage-multi-setup"),
    )?;
    *app.state::<ActiveOrigin>()
        .0
        .lock()
        .expect("multi origin lock") = Some(origin);
    Ok(())
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    Projects,
    Project,
    Tree,
    Inputs,
    Checkpoint,
}

impl SourceKind {
    fn extension(self) -> &'static str {
        match self {
            Self::Projects | Self::Project | Self::Tree => "gx3",
            Self::Inputs => "txt",
            Self::Checkpoint => "gx3state",
        }
    }

    fn limit(self) -> usize {
        match self {
            Self::Projects | Self::Project | Self::Tree => GX3_LIMIT,
            Self::Inputs => INPUT_LIMIT,
            Self::Checkpoint => STATE_LIMIT,
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    path: PathBuf,
    sha256: String,
}

impl Source {
    fn name(&self) -> &str {
        self.path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("不明なファイル")
    }

    fn verify(&self, kind: SourceKind) -> Result<(), String> {
        let actual = fingerprint(&self.path, kind)?;
        if actual != self.sha256 {
            return Err(format!("ファイルが更新されています ({})", self.name()));
        }
        Ok(())
    }

    fn part(&self, kind: SourceKind, remaining: &mut usize) -> Result<Part, String> {
        let file = open_source(&self.path, kind)?;
        let limit = kind.limit().min(*remaining);
        let mut bytes = Vec::new();
        file.take(limit as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() > limit {
            return Err("ファイルの容量上限を超えています".into());
        }
        if hex::encode(Sha256::digest(&bytes)) != self.sha256 {
            return Err(format!("ファイルが更新されています ({})", self.name()));
        }
        *remaining -= bytes.len();
        Ok(Part::bytes(bytes).file_name(self.name().to_owned()))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Station {
    project: Source,
    tree: Option<Source>,
    inputs: Option<Source>,
}

impl Station {
    fn entries(&self) -> impl Iterator<Item = (&'static str, SourceKind, &Source)> {
        std::iter::once(("project", SourceKind::Project, &self.project))
            .chain(
                self.tree
                    .iter()
                    .map(|tree| ("tree", SourceKind::Tree, tree)),
            )
            .chain(
                self.inputs
                    .iter()
                    .map(|inputs| ("inputs", SourceKind::Inputs, inputs)),
            )
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Setup {
    version: u32,
    stations: Vec<Station>,
    scan_ms: f64,
    cycle_ms: u64,
    initial: String,
}

impl Setup {
    fn check_settings(&self) -> Result<(), String> {
        if self.version != 1 {
            return Err("多局試走構成のバージョンが対応範囲外です".into());
        }
        if !(2..=16).contains(&self.stations.len()) {
            return Err("標準GX3を2〜16局分指定してください".into());
        }
        if !self.scan_ms.is_finite() || self.scan_ms <= 0.0 || self.cycle_ms == 0 {
            return Err("スキャン周期とリンク周期には正の値を指定してください".into());
        }
        if !matches!(
            self.initial.as_str(),
            "zero" | "dm" | "dm+labels" | "latch" | "latch+labels"
        ) {
            return Err("初期化方式が不正です".into());
        }
        Ok(())
    }

    fn validate(&self) -> Result<Vec<String>, String> {
        self.check_settings()?;
        let mut issues = Vec::new();
        for station in &self.stations {
            for (_, kind, source) in station.entries() {
                if let Err(message) = source.verify(kind) {
                    issues.push(format!(
                        "{} · {} · {message}",
                        station.project.name(),
                        source.name()
                    ));
                }
            }
        }
        Ok(issues)
    }

    fn form(&self, checkpoint: Option<Source>) -> Result<Form, String> {
        self.check_settings()?;
        let mut form = Form::new()
            .text("scan_ms", self.scan_ms.to_string())
            .text("cycle_ms", self.cycle_ms.to_string())
            .text("initial", self.initial.clone());
        let mut gx3_bytes = GX3_LIMIT;
        for station in &self.stations {
            for (field, kind, source) in station.entries() {
                let mut input_bytes = INPUT_LIMIT;
                let remaining = if field == "inputs" {
                    &mut input_bytes
                } else {
                    &mut gx3_bytes
                };
                let part = source.part(kind, remaining).map_err(|error| {
                    format!("{} · {} · {error}", station.project.name(), source.name())
                })?;
                form = form.part(field, part);
            }
        }
        if let Some(source) = checkpoint {
            let mut state_bytes = STATE_LIMIT;
            form = form.part(
                "checkpoint",
                source.part(SourceKind::Checkpoint, &mut state_bytes)?,
            );
        }
        Ok(form)
    }
}

fn open_source(path: &Path, kind: SourceKind) -> Result<File, String> {
    if !path.is_absolute()
        || !path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case(kind.extension()))
    {
        return Err(format!(
            ".{} のファイルを指定してください",
            kind.extension()
        ));
    }
    let meta = path.metadata().map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => format!(
            "ファイルが見つかりません。移動先を選び直してください ({})",
            path.display()
        ),
        _ => format!("ファイルを読み取れません ({error})"),
    })?;
    if !meta.is_file() || meta.len() > kind.limit() as u64 {
        return Err("通常ファイルを指定してください。ファイルの容量にも上限があります".into());
    }
    File::open(path).map_err(|e| e.to_string())
}

fn fingerprint(path: &Path, kind: SourceKind) -> Result<String, String> {
    let mut source = open_source(path, kind)?.take(kind.limit() as u64 + 1);
    let mut sha = Sha256::new();
    let mut buffer = [0; 32 * 1024];
    loop {
        let read = source
            .read(&mut buffer)
            .map_err(|error| error.to_string())?;
        if read == 0 {
            break;
        }
        sha.update(&buffer[..read]);
    }
    if source.limit() == 0 {
        return Err("ファイルの容量上限を超えています".into());
    }
    Ok(hex::encode(sha.finalize()))
}

#[cfg(target_os = "macos")]
fn open_panel(kind: SourceKind) -> Result<Vec<PathBuf>, String> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSModalResponseOK, NSOpenPanel};
    use objc2_foundation::{NSArray, NSString};

    let panel = NSOpenPanel::openPanel(MainThreadMarker::new().ok_or("ファイル選択を開けません")?);
    panel.setAllowsMultipleSelection(matches!(kind, SourceKind::Projects));
    let extensions = NSArray::from_retained_slice(&[NSString::from_str(kind.extension())]);
    #[allow(deprecated)]
    panel.setAllowedFileTypes(Some(&extensions));
    if panel.runModal() != NSModalResponseOK {
        return Ok(Vec::new());
    }
    let urls = panel.URLs();
    if urls.len() > 16 {
        return Err("標準GX3を16局以内で選択してください".into());
    }
    (0..urls.len())
        .map(|index| {
            urls.objectAtIndex(index)
                .to_file_path()
                .ok_or_else(|| "ローカルファイルを指定してください".into())
        })
        .collect()
}

#[cfg(not(target_os = "macos"))]
fn open_panel(_: SourceKind) -> Result<Vec<PathBuf>, String> {
    Err("このファイル選択はmacOSで使えます".into())
}

#[tauri::command]
pub async fn pick_multi_files(
    window: WebviewWindow,
    kind: SourceKind,
) -> Result<Vec<Source>, String> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    window
        .run_on_main_thread(move || {
            let _ = sender.send(open_panel(kind));
        })
        .map_err(|e| e.to_string())?;
    let paths = receiver.await.map_err(|e| e.to_string())??;
    tauri::async_runtime::spawn_blocking(move || {
        paths
            .into_iter()
            .map(|path| {
                Ok(Source {
                    sha256: fingerprint(&path, kind)?,
                    path,
                })
            })
            .collect()
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn validate_multi_setup(setup: Setup) -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(move || setup.validate())
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn stage_multi_setup(
    origin: tauri::State<'_, ActiveOrigin>,
    setup: Setup,
    checkpoint: Option<Source>,
) -> Result<(), String> {
    let origin = origin
        .0
        .lock()
        .map_err(|e| e.to_string())?
        .clone()
        .ok_or("多局試走のローカルホストがありません")?;
    let form = tauri::async_runtime::spawn_blocking(move || setup.form(checkpoint))
        .await
        .map_err(|e| e.to_string())??;
    let response = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(180))
        .build()
        .map_err(|e| e.to_string())?
        .post(format!("{origin}/api/v1/multi/projects"))
        .header("Origin", &origin)
        .multipart(form)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !response.status().is_success() {
        let status = response.status();
        let error = response.json::<serde_json::Value>().await.ok();
        return Err(error
            .as_ref()
            .and_then(|body| body["error"].as_str())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("原本を確認できませんでした (HTTP {status})")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn source(dir: &Path, basename: &str, contents: &[u8], kind: SourceKind) -> Source {
        let path = dir.join(basename);
        fs::write(&path, contents).unwrap();
        Source {
            sha256: fingerprint(&path, kind).unwrap(),
            path,
        }
    }

    #[test]
    fn identifies_each_missing_or_changed_station_source_and_allows_reselection() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap();
        let station_a = source(&path, "IP1.gx3", b"IP1", SourceKind::Project);
        let station_b = source(&path, "IP2.gx3", b"IP2", SourceKind::Project);
        let mut setup = Setup {
            version: 1,
            scan_ms: 500.0,
            cycle_ms: 500,
            initial: "dm+labels".into(),
            stations: vec![
                Station {
                    project: station_a,
                    tree: Some(source(&path, "IP1_tree.gx3", b"tree", SourceKind::Tree)),
                    inputs: None,
                },
                Station {
                    project: station_b,
                    tree: None,
                    inputs: Some(source(&path, "IP2.txt", b"D0=1", SourceKind::Inputs)),
                },
            ],
        };
        let tree = setup.stations[0].tree.as_mut().unwrap();
        let moved = path.join("moved.gx3");
        fs::rename(&tree.path, &moved).unwrap();
        let inputs = setup.stations[1].inputs.as_ref().unwrap();
        fs::write(&inputs.path, b"D0=2").unwrap();
        let issues = setup.validate().unwrap();
        assert_eq!(issues.len(), 2);
        assert!(issues[0].starts_with("IP1.gx3 · IP1_tree.gx3 · ファイルが見つかりません"));
        assert!(issues[1].starts_with("IP2.gx3 · IP2.txt · ファイルが更新されています"));
        assert!(setup.form(None).is_err());

        setup.stations[0].tree.as_mut().unwrap().path = moved;
        let inputs = setup.stations[1].inputs.as_mut().unwrap();
        inputs.sha256 = fingerprint(&inputs.path, SourceKind::Inputs).unwrap();
        assert!(setup.validate().unwrap().is_empty());
        assert!(setup.form(None).is_ok());
    }
}
