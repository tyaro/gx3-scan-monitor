//! Design-time comparison of a saved GX3 and a FADB export.
use super::{internal, Result};
use gx3sim_reader::tag_fbs::fadb;
use serde_json::{json, Value};
use std::{fs::File, io::Read, path::Path};

pub(crate) const TAGMAP_LIMIT: usize = 16 * 1024 * 1024;

fn read_tagmap(path: &Path) -> Result<Vec<u8>> {
    let error = |err| (422, format!("FADB/TAGMAP.csv を開けません: {err}"));
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(error)?
        .take(TAGMAP_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(error)?;
    if bytes.len() > TAGMAP_LIMIT {
        return Err((413, "FADB/TAGMAP.csv は16 MiBまでです".into()));
    }
    Ok(bytes)
}

#[cfg(windows)]
fn extract_tagmap(bytes: &[u8]) -> Result<Vec<u8>> {
    use std::{fs, os::windows::process::CommandExt, path::PathBuf, process::Command};

    if !bytes.starts_with(b"MSCF") {
        return Err((422, "FADBのCABヘッダー (MSCF) が見つかりません".into()));
    }
    let root = std::env::var_os("SystemRoot")
        .ok_or_else(|| internal("SystemRoot が設定されていません"))?;
    let directory = tempfile::tempdir().map_err(internal)?;
    let source = directory.path().join("input.cab");
    let output = directory.path().join("extracted");
    fs::write(&source, bytes).map_err(internal)?;
    fs::create_dir(&output).map_err(internal)?;
    let status = Command::new(PathBuf::from(root).join("System32/expand.exe"))
        .arg("-R")
        .arg("-F:TAGMAP.csv")
        .arg(source)
        .arg(&output)
        .creation_flags(0x08000000) // CREATE_NO_WINDOW
        .output()
        .map_err(internal)?;
    let tagmap = output.join("TAGMAP.csv");
    if !status.status.success() || !tagmap.is_file() {
        return Err((
            422,
            format!("FADBからTAGMAP.csvを展開できません ({})", status.status),
        ));
    }
    read_tagmap(&tagmap)
}

#[cfg(not(windows))]
fn extract_tagmap(_bytes: &[u8]) -> Result<Vec<u8>> {
    Err((
        422,
        "FADBの直接読込みにはWindowsが必要です。展開したTAGMAP.csvを指定してください".into(),
    ))
}

pub(super) fn validate(standard: &Path, tagmap: &Path) -> Result<Value> {
    let source = read_tagmap(tagmap)?;
    let tagmap = if tagmap
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("fadb"))
    {
        extract_tagmap(&source)?
    } else {
        source
    };
    let mut report = fadb::check_bytes(standard, &tagmap).map_err(|error| (422, error))?;
    let ready = report.select_scada_read();
    let mut output = serde_json::to_value(report).map_err(internal)?;
    output["status"] = json!(if ready { "ready" } else { "rejected" });
    Ok(output)
}
