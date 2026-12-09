//! Shared implementation for the SCAN-MONITOR, REST and MCP entry points.
pub(crate) mod api;
pub(crate) mod scada;

use gx3sim_engine::scan_boundary::{AccessUnit, DeviceRange, DeviceWrite, ScanRunner};
use gx3sim_reader::st_fb_transfer as reader;
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
};

const REPORT: &str = "成績書.md";
const PROJECT: &str = "ST_FB_生成元.gx3";
const BODY: &str = "FB_AddOne.st";
const HARNESS: &str = "ST_試験呼出し.st";
const LOG: &str = "rust.log";
const SCAN_MS: usize = 50;
const CASES: [(&str, i16, i16); 8] = [
    ("正常", 37, 38),
    ("下限", 0, 1),
    ("上限", 100, 101),
    ("下限外", -1, -1),
    ("上限外", 101, -1),
    ("INT最小", -32768, -1),
    ("INT最大", 32767, -1),
    ("正常へ復帰", 12, 13),
];

type Error = (u16, String);
type Result<T> = std::result::Result<T, Error>;

fn internal(err: impl std::fmt::Display) -> Error {
    (500, err.to_string())
}

fn artifact_name(key: &str) -> Option<&'static str> {
    match key {
        "project" => Some(PROJECT),
        "body" => Some(BODY),
        "harness" => Some(HARNESS),
        "report" => Some(REPORT),
        "log" => Some(LOG),
        _ => None,
    }
}

#[derive(Clone)]
pub(crate) struct Service {
    root: PathBuf,
}

impl Service {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub(crate) fn default_root() -> PathBuf {
        std::env::var_os("GX3_ST_FB_WORKSPACE")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("rust/target/st-fb-service"))
    }

    fn new_job(&self) -> Result<tempfile::TempDir> {
        let jobs = self.root.join("jobs");
        fs::create_dir_all(&jobs).map_err(internal)?;
        tempfile::Builder::new()
            .prefix("job-")
            .rand_bytes(24)
            .tempdir_in(jobs)
            .map_err(internal)
    }

    fn artifacts(output: &Path, keys: &[&str]) -> Value {
        let id = output.file_name().unwrap_or_default().to_string_lossy();
        Value::Object(keys.iter().filter_map(|&key| {
            let name = artifact_name(key)?;
            output.join(name).is_file().then(|| (key.into(), json!({
                "file": format!("jobs/{id}/{name}"), "url": format!("/api/v1/st-fb/jobs/{id}/{key}"),
            })))
        }).collect())
    }

    fn generate(&self) -> Result<Value> {
        let (bytes, digest) = reader::generate().map_err(internal)?;
        let job = self.new_job()?;
        let output = job.path();
        fs::write(output.join(PROJECT), bytes).map_err(internal)?;
        fs::write(output.join(BODY), reader::BODY).map_err(internal)?;
        fs::write(output.join(HARNESS), format!("{}\n", reader::HARNESS)).map_err(internal)?;
        let result = json!({"status": "awaiting_gx_works3", "job_id": output.file_name().unwrap_or_default().to_string_lossy(),
            "cpu": reader::CPU, "fb": reader::FB, "sha256": digest,
            "artifacts": Self::artifacts(output, &["project", "body", "harness"])});
        let _ = job.keep();
        Ok(result)
    }

    fn input(&self, value: &Value, extensions: &[&str]) -> Result<PathBuf> {
        let name = value
            .as_str()
            .filter(|name| {
                Path::new(name).extension().is_some_and(|extension| {
                    extensions
                        .iter()
                        .any(|ext| extension.eq_ignore_ascii_case(ext))
                }) && name.len() <= 255
                    && !name
                        .chars()
                        .any(|c| c.is_control() || "<>:\"/\\|?*".contains(c))
            })
            .ok_or_else(|| {
                (
                    400,
                    format!(
                        "inputs 内のファイル名を指定してください ({})",
                        extensions.join(", ")
                    ),
                )
            })?;
        let path = self.root.join("inputs").join(name);
        let resolved = path
            .canonicalize()
            .map_err(|_| (404, format!("inputs にファイルがありません: {name}")))?;
        if !resolved.is_file()
            || resolved.parent()
                != self
                    .root
                    .canonicalize()
                    .ok()
                    .map(|root| root.join("inputs"))
                    .as_deref()
        {
            return Err((400, "inputs の外は参照できません".into()));
        }
        Ok(resolved)
    }

    fn call(&self, operation: &str, arguments: Value) -> Result<Value> {
        let args = arguments
            .as_object()
            .ok_or((400, "JSONオブジェクトを指定してください".into()))?;
        match operation {
            "generate" if args.is_empty() => self.generate(),
            "readback" | "test"
                if args.len() == 2
                    && args.contains_key("standard")
                    && args.contains_key("compressed") =>
            {
                let standard = self.input(&args["standard"], &["gx3"])?;
                let compressed = self.input(&args["compressed"], &["gx3"])?;
                if standard == compressed {
                    return Err((
                        400,
                        "標準GX3と圧縮GX3には別のファイルを指定してください".into(),
                    ));
                }
                // Keep the exact same input bytes for readback and simulation.
                let temp = tempfile::tempdir().map_err(internal)?;
                let mut files = Vec::new();
                for (index, path) in [standard, compressed].iter().enumerate() {
                    let folder = temp.path().join(index.to_string());
                    fs::create_dir(&folder).map_err(internal)?;
                    let target = folder.join(path.file_name().unwrap_or_default());
                    fs::copy(path, &target).map_err(internal)?;
                    files.push(target);
                }
                self.call_pair(operation, &files[0], &files[1])
            }
            "validate_scada_bindings"
                if args.len() == 2
                    && args.contains_key("standard")
                    && args.contains_key("tagmap") =>
            {
                let standard = self.input(&args["standard"], &["gx3"])?;
                let tagmap = self.input(&args["tagmap"], &["fadb", "csv"])?;
                scada::validate(&standard, &tagmap)
            }
            "validate_external_if"
                if args.contains_key("standard")
                    && args.contains_key("definition")
                    && args.keys().all(|key| matches!(key.as_str(), "standard" | "definition" | "compressed")) =>
            {
                let standard = self.input(&args["standard"], &["gx3"])?;
                let definition = self.input(&args["definition"], &["json"])?;
                let tree = args.get("compressed")
                    .map(|value| self.input(value, &["gx3"]))
                    .transpose()?;
                crate::external_if::check(&standard, &definition, tree.as_deref())
                    .map_err(|message| (422, message))
            }
            _ => Err((400, "操作または引数が不正です".into())),
        }
    }

    fn call_pair(&self, operation: &str, standard: &Path, compressed: &Path) -> Result<Value> {
        let checked = reader::readback(standard, compressed);
        if operation == "readback" {
            let mut result =
                serde_json::to_value(checked.map_err(|error| (422, error))?).map_err(internal)?;
            result["status"] = json!("ready");
            return Ok(result);
        }
        let job = self.new_job()?;
        let output = job.path();
        let mut report = format!(
            "# ST FB移植試験成績書\n\n対象は {} の `{}`。\n\n",
            reader::CPU,
            reader::FB
        );
        let mut cases = Vec::new();
        let mut diagnostic = None;
        let mut log = String::new();
        let (status, verdict) = match &checked {
            Ok(read) => {
                let std_name = standard.file_name().unwrap_or_default().to_string_lossy();
                let cmp_name = compressed.file_name().unwrap_or_default().to_string_lossy();
                let version = read.gx_works3_version.as_deref().unwrap_or("不明");
                report.push_str(&format!("- 標準GX3 `{std_name}` SHA-256 `{}`\n- 圧縮GX3 `{cmp_name}` SHA-256 `{}`\n- GX Works3（圧縮GX3の保存情報）`{version}`\n- 読戻し `{}`、対応MIL {} 行。スキャン実行のST呼出しを確認。\n- 試走条件 Rustホスト、{SCAN_MS} ms周期、ゼロ初期化、演算異常時停止、1局。\n\n", read.standard_sha256, read.compressed_sha256, read.st_member, read.mil_rows));
                report.push_str("| ケース | END | 時刻 ms | 入力指定 | 入力実測 | 出力期待 | 出力実測 | 判定 |\n| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |\n");
                match trial(standard, compressed, &mut report, &mut log, &mut cases) {
                    Ok(true) => ("passed", "合格"),
                    Ok(false) => ("failed", "不合格"),
                    Err(reason) => {
                        diagnostic = Some(reason);
                        ("error", "試走中断")
                    }
                }
            }
            Err(reason) => {
                diagnostic = Some(reason.clone());
                ("rejected", "読戻し不可")
            }
        };
        if let Some(reason) = &diagnostic {
            report.push_str(&format!("\n中断条件 {reason}\n"));
        }
        report.push_str(&format!("\n総合判定 **{verdict}**\n"));
        if cfg!(windows) {
            report = report.replace('\n', "\r\n");
        }
        fs::write(output.join(REPORT), report).map_err(internal)?;
        if !log.is_empty() {
            fs::write(output.join(LOG), log).map_err(internal)?;
        }
        let result = json!({"status": status, "cases": cases, "readback": checked.ok(), "error": diagnostic,
            "job_id": output.file_name().unwrap_or_default().to_string_lossy(), "artifacts": Self::artifacts(output, &["report", "log"])});
        let _ = job.keep();
        Ok(result)
    }

    fn artifact(&self, job: &str, key: &str) -> Result<(PathBuf, &'static str)> {
        let valid = job
            .strip_prefix("job-")
            .is_some_and(|id| id.len() == 24 && id.bytes().all(|b| b.is_ascii_alphanumeric()))
            || job.len() == 32 && job.bytes().all(|b| b.is_ascii_hexdigit());
        let missing = || (404, "成果物が見つかりません。".into());
        let name = artifact_name(key).filter(|_| valid).ok_or_else(missing)?;
        let path = self.root.join("jobs").join(job).join(name);
        let expected = self
            .root
            .canonicalize()
            .map_err(|_| missing())?
            .join("jobs")
            .join(job)
            .join(name);
        if !path.is_file() || path.canonicalize().ok().as_ref() != Some(&expected) {
            return Err(missing());
        }
        Ok((path, name))
    }
}

fn trial(
    standard: &Path,
    compressed: &Path,
    report: &mut String,
    log: &mut String,
    rows: &mut Vec<Value>,
) -> std::result::Result<bool, String> {
    use std::fmt::Write;
    let options = gx3sim_reader::Options {
        scans: CASES.len() as u64,
        scan_ms: SCAN_MS as f64,
        operation_error: "stop".into(),
        tree_from: Some(compressed.into()),
        ..Default::default()
    };
    let (_, ir) = gx3sim_reader::convert(standard, &options)?;
    let mut runner = ScanRunner::new(gx3sim_engine::Engine::new(&ir).map_err(|e| e.to_string())?);
    let area = "D".to_owned();
    let range = DeviceRange {
        area: area.clone(),
        start: 5100,
        points: 2,
        unit: AccessUnit::Word,
    };
    let mut passed = true;
    for (scan, (name, input, expected)) in CASES.into_iter().enumerate() {
        let write = DeviceWrite {
            area: area.clone(),
            start: 5100,
            unit: AccessUnit::Word,
            values: vec![input as u16],
        };
        let (end, readings) = runner
            .scan_observed_with_inputs(&[write], std::slice::from_ref(&range))
            .map_err(|e| e.to_string())?;
        if end.scan != scan {
            return Err(format!("END番号が不一致: {} / {scan}", end.scan));
        }
        let values = readings
            .into_iter()
            .next()
            .ok_or("END監視値がありません")?
            .map_err(|e| e.to_string())?;
        let [observed, actual] = values.as_slice() else {
            return Err("END監視点数が不正です".into());
        };
        let (observed, actual) = (*observed as i16, *actual as i16);
        let ok = input == observed && actual == expected;
        let time = scan * SCAN_MS;
        passed &= ok;
        let _ = writeln!(
            report,
            "| {name} | {scan} | {time} | {input} | {observed} | {expected} | {actual} | {} |",
            if ok { "合格" } else { "不合格" }
        );
        let ns = time * 1_000_000;
        let _ = writeln!(log, "PLC Transfer END {ns} {scan} {}\nWATCH Transfer {ns} {scan} D5100 {}\nWATCH Transfer {ns} {scan} D5101 {}", runner.end_digest().map_err(|e| e.to_string())?, observed as u16, actual as u16);
        rows.push(json!({"name":name,"end":scan,"time_ms":time,"input_expected":input,"input_actual":observed,"output_expected":expected,"output_actual":actual,"passed":ok}));
    }
    Ok(passed)
}

pub(crate) use api::run;
