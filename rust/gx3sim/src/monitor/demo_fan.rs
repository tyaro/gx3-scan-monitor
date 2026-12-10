//! An original two-rung PLC sample and a simulated field response.
use super::fan::{AnalogDefinition, Definition, Fan};
use super::{checkpoint, project_input, Circuits, Point, Prepared, Session};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::path::Path;

pub(super) const NAME: &str = "送風機サンプル";
const CONTROL: &str = "X0";
const COMMAND: &str = "Y0";
const FEEDBACK: &str = "X1";
const RUNNING: &str = "M0";
const DEVICES: [&str; 4] = [CONTROL, COMMAND, FEEDBACK, RUNNING];
const SHEET: &str = "fan";
const SPEED: &str = "D100:E";

pub(super) fn prepare(
    delay_ms: u64,
    resume: Option<&Path>,
    analog: bool,
    slmp_writes: &[Point],
) -> Result<Prepared, String> {
    // Use the same operand pairs for the executable circuit and its drawing.
    let rungs = [
        ("command", "運転操作からPLCの指令へ", CONTROL, COMMAND),
        (
            "feedback",
            "設備の運転アンサーをPLCに取り込む",
            FEEDBACK,
            RUNNING,
        ),
    ];
    let instruction = |column, operation, category, ld_operation, logic, device, model| {
        json!({"kind": "data", "operation": operation, "cell": format!("{column},0"),
            "ld_category": category, "ld_operation": ld_operation, "logic_type": logic,
            "condition": "a", "operands": [{"operand": device, "type": "Abl"}],
            "model": {"name": model, "version": "ld-contacts-provisional-1", "pulse": false}})
    };
    let mut ir = json!({
        "format": "gx3reader.ld-trial", "version": 1,
        "model_versions": ["ld-contacts-provisional-1"],
        "source": {"name": NAME, "sha256": "", "cpu_model": null},
        "trial": {"initial": "zero", "control_system": false, "clock": [2026, 11, 26, 12, 0, 0, 4],
            "indeterminate": "stop", "operation_error": "stop", "scans": 1,
            "scan_ms": 200, "inputs": [], "timed_inputs": []},
        "plan": {
            "sheets": rungs.iter().map(|(row, _, _, _)| json!({
                "program_position": 1, "block_position": 0, "program_name": "MAIN",
                "block_name": "Fan", "key": [SHEET, row], "language": "LD"
            })).collect::<Vec<_>>(),
            "not_run": [], "other_languages": {}, "skipped_programs": []
        },
        "rows": rungs.iter().enumerate().map(|(position, (row, _, input, output))| json!({
            "key": [SHEET, row], "position": position, "mil_member": "", "pointers": [],
            "instructions": [
                instruction(0, "A", "ct", "a", "l", input, "contact"),
                instruction(1, "OUT", "cl", "c", "", output, "coil")
            ]
        })).collect::<Vec<_>>(),
        "labels": {"declarations": {}, "fb_tables": [], "member_locations": [], "member_at": []}
    });
    let definition = Definition {
        version: 1,
        command: COMMAND.into(),
        feedback: FEEDBACK.into(),
        running: Some(RUNNING.into()),
        delay_ms,
        module_analog: None,
        answers: Vec::new(),
        analog: analog.then(|| AnalogDefinition {
            speed_command: SPEED.into(),
            frequency: "D102:E".into(),
            current: "D104:E".into(),
            rated_hz: 60.0,
            rated_amps: 12.0,
            ramp_hz_per_sec: 25.0,
        }),
    };
    let sha: String = Sha256::digest(ir.to_string().as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    ir["source"]["sha256"] = json!(sha);
    let doc = gx3sim_ir::read_json(ir.to_string().as_bytes())?;
    ir["sample_fan_delay_ms"] = json!(delay_ms);
    let mut manual_names = vec![CONTROL];
    let mut device_names = DEVICES.to_vec();
    if let Some(analog) = &definition.analog {
        ir["equipment_fan_analog"] = json!(analog);
        manual_names.push(SPEED);
        device_names = std::iter::once(CONTROL)
            .chain(definition.watch_names())
            .collect();
    }
    for point in slmp_writes {
        if !manual_names.contains(&point.name.as_str()) {
            return Err(format!(
                "送風機サンプルのSLMP操作点に指定できません: {}",
                point.name
            ));
        }
    }
    manual_names.retain(|name| !slmp_writes.iter().any(|point| point.name == *name));
    let profile = project_input::checkpoint_profile(&mut ir, &manual_names)?;

    let mut project = json!({
        "name": NAME, "sha256": sha, "readiness": "ready", "diagnostics": [],
        "scan_ms": doc.trial.scan_ms, "watch": device_names, "default_sheet": SHEET,
        "equipment_fan": {"control": CONTROL, "command": COMMAND, "feedback": FEEDBACK,
            "running": RUNNING, "delay_ms": delay_ms},
        "blocks": [{"program_position": 1, "block_position": 0, "program_name": "MAIN",
            "block_name": "Fan", "sheets": [{"id": SHEET, "title": NAME, "language": "LD", "position": 0}]}]
    });
    if let Some(analog) = &definition.analog {
        project["equipment_fan"]["analog"] = json!(analog);
    }
    if !manual_names.contains(&CONTROL) {
        project["equipment_fan"]
            .as_object_mut()
            .unwrap()
            .remove("control");
    }
    let edge = |column, kind, operation, device| {
        json!({
            "kind": kind, "operation": operation, "cell": format!("{column},0"),
            "start": [column, 0], "end": [column + 1, 0], "operands": [device]
        })
    };
    let mut circuits = Circuits::default();
    circuits.sheets.insert(SHEET.into(), json!({
        "id": SHEET, "title": NAME, "language": "LD", "project_sha256": sha, "devices": DEVICES,
        "rungs": rungs.iter().enumerate().map(|(position, (row, title, input, output))| json!({
            "row_id": row, "position": position, "title": title, "kind": "grid", "width": 2, "height": 1,
            "edges": [edge(0, "contact", "A", input), edge(1, "coil", "OUT", output)]
        })).collect::<Vec<_>>()
    }));
    let points = device_names
        .into_iter()
        .map(Point::parse)
        .collect::<Result<_, _>>()?;
    let manual = manual_names
        .into_iter()
        .map(Point::parse)
        .collect::<Result<_, _>>()?;
    let mut session = Session::new(doc, points, manual, &circuits, profile, false, false)?;
    session.fan = Some(Fan::new(&definition)?);
    session.sample_controls = project["equipment_fan"]["control"].is_string();
    if let Some(path) = resume {
        session.restore_checkpoint(0, &checkpoint::read_file(path)?)?;
    }
    Ok(Prepared {
        project,
        original: None,
        layout: None,
        circuits,
        session,
    })
}
