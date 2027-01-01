//! Settings and exports for the native GX3 input path.
use gx3sim_reader::Options;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;

/// What a saved state has to match: the original, its companion and the settings of the trial.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Profile {
    /// Written in the states that this version saves. Version 0.3.0 refuses those of a GX3, whose timers it would
    /// count differently. The IR of an IEC XML trial has gained nothing, so both profiles are the same there.
    pub(crate) current: [u8; 32],
    /// The one that version 0.3.0 wrote for the same trial.
    v0_3_0: [u8; 32],
}

impl Profile {
    pub(crate) fn accepts(&self, saved: &[u8; 32]) -> bool {
        [self.current, self.v0_3_0].contains(saved)
    }
}

/// Takes out of the IR what version 0.3.0 did not write. All of it is derived from the same GX3, whose SHA-256 stays.
/// A new entry of the IR that the trials of that version have too belongs here.
fn as_v0_3_0(ir: &mut Value) {
    // Only out of the lists of operators: an FB, which is an entry by its name, may have any of these names.
    fn strip_read_positions(value: &mut Value) {
        match value {
            Value::Array(items) => items.iter_mut().for_each(strip_read_positions),
            Value::Object(entries) => {
                let operators = entries.get_mut("operators").and_then(Value::as_array_mut);
                for operator in operators.into_iter().flatten().filter_map(Value::as_object_mut) {
                    operator.remove("read_positions");
                }
                entries.values_mut().for_each(strip_read_positions);
            }
            _ => {}
        }
    }
    let strip = |bodies: Option<&mut Value>, place: &str, key: &str| {
        for body in bodies.and_then(Value::as_object_mut).into_iter().flat_map(|bodies| bodies.values_mut()) {
            if let Some(entries) = body.pointer_mut(place).and_then(Value::as_object_mut) {
                entries.remove(key);
            }
        }
    };
    if let Some(root) = ir.as_object_mut() {
        root.remove("short_strings");
        root.remove("register_file");
    }
    strip(ir.pointer_mut("/fbd/st/functions"), "/definition", "devices");
    strip(ir.pointer_mut("/fbd/ld_fbs"), "", "macro_type");
    for part in ["st", "fbd"] {
        if let Some(part) = ir.get_mut(part) {
            strip_read_positions(part);
        }
    }
}

pub(crate) fn checkpoint_profile(
    ir: &mut serde_json::Value,
    manual: &[&str],
) -> Result<Profile, String> {
    struct HashWriter(Sha256);
    impl Write for HashWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.update(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    // A name assigned during upload is display-only. The original SHA-256,
    // companion SHA-256, effective run settings and bindings are in the IR.
    ir["source"]["name"] = serde_json::Value::Null;
    // The model is derived from the same GX3, and older checkpoints predate it.
    if let Some(source) = ir["source"].as_object_mut() {
        source.remove("cpu_model");
    }
    // Latch ranges and retained labels are derived from the already hashed GX3. They apply to a
    // CPU restart, while checkpoint resume restores the entire saved state.
    if let Some(root) = ir.as_object_mut() {
        root.remove("latch_ranges");
        root.remove("retained_labels");
    }
    fn strip_trace(rows: &mut Value) {
        for row in rows.as_array_mut().into_iter().flatten() {
            if let Some(binding) = row.get_mut("binding").and_then(Value::as_object_mut) {
                binding.remove("trace_logic");
            }
        }
    }
    // Diagram pin identities are observation metadata, so older run states can
    // still be opened with the same executable project and trial settings.
    if let Some(fbd) = ir.get_mut("fbd").and_then(Value::as_object_mut) {
        if let Some(sheets) = fbd.get_mut("sheets") {
            strip_trace(sheets);
        }
        for section in ["functions", "fb_bodies"] {
            if let Some(bodies) = fbd.get_mut(section).and_then(Value::as_object_mut) {
                for body in bodies.values_mut() {
                    if let Some(rows) = body.get_mut("rows") {
                        strip_trace(rows);
                    }
                }
            }
        }
    }
    let hash = |ir: &Value| -> Result<[u8; 32], String> {
        let mut hasher = HashWriter(Sha256::new());
        serde_json::to_writer(&mut hasher, &(ir, manual)).map_err(|error| error.to_string())?;
        Ok(hasher.0.finalize().into())
    };
    let current = hash(ir)?;
    as_v0_3_0(ir);
    Ok(Profile { current, v0_3_0: hash(ir)? })
}

pub(crate) fn argument(
    flag: &str,
    args: &mut impl Iterator<Item = OsString>,
) -> Result<String, String> {
    args.next()
        .and_then(|word| word.into_string().ok())
        .ok_or_else(|| format!("{flag} の値を指定してください"))
}

pub(crate) fn setting(options: &mut Options, flag: &str, value: &str) -> Result<(), String> {
    match flag {
        "--scans" => options.scans = value.parse().map_err(|_| "スキャン回数が不正")?,
        "--scan-ms" => options.scan_ms = value.parse().map_err(|_| "スキャン周期が不正")?,
        "--operation-error" => {
            if !matches!(value, "stop" | "skip" | "skip-zero") {
                return Err("演算エラーは skip-zero、stop、skip のいずれかを指定".into());
            }
            options.operation_error = value.to_owned();
        }
        "--dm-member" => options.dm_member = Some(value.to_owned()),
        "--initial" => {
            if !matches!(
                value,
                "zero" | "dm" | "dm+labels" | "latch" | "latch+labels"
            ) {
                return Err("初期状態は zero、dm、dm+labels、latch、latch+labels を指定".into());
            }
            options.initial = value.to_owned();
        }
        "--set" => options.inputs.push(input(value)?),
        "--cpu-settings" => {
            let settings = read_cpu_settings(Path::new(value))?;
            (options.programs, options.latch_ranges) = (settings.programs, settings.latch_ranges);
        }
        "--set-file" => read_inputs(options, Path::new(value))?,
        "--set-at" => {
            let (time, assignment) = value.split_once(':').ok_or("--set-at は 秒:デバイス=値")?;
            let time: f64 = time.parse().map_err(|_| "--set-at の時刻が不正")?;
            if !time.is_finite() || time < 0.0 || !(time * 1000.0).is_finite() {
                return Err("--set-at の時刻が範囲外".into());
            }
            let mut assignment = input(assignment)?;
            assignment["start_ms"] = json!(time * 1000.0);
            options.timed_inputs.push(assignment);
        }
        _ => return Err(format!("GX3の試走設定が未対応 {flag}")),
    }
    Ok(())
}

pub(crate) fn read_cpu_settings(
    path: &Path,
) -> Result<gx3sim_reader::cpu_settings::CpuSettingsRequest, String> {
    let request = std::fs::read(path).map_err(|err| format!("設定JSONを読み取れません: {err}"))?;
    serde_json::from_slice(&request).map_err(|err| format!("設定JSON: {err}"))
}

pub(crate) fn read_inputs(options: &mut Options, path: &Path) -> Result<(), String> {
    let contents = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    for (index, line) in contents.lines().enumerate() {
        let assignment = line.split('#').next().unwrap_or_default().trim();
        if !assignment.is_empty() {
            let timed = assignment
                .split_once(':')
                .is_some_and(|(prefix, _)| prefix.trim().parse::<f64>().is_ok());
            setting(
                options,
                if timed { "--set-at" } else { "--set" },
                assignment,
            )
            .map_err(|e| format!("{}:{}: {e}", path.display(), index + 1))?;
        }
    }
    Ok(())
}

pub(crate) fn convert(
    path: &Path,
    mut options: Options,
) -> Result<(Value, gx3sim_ir::TrialIr), String> {
    if is_plcopen(path) {
        return gx3sim_reader::plcopen::convert(path, &options)
            .map_err(|error| format!("{}: {error}", path.display()));
    }
    if !options.programs.is_empty() {
        return Err("GX3の試走では、GX3に保存された周期と起動の条件を使います。--cpu-settings の programs は、IEC XMLの試走で使います（GX3へは --write-cpu-settings で書き込みます）".into());
    }
    if options.latch_ranges.is_some() {
        return Err("GX3の試走では、GX3に保存されたラッチ範囲を使います。--cpu-settings の latch_ranges は、IEC XMLの試走で使います（GX3へは --write-cpu-settings で書き込みます）".into());
    }
    resolve_labels(path, &mut options)?;
    gx3sim_reader::convert(path, &options).map_err(|error| format!("{}: {error}", path.display()))
}

/// The labels that SLMP can name: see [`gx3sim_reader::input_labels::InputLabels::external_leaves`].
/// With `sha256`, the file must still be the one that the trial was made from.
pub(crate) fn external_labels(path: &Path, sha256: Option<&str>) -> Result<Vec<(String, String, &'static str)>, String> {
    let (own, leaves) = if is_plcopen(path) {
        gx3sim_reader::plcopen::external_leaves(path)?
    } else {
        let archive = gx3sim_reader::archive::Archive::open(path)?;
        let labels = gx3sim_reader::input_labels::InputLabels::from_archive(&archive)?;
        (archive.sha256().to_owned(), labels.external_leaves())
    };
    if sha256.is_some_and(|sha256| sha256 != own) {
        return Err("読み込んでいる間にファイルが変わりました。開き直してください".into());
    }
    Ok(leaves)
}

pub(crate) fn is_plcopen(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("xml"))
}

fn input(text: &str) -> Result<Value, String> {
    let (target, value) = text.rsplit_once('=').ok_or("入力は デバイス=値 で指定")?;
    let target = target.trim();
    let value = value.trim();
    if target.starts_with("I{") {
        // Preserve the saved MIL spelling of scoped structure members.
        let (operand, suffix) = target
            .rsplit_once(':')
            .ok_or("構造体メンバーには型指定が必要")?;
        if !operand.ends_with('}') {
            return Err("構造体メンバーには型指定が必要".into());
        }
        let code = input_type(suffix)?;
        return Ok(
            json!({"operand": operand, "type": code, "value": input_value(target, code, value)?}),
        );
    }
    let target = target.to_ascii_uppercase();
    if let Some((unit, number)) = target.strip_prefix('U').and_then(|s| s.split_once("\\G")) {
        let unit =
            u16::from_str_radix(unit, 16).map_err(|_| format!("ユニット番号が不正 {target}"))?;
        let number = number
            .parse::<u32>()
            .map_err(|_| format!("バッファメモリ番地が不正 {target}"))?;
        let operand = format!("B{{b=d{{s=Us:a={unit}:vt=nn}}:e=d{{s=G:a={number}:vt=nn}}}}");
        return Ok(
            json!({"operand":operand, "type":"A16s", "value":input_value(&target, "A16s", value)?}),
        );
    }
    let base = target.split(':').next().unwrap_or_default();
    let device = gx3sim_reader::device::parse(base);
    if device.is_none() && !target.contains(':') {
        return Ok(json!({"label_name": target, "literal":value}));
    }
    let code = match target.split_once(':').map(|(_, suffix)| suffix) {
        Some(suffix) => input_type(suffix)?,
        None if device.as_ref().is_some_and(|dev| dev.bit) => "Abl",
        None => "A16",
    };
    let value = input_value(&target, code, value)?;
    let operand = match code {
        "Ar32" | "Ar64" | "A32s" | "A32" | "A16" if target.contains(':') => {
            if !device.is_some_and(|dev| matches!(dev.area, "D" | "W" | "ZR")) {
                return Err(format!("型付き直接デバイスが未対応 {target}"));
            }
            // Explicit type goes in the input type field. The portable
            // operand itself uses the unqualified CPU word address.
            base.to_owned()
        }
        _ => target,
    };
    Ok(json!({ "operand": operand, "type": code, "value": value }))
}

fn input_type(suffix: &str) -> Result<&'static str, String> {
    match suffix {
        "E" => Ok("Ar32"),
        "ED" => Ok("Ar64"),
        "D" => Ok("A32s"),
        "UD" => Ok("A32"),
        "U" => Ok("A16"),
        _ => Err(format!("入力の型指定が未対応 {suffix}")),
    }
}

fn input_value(target: &str, code: &str, value: &str) -> Result<Value, String> {
    Ok(match code {
        "Abl" => match value.to_ascii_uppercase().as_str() {
            "1" | "TRUE" => json!(true),
            "0" | "FALSE" => json!(false),
            other => {
                let mut operands = other.split_whitespace();
                let first = operands.next().unwrap_or_default();
                let (referent, negate) = if first == "NOT" {
                    (operands.next().unwrap_or_default(), true)
                } else {
                    (first, false)
                };
                if operands.next().is_some()
                    || !gx3sim_reader::device::parse(referent).is_some_and(|dev| dev.bit)
                {
                    return Err(format!("ビット入力の値が不正 {target}={other}"));
                }
                json!({ "follow": referent, "negate": negate })
            }
        },
        "Ar32" | "Ar64" => {
            let number: f64 = value
                .parse()
                .map_err(|_| format!("実数入力が不正 {target}"))?;
            if !number.is_finite() {
                return Err(format!("実数入力が範囲外 {target}"));
            }
            json!(number)
        }
        _ => json!(value
            .parse::<i64>()
            .map_err(|_| format!("整数入力が不正 {target}"))?),
    })
}

pub(crate) fn resolve_labels(path: &Path, options: &mut Options) -> Result<(), String> {
    let mut labels = None;
    for input in options.inputs.iter_mut().chain(&mut options.timed_inputs) {
        let Some(name) = input["label_name"].as_str() else {
            continue;
        };
        if labels.is_none() {
            labels = Some(gx3sim_reader::input_labels::InputLabels::open(path)?);
        }
        let (operand, code) = labels.as_ref().unwrap().resolve(name)?;
        let value = input_value(
            name,
            code,
            input["literal"].as_str().ok_or("ラベル入力値が不正")?,
        )?;
        let mut resolved = json!({"operand":operand,"type":code,"value":value});
        if let Some(time) = input.get("start_ms") {
            resolved["start_ms"] = time.clone();
        }
        *input = resolved;
    }
    Ok(())
}

pub(crate) fn write_ir(path: &Path, doc: &Value) -> Result<(), String> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let result = if path.extension().is_some_and(|ext| ext == "gz") {
        let mut writer = flate2::write::GzEncoder::new(&mut file, flate2::Compression::default());
        serde_json::to_writer(&mut writer, doc)
            .map_err(|error| error.to_string())
            .and_then(|()| {
                writer
                    .finish()
                    .map(|_| ())
                    .map_err(|error| error.to_string())
            })
    } else {
        serde_json::to_writer(&mut file, doc)
            .map_err(|error| error.to_string())
            .and_then(|()| file.write_all(b"\n").map_err(|error| error.to_string()))
    };
    if let Err(error) = result {
        drop(file);
        let _ = std::fs::remove_file(path);
        return Err(format!("{}: {error}", path.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_of_another_version_of_the_xml_are_refused() {
        let source = |label: &str, access: bool| {
            format!(
                r#"<Project xmlns="www.iec.ch/public/TC65SC65BWG7TF10" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><Types><GlobalNamespace><Program name="P"><MainBody><BodyContent xsi:type="ST"><ST>D0 := 1;</ST></BodyContent></MainBody></Program></GlobalNamespace></Types><Instances><Configuration name="C"><Resource name="MAIN"><AddData><Data name="http://www.mitsubishielectric.com/xml/ResourceExecutionType"><ResourceExecutionType type="scan"/></Data></AddData><ProgramInstance name="P" typeName="pou" evaluationOrder="1"/></Resource><GlobalVars><Variable name="{label}"><AddData><Data name="http://www.mitsubishielectric.com/xml/VariableExternalDeviceAccess"><VariableExternalDeviceAccess isAccess="{access}"/></Data></AddData><Type><TypeName>INT</TypeName></Type></Variable></GlobalVars></Configuration></Instances></Project>"#
            )
        };
        let path = std::env::temp_dir().join(format!("gx3sim-label-version-{}.xml", std::process::id()));
        std::fs::write(&path, source("Kept", true)).unwrap();
        let (_, ir) = convert(&path, Options::default()).unwrap();
        let sha256 = Some(ir.source.sha256.as_str());
        let same = external_labels(&path, sha256);
        let others = [("Other", true), ("Kept", false)].map(|(label, access)| {
            std::fs::write(&path, source(label, access)).unwrap();
            external_labels(&path, sha256)
        });
        std::fs::remove_file(&path).unwrap();
        assert_eq!(same.unwrap(), [("Kept".to_owned(), "_lid/1/1".to_owned(), "A16s")]);
        for other in others {
            assert!(other.unwrap_err().contains("変わりました"));
        }
    }

    /// `uP(nTbl := gPlainIn, nCopy => gPlainOut)` of `samples/macro-fb-arrays.gx3` with the input made a VAR_IN_OUT.
    /// The body works on both arrays themselves, so they may be one. A retained output is copied after the body, over
    /// what the body has in `gPlainIn` when `gPlainOut` (D283 to D285) is there too.
    #[test]
    fn a_retained_array_must_not_undo_what_a_macro_fb_has_in_an_array_in_out() {
        use gx3sim_engine::scan_boundary::{AccessUnit, DeviceRange, ScanRunner};
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/macro-fb-arrays.gx3");
        let (sample, _) = convert(&path, Options::default()).unwrap();
        let scan = |retained: bool, same: bool, first: u32| {
            let mut doc = sample.clone();
            let sheets = doc["st"].as_array_mut().unwrap();
            let body = &mut sheets.iter_mut().find(|sheet| sheet["body"]["name"] == "P_PLAIN").unwrap()["body"];
            let mut own = String::new();
            // The program calls the FB twice.
            for at in 0..2 {
                let call = &mut body["calls"]["calls"][at];
                assert_eq!(call["fb_type"], "FB_PLAIN");
                let after = call["funcall_position"].as_i64().unwrap() + 1;
                if retained {
                    assert_eq!(call["arguments"][1]["formal_row"], json!(2));
                    call["arguments"][1]["formal_class"] = json!("VAR_OUTPUT_RETAIN");
                }
                let output = call["arguments"][1]["actual_operand"].clone();
                let input = &mut call["arguments"][0];
                assert_eq!((&input["formal_name"], &input["formal_row"]), (&json!("nTbl"), &json!(1)));
                own = input["actual_operand"].as_str().unwrap().to_owned();
                input["direction"] = json!("inout");
                input["formal_class"] = json!("VAR_IN_OUT");
                input["post_move_position"] = json!(after);
                if same {
                    input["actual_operand"] = output.clone();
                    let start = input["start"].clone();
                    let labels = body["labels"].as_array_mut().unwrap();
                    labels.iter_mut().find(|label| label[0] == start).unwrap()[2] = output;
                }
            }
            let table = body["calls"]["calls"][0]["callee_table"].as_str().unwrap().to_owned();
            let classes = doc["fbd"]["table_classes"][&table].as_array_mut().unwrap();
            classes.iter_mut().find(|class| class[0] == 1).unwrap()[1] = json!("VAR_IN_OUT");
            if retained {
                classes.iter_mut().find(|class| class[0] == 2).unwrap()[1] = json!("VAR_OUTPUT_RETAIN");
            }
            // `nTbl[0] + 1` would be the value that `nCopy[1]` already has when both name one array.
            let one = &mut doc["fbd"]["st"]["fb_bodies"]["FB_PLAIN"]["statements"][0]["children"][1]["children"][1]["value"];
            assert_eq!(*one, "1");
            *one = json!("2");
            assert_eq!(doc["label_device_aliases"][&own], json!(["D", 280]));
            doc["label_device_aliases"][&own] = json!(["D", first]);
            let engine = gx3sim_engine::Engine::new(&gx3sim_reader::decode(&doc).unwrap()).unwrap();
            // `gPlainOut` after each of the two calls.
            let ranges = [460, 470].map(|start| DeviceRange { area: "D".into(), start, points: 3, unit: AccessUnit::Word });
            let (_, values) = ScanRunner::new(engine).scan_observed(&ranges)?;
            values.into_iter().collect::<Result<Vec<_>, String>>()
        };
        // D280 to D282 end just before the other array.
        scan(true, false, 280).unwrap();
        // The same array, and one that shares only D283 and D284 with it.
        // The body writes `nTbl[0] + 2` in D284, from D283 (11, then 61) or from D282 (3, then 53).
        assert_eq!(scan(false, true, 280).unwrap(), [[11, 13, 13], [61, 63, 63]]);
        assert_eq!(scan(false, false, 282).unwrap(), [[11, 5, 13], [61, 55, 63]]);
        for error in [scan(true, true, 280), scan(true, false, 282)] {
            let error = error.unwrap_err();
            assert!(error.contains("fb_direct_argument_overlap"), "{error}");
        }
    }

    /// `samples/st-fb-index.gx3` with one constant changed so that an index leaves its array.
    #[test]
    fn an_index_out_of_range_in_a_scan_names_the_st_body_and_line() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/st-fb-index.gx3");
        let (sample, _) = convert(&path, Options::default()).unwrap();
        let stop = |change: &dyn Fn(&mut Value)| {
            let mut doc = sample.clone();
            change(&mut doc["st"]);
            let mut engine = gx3sim_engine::Engine::new(&gx3sim_reader::decode(&doc).unwrap()).unwrap();
            engine.scan().err().unwrap()
        };
        // FOR Num := 0 TO 29 BY 1 DO / SourceList[Num] := 100 + Num;
        let program = stop(&|st| {
            assert_eq!(st[0]["body"]["name"], "ST_SETUP");
            st[0]["body"]["statements"][0]["children"][2]["value"] = json!("29");
        });
        assert!(program.starts_with("ST_SETUP 2行目: index_out_of_range: "), "{program}");
        // Store1(No := 5, ...); the third line of its body uses STORE[No + 1].
        let nested = stop(&|st| {
            let body = &mut st[2]["body"];
            assert_eq!(body["name"], "ST_STORE");
            body["statements"][0]["children"][0]["children"][1]["children"][0]["value"] = json!("5");
            let input = &mut body["calls"]["calls"][0]["arguments"][0]["actual_operand"];
            *input = json!(input.as_str().unwrap().replace("v=2", "v=5"));
        });
        assert!(nested.starts_with("ST_STORE 1行目: FB_STORE 3行目: index_out_of_range: "), "{nested}");
    }

    #[test]
    fn derived_cpu_model_preserves_the_checkpoint_profile() {
        let mut original = json!({"source": {"name": "test.gx3", "sha256": "original"}});
        let mut with_model = original.clone();
        with_model["source"]["cpu_model"] = json!("R08PCPU");
        let old = checkpoint_profile(&mut original, &[]).unwrap();
        assert_eq!(checkpoint_profile(&mut with_model, &[]).unwrap(), old);
        with_model["source"]["sha256"] = json!("different");
        assert_ne!(checkpoint_profile(&mut with_model, &[]).unwrap(), old);
    }

    #[test]
    fn a_state_of_version_0_3_0_is_accepted_for_the_same_trial_only() {
        let mut before = json!({"source": {"name": "test.gx3", "sha256": "original"}, "trial": {"scan_ms": 10.0},
            "st": [{"body": {"operators": {"operators": [{"position": 3}]}}}],
            "fbd": {"ld_fbs": {"FB": {"rows": []}}, "st": {"functions": {"FN": {"definition": {"name": "FN"}}}}}});
        for name in ["read_positions", "operators", "devices", "macro_type", "short_strings", "register_file"] {
            before["fbd"]["ld_fbs"][name] = json!({"rows": [name]});
            before["fbd"]["st"]["fb_bodies"][name] = json!({"operators": {"operators": [{"position": 5}]}});
        }
        let mut after = before.clone();
        after["short_strings"] = json!({"_lid/1/2": 4});
        after["register_file"] = json!({"name": "3:FILEREG", "words": 32768});
        after["st"][0]["body"]["operators"]["operators"][0]["read_positions"] = json!([1, 0]);
        after["fbd"]["st"]["fb_bodies"]["operators"]["operators"]["operators"][0]["read_positions"] = json!([2, 0]);
        after["fbd"]["ld_fbs"]["FB"]["macro_type"] = json!(true);
        after["fbd"]["st"]["functions"]["FN"]["definition"]["devices"] = json!([[1, 3, "d{s=D:a=100}"]]);
        // Without the new entries both profiles are the one of version 0.3.0.
        let old = checkpoint_profile(&mut before.clone(), &["M0"]).unwrap();
        assert!(old.accepts(&old.current));
        assert_eq!(old.current, old.v0_3_0);
        let new = checkpoint_profile(&mut after.clone(), &["M0"]).unwrap();
        assert!(new.accepts(&old.current) && new.accepts(&new.current));
        // That version has to refuse the states of this one.
        assert_ne!(new.current, old.current);
        let refused = |change: &dyn Fn(&mut Value), manual: &[&str]| {
            let mut other = after.clone();
            change(&mut other);
            !checkpoint_profile(&mut other, manual).unwrap().accepts(&old.current)
        };
        assert!(refused(&|ir| ir["source"]["sha256"] = json!("different"), &["M0"]));
        assert!(refused(&|ir| ir["trial"]["scan_ms"] = json!(20.0), &["M0"]));
        assert!(refused(&|ir| ir["st"][0]["body"]["operators"]["operators"][0]["position"] = json!(4), &["M0"]));
        for name in ["read_positions", "operators", "devices"] {
            assert!(refused(&|ir| ir["fbd"]["ld_fbs"][name]["rows"] = json!([]), &["M0"]), "{name}");
        }
        assert!(refused(&|_| (), &["M1"]));
    }

    #[test]
    fn diagram_pin_bindings_preserve_the_checkpoint_profile() {
        let mut original = json!({"source":{"name":"test.gx3"},
            "fbd":{"functions":{"1":{"rows":[{"binding":{"functions":[]}}]}}}});
        let mut with_pins = original.clone();
        with_pins["fbd"]["functions"]["1"]["rows"][0]["binding"]["trace_logic"] =
            json!([{"node":7,"result":10}]);
        let old = checkpoint_profile(&mut original, &[]).unwrap();
        assert_eq!(checkpoint_profile(&mut with_pins, &[]).unwrap(), old);
        with_pins["fbd"]["functions"]["1"]["rows"][0]["binding"]["functions"] =
            json!([{"position":20}]);
        assert_ne!(checkpoint_profile(&mut with_pins, &[]).unwrap(), old);
    }

    #[test]
    fn accepts_typed_zr_and_saved_structure_member_inputs() {
        let member = "I{b=l{id=I{b=l{id=_lid/1/2}:m=l{id=_lid/3/4}}}:m=pl{id=_lid/5/6}}";
        assert_eq!(
            input(&format!("{member}:E=100")),
            Ok(json!({"operand": member, "type": "Ar32", "value": 100.0}))
        );
        assert!(input(&format!("{member}=100")).is_err());
        assert_eq!(
            input("zr11602:E=100"),
            Ok(json!({"operand": "ZR11602", "type": "Ar32", "value": 100.0}))
        );
        assert!(input("B12:E=100").is_err());
    }
}
