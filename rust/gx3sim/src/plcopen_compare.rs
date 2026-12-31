//! Compare the two executable representations against one scan definition.
use crate::{monitor::Point, project_input};
use gx3sim_engine::{scan_boundary::ScanRunner, Engine};
use gx3sim_ir::{plcopen::Step, TrialIr};
use gx3sim_reader::{
    device,
    plcopen::{self, ReadbackHashes},
    Options,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    ffi::OsString,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};

const DEFINITION_LIMIT: u64 = 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Definition {
    sha256: ReadbackHashes,
    scans: u64,
    scan_ms: f64,
    #[serde(default)]
    set: Vec<String>,
    #[serde(default)]
    set_at: Vec<String>,
    watches: Vec<Watch>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Watch {
    point: String,
    expected: Option<Vec<Value>>,
}

struct Failure {
    stage: &'static str,
    detail: Value,
}

impl Failure {
    fn message(stage: &'static str, reason: impl AsRef<str>) -> Self {
        Self {
            stage,
            detail: json!({"reason":reason.as_ref()}),
        }
    }
}

pub(crate) fn run(args: impl Iterator<Item = OsString>) -> Result<(), String> {
    let paths = args.map(PathBuf::from).collect::<Vec<_>>();
    let (files, output) = match paths.as_slice() {
        [files @ .., output] if files.len() == 4 => (files, Some(output)),
        files => (files, None),
    };
    let [xml, standard, compressed, definition] = files else {
        return Err(crate::USAGE.into());
    };
    let report = trial_report(xml, standard, compressed, definition);
    match output {
        // The state of the comparison is kept even when it failed.
        Some(output) => {
            let text = serde_json::to_string_pretty(&report).map_err(|err| err.to_string())?;
            // The files are compared again after a failure, so an earlier result gives way.
            crate::save_over(output, text.as_bytes(), |old| {
                serde_json::from_slice::<Value>(old).is_ok_and(|old| {
                    old["format"] == report["format"] && old["version"] == report["version"]
                })
            })?;
            let shown = json!({"status": report["status"]});
            println!("{}", serde_json::to_string_pretty(&shown).map_err(|err| err.to_string())?);
        }
        None => println!("{}", serde_json::to_string_pretty(&report).map_err(|err| err.to_string())?),
    }
    if report["status"] == "matched" {
        Ok(())
    } else {
        let failure = &report["first_failure"];
        let reason = failure["detail"]["reason"].as_str();
        Err(format!(
            "PLCopen XML照合に失敗しました（{}）{}",
            failure["stage"].as_str().unwrap_or("不明"),
            reason.map_or_else(String::new, |reason| format!(": {reason}"))
        ))
    }
}

/// Puts the hashes of the files that are compared into a definition, and leaves the rest of its
/// text as it was written.
pub(crate) fn set_hashes(args: impl Iterator<Item = OsString>) -> Result<(), String> {
    let paths = args.map(PathBuf::from).collect::<Vec<_>>();
    let [xml, standard, compressed, definition] = paths.as_slice() else {
        return Err(crate::USAGE.into());
    };
    let hash = |path: &PathBuf| -> Result<String, String> {
        let bytes = std::fs::read(path).map_err(|err| format!("{}: {err}", path.display()))?;
        Ok(digest(&bytes))
    };
    let hashes = json!({"xml": hash(xml)?, "standard": hash(standard)?, "compressed": hash(compressed)?});
    let name = definition.display();
    let text = std::fs::read_to_string(definition).map_err(|err| format!("{name}: {err}"))?;
    let new = with_hashes(&text, &hashes).map_err(|err| format!("{name}: {err}"))?;
    crate::save_over(definition, new.as_bytes(), |old| old == text.as_bytes())?;
    let shown = json!({"definition": definition, "sha256": hashes});
    println!("{}", serde_json::to_string_pretty(&shown).map_err(|err| err.to_string())?);
    Ok(())
}

fn with_hashes(text: &str, hashes: &Value) -> Result<String, String> {
    const KEY: &str = "\"sha256\"";
    let mut wanted: Value = serde_json::from_str(text).map_err(|err| err.to_string())?;
    if !wanted["sha256"].is_object() {
        return Err("試験定義に `\"sha256\": {}` を書いてください".into());
    }
    wanted["sha256"] = hashes.clone();
    // The key is followed by a colon, which tells it from a text that reads the same.
    let new = text.match_indices(KEY).find_map(|(at, _)| {
        let value = text[at + KEY.len()..].trim_start().strip_prefix(':')?.trim_start();
        let start = text.len() - value.len();
        let end = start + value.starts_with('{').then(|| value.find('}'))?? + 1;
        let new = format!("{}{hashes}{}", &text[..start], &text[end..]);
        (serde_json::from_str::<Value>(&new).ok()? == wanted).then_some(new)
    });
    new.ok_or_else(|| "`sha256` の場所が分かりません".into())
}

fn digest(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(crate) fn trial_report(
    xml: &Path,
    standard: &Path,
    compressed: &Path,
    definition: &Path,
) -> Value {
    let mut report = json!({"format":"gx3sim.plcopen-compare","version":1,"ends":[]});
    let result = compare(xml, standard, compressed, definition, &mut report);
    match result {
        Ok(()) => report["status"] = json!("matched"),
        Err(ref failure) => {
            report["status"] = json!(if failure.stage == "compare" {
                "mismatch"
            } else {
                "failed"
            });
            report["first_failure"] = json!({"stage":failure.stage,"detail":failure.detail});
        }
    }
    report
}

fn read_definition(path: &Path) -> Result<(Definition, String), String> {
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(|e| e.to_string())?
        .take(DEFINITION_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > DEFINITION_LIMIT {
        return Err("試験定義は1 MiBまでです".into());
    }
    let definition = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    Ok((definition, digest(&bytes)))
}

fn compare(
    xml: &Path,
    standard: &Path,
    compressed: &Path,
    definition: &Path,
    report: &mut Value,
) -> Result<(), Failure> {
    let (case, digest) =
        read_definition(definition).map_err(|e| Failure::message("definition", e))?;
    report["definition_sha256"] = json!(digest);
    let (options, period, points) =
        settings(&case).map_err(|e| Failure::message("definition", e))?;
    report["conditions"] = json!({
        "initial":options.initial, "operation_error":options.operation_error,
        "scans":options.scans, "scan_ms":options.scan_ms, "inputs":options.inputs,
        "timed_inputs":options.timed_inputs, "watch":points.iter().map(|point| &point.name).collect::<Vec<_>>()
    });

    let readback =
        plcopen::readback(xml, standard, compressed, &case.sha256).map_err(|error| Failure {
            stage: "readback",
            detail: json!(error),
        })?;
    report["readback"] = json!(readback);
    let (source_json, source) =
        plcopen::convert(xml, &options).map_err(|e| Failure::message("xml_prepare", e))?;
    let target_options = Options {
        tree_from: Some(compressed.to_owned()),
        ..options
    };
    let (target_json, target) = gx3sim_reader::convert(standard, &target_options)
        .map_err(|e| Failure::message("gx3_prepare", e))?;
    if source.source.sha256 != readback.sha256.xml
        || target.source.sha256 != readback.sha256.standard
        || target.source.tree_sha256.as_deref() != Some(&readback.sha256.compressed)
    {
        return Err(Failure::message(
            "prepare",
            "読戻し後に入力ファイルが変更されました",
        ));
    }
    for field in [
        "initial",
        "clock",
        "scan_ms",
        "scans",
        "operation_error",
        "inputs",
        "timed_inputs",
    ] {
        if source_json["trial"][field] != target_json["trial"][field] {
            return Err(Failure::message(
                "prepare",
                format!("試走条件が一致しません: {field}"),
            ));
        }
    }
    if !target.plan.not_run.is_empty() || !target.plan.skipped_programs.is_empty() {
        return Err(Failure {
            stage: "gx3_prepare",
            detail: json!({"reason":"未実行のプログラムがあります",
                "not_run":target.plan.not_run,"skipped_programs":target.plan.skipped_programs}),
        });
    }
    let ranges = points.iter().map(|p| p.range.clone()).collect::<Vec<_>>();
    let pou_names = points
        .iter()
        .map(|point| writers(&source, point))
        .collect::<Vec<_>>();
    report["watch_pou_candidates"] = json!(points
        .iter()
        .zip(&pou_names)
        .map(|(point, names)| (&point.name, names))
        .collect::<std::collections::BTreeMap<_, _>>());
    let start = |ir, stage| {
        Engine::new(ir)
            .map(ScanRunner::new)
            .map_err(|e| Failure::message(stage, e))
    };
    let mut source = start(&source, "xml_prepare")?;
    let mut target = start(&target, "gx3_prepare")?;

    let ends = report["ends"]
        .as_array_mut()
        .expect("initialized ends array");
    let mut first_failure = None;
    for scan in 0..case.scans {
        let time_ns = period.as_nanos() as u64 * scan;
        let observe = |runner: &mut ScanRunner, stage| {
            runner.scan_observed(&ranges).map_err(|error| Failure {
                stage,
                detail: json!({"end":scan,"virtual_time_ns":time_ns,"reason":error}),
            })
        };
        let observed = observe(&mut source, "xml_scan")
            .and_then(|xml| observe(&mut target, "gx3_scan").map(|gx3| (xml, gx3)));
        let ((xml_end, xml_values), (gx3_end, gx3_values)) = match observed {
            Ok(pair) => pair,
            Err(error) => return Err(first_failure.unwrap_or(error)),
        };
        let end_of =
            |end: usize| json!({"end":end,"virtual_time_ns":period.as_nanos() as u64 * end as u64});
        if xml_end.scan as u64 != scan || gx3_end.scan as u64 != scan {
            return Err(Failure {
                stage: "compare",
                detail: json!({"reason":"ENDが一致しません","xml":end_of(xml_end.scan),"gx3":end_of(gx3_end.scan)}),
            });
        }
        let mut values = Vec::with_capacity(points.len());
        for (index, ((point, xml), gx3)) in
            points.iter().zip(xml_values).zip(gx3_values).enumerate()
        {
            let xml = point.value(xml);
            let gx3 = point.value(gx3);
            let expected = case.watches[index]
                .expected
                .as_ref()
                .map(|v| &v[scan as usize]);
            let reason = if xml.get("reason").is_some() || gx3.get("reason").is_some() {
                Some("watch_error")
            } else if xml != gx3 {
                Some("xml_gx3_difference")
            } else if expected.is_some_and(|value| !same_expected(point, &xml["value"], value)) {
                Some("unexpected_value")
            } else {
                None
            };
            if let Some(reason) = reason.filter(|_| first_failure.is_none()) {
                first_failure = Some(Failure {
                    stage: "compare",
                    detail: json!({
                        "reason":reason,"end":scan,"virtual_time_ns":time_ns,"point":point.name,
                        "pou_candidates":pou_names[index],"xml":xml,"gx3":gx3,"expected":expected
                    }),
                });
            }
            values.push(json!({"xml":xml,"gx3":gx3,"expected":expected}));
        }
        ends.push(json!({
            "end":scan,"virtual_time_ns":time_ns,"reads":values,
            "xml_operation_warnings":xml_end.operation_warnings,"gx3_operation_warnings":gx3_end.operation_warnings
        }));
        if first_failure.is_none()
            && (xml_end.operation_warnings.count > 0 || gx3_end.operation_warnings.count > 0)
        {
            first_failure = Some(Failure {
                stage: "compare",
                detail: json!({
                    "reason":"operation_warnings","end":scan,"virtual_time_ns":time_ns,
                    "xml":xml_end.operation_warnings,"gx3":gx3_end.operation_warnings
                }),
            });
        }
    }
    first_failure.map_or(Ok(()), Err)
}

fn settings(case: &Definition) -> Result<(Options, Duration, Vec<Point>), String> {
    let period = Duration::try_from_secs_f64(case.scan_ms / 1000.0)
        .ok()
        .filter(|d| !d.is_zero())
        .ok_or("スキャン周期が範囲外です")?;
    if !(1..=1000).contains(&case.scans)
        || period.as_nanos().saturating_mul(case.scans.into()) > u64::MAX.into()
        || !(1..=128).contains(&case.watches.len())
    {
        return Err(
            "スキャン数は1～1000、監視点は1～128点とし、仮想時刻をu64の範囲内にしてください".into(),
        );
    }
    let mut options = Options {
        scans: case.scans,
        scan_ms: case.scan_ms,
        operation_error: "stop".into(),
        ..Options::default()
    };
    for (flag, inputs) in [("--set", &case.set), ("--set-at", &case.set_at)] {
        for input in inputs {
            project_input::setting(&mut options, flag, input)?;
        }
    }
    for input in options.inputs.iter().chain(&options.timed_inputs) {
        let operand = input["operand"].as_str().unwrap_or_default();
        if device::parse(operand).is_none()
            || input
                .get("start_ms")
                .and_then(Value::as_f64)
                .is_some_and(|ms| ms > case.scan_ms * (case.scans - 1) as f64)
        {
            return Err(format!(
                "共通入力には試走範囲内のデバイス番地を指定してください: {operand}"
            ));
        }
    }
    let mut names = BTreeSet::new();
    let mut points = Vec::new();
    for watch in &case.watches {
        let point = Point::parse(&watch.point)?;
        if !names.insert(point.name.clone()) {
            return Err(format!("監視点が重複しています: {}", point.name));
        }
        if let Some(values) = &watch.expected {
            if values.len() as u64 != case.scans || values.iter().any(|v| point.write(v).is_err()) {
                return Err(format!("期待値の件数または型が不正です: {}", point.name));
            }
        }
        points.push(point);
    }
    Ok((options, period, points))
}

fn same_expected(point: &Point, actual: &Value, expected: &Value) -> bool {
    point
        .write(expected)
        .is_ok_and(|write| point.value(Ok(write.values))["value"] == *actual)
}

fn writers(source: &TrialIr, point: &Point) -> Vec<String> {
    fn writes(steps: &[Step], point: &Point) -> bool {
        steps.iter().any(|step| match step {
            Step::Assign { target, .. } => device::parse(&target.name).is_some_and(|dev| {
                dev.area == point.range.area
                    && dev
                        .address
                        .checked_sub(point.range.start)
                        .is_some_and(|offset| (offset as usize) < point.range.points)
            }),
            Step::If { yes, no, .. } => writes(yes, point) || writes(no, point),
            // Only labels have elements, and an XML with bits is not compared.
            Step::AssignElement { .. }
            | Step::AssignBit { .. }
            | Step::Interrupts { .. }
            | Step::ReadClock { .. }
            | Step::Exit => false,
            Step::For { body, .. } => writes(body, point),
            Step::Case { arms, otherwise, .. } => {
                arms.iter().any(|(_, body)| writes(body, point)) || writes(otherwise, point)
            }
        })
    }
    source
        .plcopen
        .iter()
        .flatten()
        .zip(&source.plan.sheets)
        .filter(|(sheet, _)| writes(&sheet.steps, point))
        .filter_map(|(_, plan)| plan.block_name.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hashes_go_into_a_definition_and_the_rest_stays() {
        let hashes = json!({"xml": "a", "standard": "b", "compressed": "c"});
        let text = "{\r\n  \"scans\": 2,\r\n  \"sha256\" : {\r\n \"xml\": \"\"\r\n},\r\n  \"set\": [\"sha256\"]\r\n}\r\n";
        let filled = with_hashes(text, &hashes).unwrap();
        assert_eq!(filled, text.replace("{\r\n \"xml\": \"\"\r\n}", &hashes.to_string()));
        // Again after the files were made again.
        assert_eq!(with_hashes(&filled, &hashes).unwrap(), filled);
        for wrong in ["{}", "[]", "{\"sha256\": \"\"}", "not json"] {
            assert!(with_hashes(wrong, &hashes).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_result_gives_way_to_the_next_one_but_another_file_does_not() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name);
        std::fs::write(path("case.json"), "{}").unwrap();
        let compare = || {
            let names = ["x.xml", "s.gx3", "c.gx3", "case.json", "out.json"];
            run(names.iter().map(|name| path(name).into_os_string())).unwrap_err()
        };
        let first = compare();
        assert!(first.contains("（definition）: "), "{first}");
        assert_eq!(compare(), first);
        for other in ["{\"mine\": 1}", "{\"format\": \"gx3sim.plcopen-compare\", \"version\": 2}"] {
            std::fs::write(path("out.json"), other).unwrap();
            assert_ne!(compare(), first);
            assert_eq!(std::fs::read_to_string(path("out.json")).unwrap(), other);
        }
    }

    /// A file that others may only read can not be replaced, which stands for a failed save.
    #[cfg(windows)]
    #[test]
    fn what_was_there_stays_when_the_new_file_can_not_be_saved() {
        use std::os::windows::fs::OpenOptionsExt;
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name);
        let held = |name: &str| std::fs::OpenOptions::new().read(true).share_mode(1).open(path(name)).unwrap();
        let arguments = |names: &[&str]| names.iter().map(|name| path(name).into_os_string()).collect::<Vec<_>>();
        for name in ["x.xml", "s.gx3", "c.gx3"] {
            std::fs::write(path(name), name).unwrap();
        }
        let case = "{\"sha256\": {}, \"scans\": 3}";
        std::fs::write(path("case.json"), case).unwrap();
        let fill = || set_hashes(arguments(&["x.xml", "s.gx3", "c.gx3", "case.json"]).into_iter());
        let hold = held("case.json");
        assert!(fill().is_err());
        assert_eq!(std::fs::read_to_string(path("case.json")).unwrap(), case);
        drop(hold);
        fill().unwrap();
        assert_ne!(std::fs::read_to_string(path("case.json")).unwrap(), case);

        let compare = || run(arguments(&["x.xml", "s.gx3", "c.gx3", "case.json", "out.json"]).into_iter());
        compare().unwrap_err();
        let report = std::fs::read(path("out.json")).unwrap();
        std::fs::write(path("case.json"), "{}").unwrap();
        let hold = held("out.json");
        compare().unwrap_err();
        assert_eq!(std::fs::read(path("out.json")).unwrap(), report);
        drop(hold);
        compare().unwrap_err();
        assert_ne!(std::fs::read(path("out.json")).unwrap(), report);
        // Nothing half written is left behind.
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 5);
    }
}
