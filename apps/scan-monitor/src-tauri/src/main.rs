#![cfg_attr(windows, windows_subsystem = "windows")]

mod multi_setup;

use std::{
    io::{self, BufRead, BufReader},
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};
use tauri::{
    menu::{Menu, MenuItem, Submenu},
    webview::{DownloadEvent, NewWindowResponse},
    AppHandle, Manager, RunEvent, Url, WebviewUrl, WebviewWindowBuilder, WindowEvent,
};

const CLOSE_EVENT: &str = "window.dispatchEvent(new Event('scan-monitor:close'));";

#[derive(Clone, Copy)]
enum Mode {
    Single,
    Multi,
}

impl Mode {
    fn label(self) -> &'static str {
        match self {
            Self::Single => "single",
            Self::Multi => "multi",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Single => "SCAN-monitor · 単局試走",
            Self::Multi => "SCAN-monitor · 多局試走",
        }
    }
}

struct Host {
    child: Child,
    _parent_pipe: ChildStdin,
}

impl Host {
    fn start(
        binary: &Path,
        assets: &Path,
        mode: Mode,
        workspace: &Path,
    ) -> Result<(Self, Url), Box<dyn std::error::Error>> {
        let mut command = Command::new(binary);
        command.env("GX3_ST_FB_WORKSPACE", workspace);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        command.arg("--monitor");
        if matches!(mode, Mode::Multi) {
            command.arg("--multi");
        }
        let mut child = command
            .args(["--open-attached", "--assets"])
            .arg(assets)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut host = Self {
            _parent_pipe: child.stdin.take().expect("piped stdin"),
            child,
        };
        let mut output = BufReader::new(
            host.child
                .stdout
                .take()
                .ok_or("ホストの出力を取得できません")?,
        );
        let (sender, receiver) = mpsc::sync_channel(1);
        thread::spawn(move || {
            let mut line = String::new();
            let _ = sender.send(output.read_line(&mut line).map(|_| line));
            let _ = io::copy(&mut output, &mut io::sink());
        });
        let line = receiver.recv_timeout(Duration::from_secs(10))??;
        let url = Url::parse(
            line.trim_end()
                .strip_prefix("SCAN-monitor ")
                .ok_or("ローカルホストを起動できません")?,
        )?;
        if url.scheme() != "http"
            || url.host_str() != Some("127.0.0.1")
            || url.port().is_none()
            || url.path() != "/"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err("ローカルホストの起動URLが不正です".into());
        }
        println!("SCAN-monitor {url}");
        Ok((host, url))
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[cfg(target_os = "macos")]
fn choose_destination(destination: &mut std::path::PathBuf) -> bool {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSModalResponseOK, NSSavePanel};
    use objc2_foundation::NSString;

    let Some(main_thread) = MainThreadMarker::new() else {
        return false;
    };
    let Some(filename) = destination.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let panel = NSSavePanel::savePanel(main_thread);
    panel.setCanCreateDirectories(true);
    panel.setNameFieldStringValue(&NSString::from_str(filename));
    if panel.runModal() != NSModalResponseOK {
        return false;
    }
    let Some(path) = panel.URL().and_then(|url| url.to_file_path()) else {
        return false;
    };
    *destination = path;
    true
}

#[cfg(windows)]
fn choose_destination(destination: &mut std::path::PathBuf) -> bool {
    // Use WebView2's download location, preserving an existing file with the same name.
    let (Some(folder), Some(stem)) = (destination.parent(), destination.file_stem()) else {
        return false;
    };
    if !destination.is_absolute() || !folder.is_dir() {
        return false;
    }
    if !destination.exists() {
        return true;
    }
    for number in 1..=999 {
        let mut name = stem.to_os_string();
        name.push(format!(" ({number})"));
        if let Some(extension) = destination.extension() {
            name.push(".");
            name.push(extension);
        }
        let candidate = folder.join(name);
        if !candidate.exists() {
            *destination = candidate;
            return true;
        }
    }
    false
}

fn open_window(app: &AppHandle, mode: Mode) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(window) = app.get_webview_window(mode.label()) {
        window.unminimize()?;
        window.set_focus()?;
        return Ok(());
    }
    let resources = app.path().resource_dir()?;
    let assets = resources.join("ui");
    let binary = std::env::current_exe()?
        .with_file_name(format!("gx3sim{}", std::env::consts::EXE_SUFFIX));
    let workspace = match std::env::var_os("GX3_ST_FB_WORKSPACE") {
        Some(path) => std::path::PathBuf::from(path),
        None => app.path().app_local_data_dir()?.join("st-fb"),
    };
    let (mut host, url) = Host::start(&binary, &assets, mode, &workspace)?;
    let origin = url.origin();
    let multi = matches!(mode, Mode::Multi);
    if multi {
        multi_setup::allow(app, &url)?;
    }
    let download_origin = origin.clone();
    let window = WebviewWindowBuilder::new(app, mode.label(), WebviewUrl::External(url))
        .title(mode.title())
        .inner_size(1440.0, 900.0)
        .min_inner_size(720.0, 560.0)
        .initialization_script("window.__SCAN_MONITOR_DESKTOP__ = true;")
        .on_navigation(move |target| {
            target.origin() == origin && (!multi || matches!(target.path(), "/" | "/multi"))
        })
        .on_new_window(|_, _| NewWindowResponse::Deny);
    #[cfg(any(target_os = "macos", windows))]
    let window = window.on_download(move |webview, event| {
        let (url, result) = match event {
            DownloadEvent::Requested { url, destination } => {
                if url.scheme() != "blob" || url.origin() != download_origin {
                    return false;
                }
                if choose_destination(destination) {
                    return true;
                }
                (url, "cancelled")
            }
            DownloadEvent::Finished { url, success, .. } => {
                (url, if success { "saved" } else { "failed" })
            }
            _ => return true,
        };
        let detail = serde_json::json!({ "url": url.as_str(), "result": result });
        let _ = webview.eval(format!(
            "window.dispatchEvent(new CustomEvent('scan-monitor:download', {{detail:{detail}}}));"
        ));
        result != "cancelled"
    });
    let window = window.build()?;

    let webview = window.clone();
    window.on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            let _ = webview.eval(CLOSE_EVENT);
        }
    });

    thread::spawn(move || {
        match host.child.wait() {
            Ok(status) if status.success() => {}
            result => eprintln!("{}: ホストが異常終了しました ({result:?})", mode.title()),
        }
        let _ = window.destroy();
    });
    Ok(())
}

fn main() {
    let app = tauri::Builder::default()
        .manage(multi_setup::ActiveOrigin::default())
        .invoke_handler(tauri::generate_handler![
            multi_setup::pick_multi_files,
            multi_setup::validate_multi_setup,
            multi_setup::stage_multi_setup,
        ])
        .menu(|app| {
            let menu = if cfg!(target_os = "macos") { Menu::default(app)? } else { Menu::new(app)? };
            let close = MenuItem::with_id(app, "close-run", "この試走を閉じる", true, Some("CmdOrCtrl+W"))?;
            let single = MenuItem::with_id(app, "single", "単局試走を開く", true, None::<&str>)?;
            let multi = MenuItem::with_id(app, "multi", "多局試走を開く", true, None::<&str>)?;
            menu.append(&Submenu::with_items(app, "ファイル", true, &[&close])?)?;
            menu.append(&Submenu::with_items(app, "試走", true, &[&single, &multi])?)?;
            Ok(menu)
        })
        .on_menu_event(|app, event| {
            let mode = match event.id().as_ref() {
                "close-run" => {
                    let windows = app.webview_windows();
                    let current = windows.values().find(|window| window.is_focused().unwrap_or(false))
                        .or_else(|| if windows.len() == 1 { windows.values().next() } else { None });
                    if let Some(window) = current {
                        let _ = window.close();
                    }
                    return;
                }
                "single" => Mode::Single,
                "multi" => Mode::Multi,
                _ => return,
            };
            if let Err(error) = open_window(app, mode) {
                eprintln!("{}: {error}", mode.title());
            }
        })
        .setup(|app| {
            let mode = if std::env::args_os().any(|arg| arg == "--multi") {
                Mode::Multi
            } else {
                Mode::Single
            };
            open_window(app.handle(), mode)
        })
        .build(tauri::generate_context!())
        .expect("SCAN-monitorの起動に失敗しました");

    app.run(|handle, event| {
        if let RunEvent::ExitRequested {
            code: None, api, ..
        } = event
        {
            let windows = handle.webview_windows();
            if !windows.is_empty() {
                api.prevent_exit();
                for window in windows.values() {
                    let _ = window.eval(CLOSE_EVENT);
                }
            }
        }
    });
}
