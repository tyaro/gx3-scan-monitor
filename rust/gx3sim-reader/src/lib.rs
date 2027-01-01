//! Native GX Works3 standard-save reader and portable trial conversion.
pub mod archive;
mod callees;
pub mod cpu_settings;
mod database;
pub mod device;
pub mod device_comments;
mod fbd;
mod fbd_layout;
pub use fbd_layout::FbdLayoutReader;
pub mod gxw;
mod initial;
pub mod input_labels;
mod ld;
mod ld_layout;
pub use ld_layout::LdLayoutReader;
pub mod library_catalog;
pub mod support;
mod library_fb_ports;
mod mil;
pub mod network;
pub mod original_info;
pub mod plcopen;
pub mod project;
mod settings;
mod sfc;
mod st;
pub mod st_fb_transfer;
mod st_layout;
mod step_info;
pub use st_layout::StLayoutReader;
mod symbols;
pub mod tag_fbs;
pub mod tree;
mod unit_parameters;
mod word_bits;
mod xml;

use archive::Archive;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use symbols::Symbols;

pub use mil::MilEntry;

type Result<T> = std::result::Result<T, String>;

pub struct Options {
    pub scans: u64,
    pub scan_ms: f64,
    pub operation_error: String,
    pub initial: String,
    pub dm_member: Option<String>,
    pub inputs: Vec<Value>,
    pub timed_inputs: Vec<Value>,
    pub tree_from: Option<PathBuf>,
    /// When the fixed scan and event programs of an IEC XML run, by the name of the program file.
    pub programs: std::collections::BTreeMap<String, cpu_settings::ProgramSetting>,
    /// The latch ranges of the CPU for an IEC XML, which does not have them.
    pub latch_ranges: Option<Vec<cpu_settings::LatchRange>>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            scans: 3,
            scan_ms: 1000.0,
            operation_error: "skip-zero".into(),
            initial: "zero".into(),
            dm_member: None,
            inputs: vec![],
            timed_inputs: vec![],
            tree_from: None,
            programs: Default::default(),
            latch_ranges: None,
        }
    }
}

pub fn convert(path: &Path, options: &Options) -> Result<(Value, gx3sim_ir::TrialIr)> {
    convert_project(path, options, None)
}

/// The name of a label or POU, and whether it is known only inside one program.
pub struct SymbolName {
    pub name: String,
    pub local: bool,
}

/// Names of every label (`_lid/table/row`) and POU (`_pouid/id`), for display.
pub fn symbol_names(path: &Path) -> Result<std::collections::BTreeMap<String, SymbolName>> {
    let symbols = Symbols::open(&Archive::open(path)?)?;
    let labels = symbols.declarations().map(|(key, label)| {
        let name = SymbolName {
            name: label.name.clone(),
            local: !symbols.global(&label.table) && !symbols.structure(&label.table),
        };
        (key.to_owned(), name)
    });
    let pous = symbols.pous().map(|(id, pou)| {
        let name = SymbolName {
            name: pou.name.clone(),
            local: false,
        };
        (format!("_pouid/{id}"), name)
    });
    Ok(labels.chain(pous).collect())
}

/// Saved ST/FBD MIL or an LD callee row identity from the same archive as the IR.
pub struct SheetMil {
    pub key: gx3sim_ir::Key,
    pub language: project::Language,
    pub owner: Option<CallablePou>,
    pub entries: Vec<MilEntry>,
    pub calls: BTreeMap<usize, String>,
    pub st_fb_calls: BTreeMap<usize, gx3sim_ir::st::StCallBinding>,
}

#[derive(Clone)]
pub struct CallablePou {
    pub id: String,
    pub name: String,
    pub is_fb: bool,
    pub table: String,
}

impl SheetMil {
    fn new(
        key: gx3sim_ir::Key,
        language: project::Language,
        owner: Option<CallablePou>,
        entries: Vec<MilEntry>,
        symbols: &Symbols,
    ) -> Self {
        let calls = entries
            .iter()
            .filter_map(|entry| {
                let MilEntry::Instruction {
                    position, kind, operation, operands, operand_types, ..
                } = entry else {
                    return None;
                };
                let ([operand], [code]) = (operands.as_slice(), operand_types.as_slice()) else {
                    return None;
                };
                if kind != "cl" {
                    return None;
                }
                let target = match (operation.as_str(), code.as_str()) {
                    ("FUNCALL", "fun") => {
                        let id = operand.strip_prefix("e{id=_pouid/")?.strip_suffix('}')?;
                        (symbols.pou(id)?.kind == symbols::PouKind::Function).then_some(id)?
                    }
                    ("FBCALL", "fb") => {
                        let decl = symbols.declaration(operand)?;
                        let (id, pou) = symbols.fb(&decl.type_name)?;
                        (decl.type_id == 99 && !decl.array && pou.table.is_some()
                            && decl.target_table == pou.table).then_some(id)?
                    }
                    _ => return None,
                };
                Some((*position, target.to_owned()))
            })
            .collect();
        Self { key, language, owner, entries, calls, st_fb_calls: BTreeMap::new() }
    }

    fn bound_st_fb_calls(body: &Value) -> Result<BTreeMap<usize, gx3sim_ir::st::StCallBinding>> {
        let mut calls = BTreeMap::new();
        for raw in body["calls"]["calls"].as_array().into_iter().flatten() {
            if raw["callee_origin"] != "project_fb" || raw["status"] != "bound" {
                continue;
            }
            let call: gx3sim_ir::st::StCallBinding =
                serde_json::from_value(raw.clone()).map_err(|error| error.to_string())?;
            let position = usize::try_from(call.funcall_position)
                .map_err(|_| "ST FBのMIL位置が不正")?;
            if position == 0 || calls.insert(position, call).is_some() {
                return Err("ST FBのMIL位置が空欄または重複しています".into());
            }
        }
        Ok(calls)
    }
}

pub fn convert_with_sheet_mil(
    path: &Path,
    options: &Options,
) -> Result<(gx3sim_ir::TrialIr, Vec<SheetMil>)> {
    let mut sheets = Vec::new();
    let (_, ir) = convert_project(path, options, Some(&mut sheets))?;
    Ok((ir, sheets))
}

fn convert_project(
    path: &Path,
    options: &Options,
    mixed_mil: Option<&mut Vec<SheetMil>>,
) -> Result<(Value, gx3sim_ir::TrialIr)> {
    if options.dm_member.is_some() && options.initial == "zero" {
        return Err("--dm-member には dm または latch の初期状態が必要です".into());
    }
    let archive = Archive::open(path)?;
    archive.require_converted()?;
    let symbols = Symbols::open(&archive)?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("GX3 ファイル名を UTF-8 として読み取れません")?;
    let tree = options
        .tree_from
        .as_deref()
        .map(tree::Tree::open)
        .transpose()?;
    let configured = project::schedule_with_tree(&archive, tree.as_ref())?;
    convert_schedule(
        &archive, options, name, tree.as_ref(), &symbols, configured, mixed_mil,
    )
}

fn convert_schedule(
    archive: &Archive,
    options: &Options,
    name: &str,
    tree: Option<&tree::Tree>,
    symbols: &Symbols,
    configured: project::ProjectSchedule,
    mut mixed_mil: Option<&mut Vec<SheetMil>>,
) -> Result<(Value, gx3sim_ir::TrialIr)> {
    use project::Language;
    let mut scan = Vec::new();
    let mut mixed = Vec::new();
    let mut sfc_blocks = BTreeMap::new();
    let mut sfc_keys = BTreeSet::new();
    // An empty FBD editor sheet can accompany another language in a POU.
    // A standalone FBD sheet compiled solely to END is itself scheduled.
    let active_blocks: BTreeSet<_> = configured
        .rows
        .iter()
        .filter(|s| !s.empty_companion)
        .map(|s| (s.program_position, s.block_position))
        .collect();
    for sheet in configured.rows.into_iter().filter(|s| {
        !s.empty_companion
            || (s.language == Language::Fbd
                && !active_blocks.contains(&(s.program_position, s.block_position)))
    }) {
        if sheet.language == Language::Sfc {
            let block = sfc::load(archive, &sheet.body_member).map_err(|e| {
                format!(
                    "{} / {} / {}: {e}",
                    sheet.program_name, sheet.block_name, sheet.body_member
                )
            })?;
            if sfc_blocks.insert(block.number, block.graph).is_some() {
                return Err(format!(
                    "同じSFCブロック番号 {} が複数あります",
                    block.number
                ));
            }
            for row in block.zoom_rows {
                if !configured.zoom.iter().any(|assigned| {
                    assigned.body_member == row.body_member
                        && assigned.mil_member == row.mil_member
                        && assigned.row_id == row.row_id
                        && assigned.pos == row.pos
                        && assigned.program_position == sheet.program_position
                        && assigned.block_position == sheet.block_position
                }) {
                    return Err(format!(
                        "{} / {}: Zoom行がStepInfoに一致しない",
                        row.body_member, row.row_id
                    ));
                }
                sfc_keys.insert((row.body_member, row.row_id));
            }
        } else if !sfc_blocks.is_empty() {
            return Err(format!(
                "{} / {}: SFCの後に続く実行シートは未対応",
                sheet.program_name, sheet.block_name
            ));
        } else if sheet.language == Language::Ld {
            scan.push(sheet);
        } else {
            mixed.push(sheet);
        }
    }
    // Standby programs have no scan entry point. Only prepare complete LD
    // programs for ECALL; a call to an omitted program will fail resolution.
    let unsupported_standby: BTreeSet<_> = configured
        .standby
        .iter()
        .filter(|sheet| !sheet.empty_companion && sheet.language != Language::Ld)
        .map(|sheet| sheet.program_name.clone())
        .collect();
    let standby = project::ProjectSchedule::ld_rows(
        configured
            .standby
            .into_iter()
            .filter(|sheet| !unsupported_standby.contains(&sheet.program_name))
            .collect(),
    )?;
    let mut order = std::collections::BTreeMap::new();
    for row in scan.iter().chain(&standby).chain(&mixed) {
        order.insert(
            (row.body_member.clone(), row.row_id.clone()),
            row.sheet_position,
        );
    }
    let mut plan = ld::convert(archive, &scan, &standby, &configured.zoom, symbols)?;
    let zoom_bodies: BTreeSet<_> = configured
        .zoom
        .iter()
        .map(|sheet| sheet.body_member.as_str())
        .collect();
    for row in &plan.rows {
        let body = row["key"][0].as_str().unwrap();
        let id = row["key"][1].as_str().unwrap();
        if zoom_bodies.contains(body) && !sfc_keys.contains(&(body.into(), id.into())) {
            return Err(format!(
                "{body} / {id}: 所有ステップを確認できないSFC Zoom行"
            ));
        }
    }
    let skipped: Vec<_> = configured
        .skipped_programs
        .into_iter()
        .filter(|(_, name, _)| !plan.standby.contains(name))
        .map(|(position, name, reason)| {
            let reason = if unsupported_standby.contains(&name) {
                "standby (unsupported executable body)".into()
            } else {
                reason
            };
            (position, name, reason)
        })
        .collect();
    let limits = settings::timer_limits(&archive.read("CPU.PRM")?)?;
    let hardware = settings::hardware(archive)?;
    let control_system = hardware.control_system;
    let settings::Labels {
        shapes: labels,
        aliases: mut label_device_aliases,
        bit_aliases: label_bit_aliases,
        constants: label_constants,
        retained: retained_labels,
        unsupported: mut unsupported_labels,
        string_arrays,
    } = settings::labels(archive)?;
    // Each element starts at a word of its own: its bytes and NUL.
    for array in string_arrays {
        let place = || {
            let size = symbols.scalar_string_capacity(&array.label, symbols.declaration(&array.label)?)?;
            let words = u32::try_from(size / 2 + 1).ok()?;
            let count = u32::try_from(array.count).ok().filter(|count| (1..=1 << 16).contains(count))?;
            (0..count)
                .map(|at| {
                    let index = i32::try_from(array.first.checked_add(at.into())?).ok()?;
                    let key = gx3sim_ir::alias::label_path_key(&[(&array.label, Some(index))]);
                    Some((key, (array.area.clone(), array.address.checked_add(at.checked_mul(words)?)?)))
                })
                .collect::<Option<Vec<_>>>()
        };
        match place() {
            Some(elements) => label_device_aliases.extend(elements),
            None => {
                let reason = format!("配列ラベルのデバイス割付 {}{}", array.area, array.address);
                unsupported_labels.push((array.label, reason));
            }
        }
    }
    // The trial has to know where an assigned STRING ends.
    let mut assigned_string_sizes = BTreeMap::new();
    label_device_aliases.retain(|key, (area, address)| {
        let path = gx3sim_ir::alias::label_path(key).unwrap_or_default();
        let (Some((label, _)), Some((leaf, _))) = (path.first(), path.last()) else {
            return true;
        };
        let Some(declaration) = symbols.declaration(leaf).filter(|declaration| declaration.type_id == 9) else {
            return true;
        };
        let size = symbols.scalar_string_capacity(leaf, declaration).and_then(|size| u32::try_from(size).ok());
        match size.filter(|size| gx3sim_ir::valid_string_device_alias(*address, *size)) {
            Some(size) => {
                assigned_string_sizes.insert(key.clone(), size);
                true
            }
            None => {
                unsupported_labels.push(((*label).to_owned(), format!("STRING のデバイス割付 {area}{address}")));
                false
            }
        }
    });
    let mut st_sheets = Vec::new();
    let mut fbd = fbd::Section::default();
    let mut callees = callees::Callees::default();
    callees.ld_references(&plan.rows, symbols)?;
    let mut has_fbd = false;
    for sheet in &mixed {
        let place = format!(
            "{} / {} / {} / {}",
            sheet.program_name, sheet.block_name, sheet.body_member, sheet.row_id
        );
        let raw_mil = saved_mil(archive, sheet).map_err(|e| format!("{place}: {e}"))?;
        let entries = mil::mil_entries(&raw_mil).map_err(|e| format!("{place}: {e}"))?;
        let saved_entries = mixed_mil.as_ref().map(|_| entries.clone());
        let mut st_fb_calls = BTreeMap::new();
        let table = symbols
            .program_scope(&entries)
            .map_err(|e| format!("{place}: {e}"))?;
        let table = table.as_deref().unwrap_or_default();
        let versioned_key;
        let language = match sheet.language {
            project::Language::St => {
                let source = st_source(archive, sheet).map_err(|e| format!("{place}: {e}"))?;
                let call_sheet = entries
                    .iter()
                    .any(|entry| {
                        matches!(entry, mil::MilEntry::Instruction { operation, .. }
                        if operation == "FBCALL" || operation == "FUNCALL")
                    })
                    .then(|| st::call_sheet(&source).ok())
                    .flatten()
                    .filter(|_| !st::calls_fb_with_inout(&entries, symbols))
                    // What the common call executor cannot bind is left to the ST worksheet below.
                    .and_then(|statements| {
                        fbd::bind_st_calls(&statements, &entries, (symbols, table, archive)).ok()
                    });
                if let Some(bound) = call_sheet {
                    versioned_key = mil_row_key(sheet)?;
                    fbd.push_st_calls(
                        (
                            sheet.program_position as i64,
                            sheet.block_position as i64 - 1,
                        ),
                        (&versioned_key.0, &versioned_key.1),
                        bound,
                        &entries,
                    )
                    .map_err(|e| format!("{place}: {e}"))?;
                    has_fbd = true;
                    "FBD"
                } else {
                    versioned_key = (sheet.body_member.clone(), sheet.row_id.clone());
                    let body = st::scheduled_worksheet(
                        &sheet.block_name,
                        &source,
                        entries,
                        &sheet.body_member,
                        table,
                        symbols,
                        None,
                    )
                    .map_err(|e| format!("{place}: {e}"))?;
                    callees
                        .st_references(&body, symbols)
                        .map_err(|e| format!("{place}: {e}"))?;
                    if saved_entries.is_some() {
                        st_fb_calls = SheetMil::bound_st_fb_calls(&body)?;
                    }
                    st_sheets.push(json!({ "key": versioned_key, "body": body }));
                    "ST"
                }
            }
            project::Language::Fbd => {
                let source = fbd_source(archive, sheet).map_err(|e| format!("{place}: {e}"))?;
                versioned_key = mil_row_key(sheet)?;
                let block = (
                    sheet.program_position as i64,
                    sheet.block_position as i64 - 1,
                );
                let key = (versioned_key.0.as_str(), versioned_key.1.as_str());
                if sheet.generated_process {
                    fbd.push_generated_process(block, key, &entries, &source)
                } else {
                    fbd.push_with_context(
                        block,
                        key,
                        &raw_mil,
                        &source,
                        (symbols, table, archive),
                        sheet,
                    )
                }
                .map_err(|e| format!("{place}: {e}"))?;
                has_fbd = true;
                "FBD"
            }
            Language::Ld | Language::Sfc => {
                unreachable!("mixed worksheets contain only FBD and ST")
            }
        };
        order.insert(versioned_key.clone(), sheet.sheet_position);
        if let (Some(captured), Some(entries)) = (&mut mixed_mil, saved_entries) {
            let mut saved = SheetMil::new(versioned_key.clone(), sheet.language, None, entries, symbols);
            saved.st_fb_calls = st_fb_calls;
            captured.push(saved);
        }
        plan.sheets.push(json!({
            "program_position": sheet.program_position, "block_position": sheet.block_position - 1,
            "program_name": sheet.program_name, "block_name": sheet.block_name,
            "key": versioned_key, "language": language,
        }));
    }
    if !st_sheets.is_empty() {
        plan.versions.insert(gx3sim_ir::st::BODY_VERSION);
    }
    let copies_whole = st_sheets.iter().any(|sheet| st::path::copies_whole(&sheet["body"]));
    let has_fbd = has_fbd || callees.has_references() || copies_whole;
    let fbd_json = if has_fbd {
        callees.load(archive, symbols, &mut fbd, &mut plan, mixed_mil)?;
        fbd.verify_temporaries()?;
        Some(callees.finish(fbd.finish(), &mut plan, symbols, archive)?)
    } else {
        None
    };
    plan.sheets.sort_by_cached_key(|sheet| {
        let key = (
            sheet["key"][0].as_str().unwrap().to_owned(),
            sheet["key"][1].as_str().unwrap().to_owned(),
        );
        (
            sheet["program_position"].as_u64().unwrap(),
            sheet["block_position"].as_u64().unwrap(),
            order[&key],
        )
    });
    let v2 = options.initial != "zero" || !mixed.is_empty() || !sfc_blocks.is_empty() || has_fbd;
    let versions: BTreeSet<_> = plan
        .versions
        .iter()
        .copied()
        .chain(
            fbd_json
                .as_ref()
                .and_then(|fbd| fbd["model_versions"].as_array())
                .into_iter()
                .flatten()
                .filter_map(Value::as_str),
        )
        .collect();
    // An initial program without a sheet has nothing to run.
    let initial: Vec<_> = configured
        .initial
        .into_iter()
        .filter(|name| {
            plan.sheets
                .iter()
                .any(|sheet| sheet["program_name"].as_str() == Some(name))
        })
        .collect();
    if !initial.is_empty() && !sfc_blocks.is_empty() {
        return Err(format!(
            "{}: 初期実行のプログラムとSFCを含むプロジェクトの試走は未対応",
            initial[0]
        ));
    }
    let mut triggers = configured.triggers;
    triggers.retain(|name, _| plan.sheets.iter().any(|sheet| sheet["program_name"].as_str() == Some(name)));
    if let Some(name) = triggers.keys().next().filter(|_| !sfc_blocks.is_empty()) {
        return Err(format!("{name}: 定周期・イベントのプログラムとSFCを含むプロジェクトの試走は未対応"));
    }
    let mut doc = json!({
        "format": if v2 { "gx3reader.trial" } else { "gx3reader.ld-trial" },
        "version": if v2 { 2 } else { 1 },
        "model_versions": versions,
        "source": {"name": name, "sha256": archive.sha256(), "tree_sha256": tree.map(|tree| &tree.sha256),
                   "cpu_model": hardware.cpu_model},
        "trial": {
            "initial": options.initial, "control_system": control_system,
            "clock": [2026, 11, 26, 12, 0, 0, 4],
            "indeterminate": "stop", "operation_error": options.operation_error,
            "scans": options.scans, "scan_ms": options.scan_ms,
            "inputs": options.inputs, "timed_inputs": options.timed_inputs,
        },
        "plan": { "sheets": plan.sheets, "not_run": [], "other_languages": {
            "LD_nonoperational": plan.nonoperational }, "skipped_programs": skipped,
            "standby_ld": plan.standby },
        "rows": plan.rows,
        "subroutines": { "depth": 16, "limit": 100_000, "targets": plan.targets },
        "timer_limits": limits, "units": hardware.units, "labels": labels,
    });
    if !initial.is_empty() {
        doc["plan"]["initial"] = json!(initial);
    }
    if !triggers.is_empty() {
        doc["plan"]["triggers"] = json!(triggers);
    }
    if !label_device_aliases.is_empty() {
        doc["label_device_aliases"] = json!(label_device_aliases);
    }
    if !assigned_string_sizes.is_empty() {
        doc["assigned_string_sizes"] = json!(assigned_string_sizes);
    }
    // Without it the IR is one of an earlier version, which does not say where a STRING ends.
    doc["short_strings"] = json!(symbols.short_strings());
    if !label_bit_aliases.is_empty() {
        doc["label_bit_aliases"] = json!(label_bit_aliases);
    }
    // Without a setting that can be read, the instructions that need the capacity stop the trial.
    if let Ok(file) = project::parameters::file_register_capacity(archive) {
        // QDRSET names the file with its drive; the common file is on drive 3.
        doc["register_file"] = json!({ "name": format!("3:{}", file.file_name), "words": file.words });
    }
    if !label_constants.is_empty() {
        doc["label_constants"] = json!(label_constants);
    }
    if !retained_labels.is_empty() {
        doc["retained_labels"] = json!(retained_labels);
    }
    if v2 {
        doc["initial_state"] = match options.initial.as_str() {
            "zero" => {
                json!({ "words": [], "bits": if control_system { json!([["SM", 1634, [true]]]) } else { json!([]) },
                              "labels": null, "timers": [] })
            }
            "dm" | "dm+labels" => initial::initial_dm(
                archive,
                control_system,
                &plan.rows,
                options.dm_member.as_deref(),
            )?,
            "latch" | "latch+labels" => {
                let (state, ranges) =
                    initial::initial_latch(archive, control_system, options.dm_member.as_deref())?;
                doc["latch_ranges"] = json!(ranges);
                state
            }
            mode => return Err(format!("初期状態が未対応 {mode}")),
        };
        if options.initial.ends_with("+labels") {
            doc["initial_state"]["labels"] = initial::label_initial(archive)?;
        }
        if !st_sheets.is_empty() {
            doc["st"] = json!(st_sheets);
        }
        if let Some(fbd) = fbd_json {
            doc["fbd"] = fbd;
            if !label_constants.is_empty() {
                doc["fbd"]["st"]["constant_labels"] = label_constants
                    .iter()
                    .map(|((table, row), value)| (format!("_lid/{table}/{row}"), json!(value)))
                    .collect::<serde_json::Map<_, _>>()
                    .into();
            }
        }
        if !sfc_blocks.is_empty() {
            doc["sfc"] = json!({
                "auto_start_block0": true,
                "blocks": sfc_blocks.into_values().collect::<Vec<_>>(),
            });
        }
    }
    let circuits: Vec<_> = ["rows", "st", "fbd", "sfc"].iter().filter_map(|key| doc.get(key)).collect();
    let label_name = |id: &str| symbols.declaration(id).map_or_else(|| id.to_owned(), |row| row.name.clone());
    settings::check_used(&unsupported_labels, label_name, &circuits)?;
    let waiting: Vec<_> = triggers
        .iter()
        .filter(|(_, trigger)| matches!(trigger, gx3sim_ir::Trigger::FixedScan { .. }))
        .map(|(name, _)| name)
        .collect();
    if !waiting.is_empty() {
        let own: Vec<&Value> = doc["plan"]["sheets"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|sheet| waiting.iter().any(|name| sheet["program_name"].as_str() == Some(name)))
            .map(|sheet| &sheet["key"])
            .collect();
        if !circuits.iter().any(|part| enables_interrupts(part, &own)) {
            // The CPU starts with interrupts disabled, so these stay in the plan but never run.
            let mut skipped: Vec<_> = doc["plan"]["sheets"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|sheet| own.contains(&&sheet["key"]))
                .map(|sheet| json!([sheet["program_position"], sheet["program_name"], "fixed_scan (no EI)"]))
                .collect();
            skipped.dedup();
            let all = doc["plan"]["skipped_programs"].as_array_mut().ok_or("plan without skipped programs")?;
            all.extend(skipped);
            all.sort_by_key(|own| own[0].as_u64());
        }
    }
    let parsed = decode(&doc)?;
    Ok((doc, parsed))
}

/// Whether an `EI` stands in the circuits outside the sheets of `own`.
fn enables_interrupts(part: &Value, own: &[&Value]) -> bool {
    match part {
        Value::String(text) => text == "EI",
        Value::Array(items) => items.iter().any(|item| enables_interrupts(item, own)),
        Value::Object(fields) => {
            !fields.get("key").is_some_and(|key| own.contains(&key))
                && fields.values().any(|value| enables_interrupts(value, own))
        }
        _ => false,
    }
}

/// Identity shared by the saved worksheet and its executable MIL row.
pub fn mil_row_key(sheet: &project::LdBlock) -> Result<(String, String)> {
    let basename = sheet
        .body_member
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default();
    let (prefix, _) = basename.split_once('_').ok_or("本文IDが不正")?;
    Ok((prefix.to_owned(), project::guid(&sheet.row_id)?))
}

fn st_source(archive: &Archive, sheet: &project::LdBlock) -> Result<String> {
    use database::{Database, Value};
    let rows = Database::member(archive, &sheet.body_member)?.query_params(
        "SELECT data FROM StBlocks WHERE lower(id)=lower(?) AND pos=?",
        &[Value::Text(sheet.row_id.clone()), Value::Real(sheet.pos)],
    )?;
    let [row] = rows.as_slice() else {
        return Err("STの本文行が一意に対応しない".into());
    };
    Ok(row[0].text().ok_or("ST本文がTEXT以外")?.to_owned())
}

fn fbd_source(archive: &Archive, sheet: &project::LdBlock) -> Result<Vec<u8>> {
    fbd_sheet_xml(archive, &sheet.body_member, &sheet.row_id)
}

fn fbd_sheet_xml(archive: &Archive, body_member: &str, row_id: &str) -> Result<Vec<u8>> {
    use database::{Database, Value};
    let rows = Database::member(archive, body_member)?.query_params(
        "SELECT data FROM worksheet WHERE lower(id)=lower(?)",
        &[Value::Text(row_id.into())],
    )?;
    let [row] = rows.as_slice() else {
        return Err("FBDの本文行が一意に対応しない".into());
    };
    Ok(row[0].blob().ok_or("FBD本文がUTF-16 BLOB以外")?.to_vec())
}

fn saved_mil(archive: &Archive, sheet: &project::LdBlock) -> Result<String> {
    converted_mil(
        archive,
        &sheet.mil_member,
        &sheet.row_id,
        database::Value::Real(sheet.mil_pos),
    )
}

fn converted_mil(
    archive: &Archive,
    member: &str,
    row_id: &str,
    pos: database::Value,
) -> Result<String> {
    let rows = database::Database::member(archive, member)?.query_params(
        "SELECT ConvTarget=1, quote(ConvTarget), CASE WHEN ConvTarget=1 THEN data END
         FROM MIL WHERE lower(id)=lower(?) AND pos=?",
        &[database::Value::Text(row_id.to_owned()), pos],
    )?;
    select_converted_mil(&rows)
}

fn select_converted_mil(rows: &[Vec<database::Value>]) -> Result<String> {
    let mut converted = rows.iter().filter(|row| row[0].integer() == Some(1));
    match (converted.next(), converted.next()) {
        (Some(row), None) => Ok(row[2].text().ok_or("MIL本文がTEXT以外")?.to_owned()),
        (None, None) if rows.len() == 1 => {
            let flag = rows[0][1]
                .text()
                .ok_or("MILのConvTargetの値を取得できない")?;
            Err(format!(
                "本文と行ID・Posが一致するMILは1件ですが、ConvTarget={flag} です（Rust変換の受入値は1）。\
                 GX Works3で作業コピーを全変換し、標準形式で保存して再試行してください。\
                 --tree-from を使う場合は、同じ全変換後のコピーから保存した圧縮GX3を指定してください。"
            ))
        }
        _ => Err("本文とMILの行ID・Posが一意に対応しない".into()),
    }
}

pub fn decode(doc: &Value) -> Result<gx3sim_ir::TrialIr> {
    let ir = gx3sim_ir::TrialIr::deserialize(doc).map_err(|e| e.to_string())?;
    ir.validate()?;
    Ok(ir)
}

/// Read saved MIL rows in database order for source inspection.
pub fn inspect_mil(archive: &Archive, member: &str) -> Result<Value> {
    let db = database::Database::member(archive, member)?;
    let mut output = Vec::new();
    for row in db.query("SELECT id,pos,data FROM MIL ORDER BY pos,id")? {
        let id = row[0].text().ok_or("MIL行IDがTEXT以外")?;
        let pos = match &row[1] {
            database::Value::Integer(n) => json!(n),
            database::Value::Real(n) if n.is_finite() => json!(n),
            _ => return Err(format!("{member} / {id}: MIL行位置が不正")),
        };
        let data = row[2]
            .text()
            .ok_or_else(|| format!("{member} / {id}: MIL本文がTEXT以外"))?;
        let entries = mil::mil_entries(data).map_err(|e| format!("{member} / {id}: {e}"))?;
        output.push(json!({ "id": id, "position": pos, "entries": entries }));
    }
    Ok(json!({ "member": member, "rows": output }))
}


#[cfg(test)]
mod converted_mil_tests {
    use super::select_converted_mil;
    use crate::database::Value;

    fn enabled() -> Vec<Value> {
        vec![
            Value::Integer(1),
            Value::Text("1".into()),
            Value::Text("saved".into()),
        ]
    }

    fn disabled(flag: &str) -> Vec<Value> {
        vec![Value::Integer(0), Value::Text(flag.into()), Value::Null]
    }

    #[test]
    fn reports_flag_only_for_a_unique_ineligible_row() {
        for flag in ["0", "2", "NULL"] {
            let message = select_converted_mil(&[disabled(flag)]).unwrap_err();
            assert!(message.contains(&format!("ConvTarget={flag}")));
            assert!(message.contains("作業コピーを全変換"));
        }
        for rows in [
            vec![],
            vec![disabled("0"), disabled("0")],
            vec![enabled(), enabled()],
        ] {
            assert_eq!(
                select_converted_mil(&rows).unwrap_err(),
                "本文とMILの行ID・Posが一意に対応しない"
            );
        }
    }

    #[test]
    fn still_requires_one_eligible_row_with_text() {
        assert_eq!(select_converted_mil(&[enabled()]).unwrap(), "saved");
        assert_eq!(
            select_converted_mil(&[disabled("0"), enabled()]).unwrap(),
            "saved"
        );
        let mut row = enabled();
        row[2] = Value::Null;
        assert_eq!(
            select_converted_mil(&[row]).unwrap_err(),
            "MIL本文がTEXT以外"
        );
    }
}

#[cfg(all(test, gx3sim_private_regressions))]
include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../private-regressions/gx3sim-reader/lib.rs"));

#[cfg(test)]
mod file_register_tests {
    use super::*;

    #[test]
    fn the_file_register_of_the_cpu_parameters_reaches_the_trial() {
        let read = |sample: &str| {
            let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples").join(sample);
            let (_, ir) = convert(&path, &Options::default()).unwrap();
            ir.register_file.map(|file| (file.name, file.words))
        };
        assert_eq!(read("ld-file-register.gx3"), Some(("3:FILEREG".into(), 65536)));
        assert_eq!(read("ld-pid.gx3"), None);
    }
}

#[cfg(test)]
mod st_call_tests {
    use super::*;
    use gx3sim_engine::scan_boundary::{AccessUnit, DeviceRange, ScanRunner};
    use gx3sim_ir::st::StNode;

    fn rename(node: &mut StNode, from: &str, to: &str) {
        if node.kind == "name" && node.value == from {
            node.value = to.into();
        }
        node.children.iter_mut().for_each(|child| rename(child, from, to));
    }

    /// The sample calls FN_THREE of the project, as FN_THREE(FN_BUMP(1), D100 + 1, FN_BUMP(1)) and as
    /// FN_THREE(D100, FN_BUMP(1), D100), where FN_BUMP adds to D100. GX Works3 reads 11, 12, 12 and 11, 11, 11 there.
    /// A call of ADD is saved in the same way, and its CPU simulator shows 33 for ADD(D100, FN_BUMP(1), D100).
    #[test]
    fn add_reads_three_inputs_in_the_order_of_a_function_of_the_project() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/st-function-forms.gx3");
        let (_, mut ir) = convert(&path, &Options::default()).unwrap();
        let mut found = 0;
        for body in ir.st.iter_mut().flatten().filter_map(|sheet| sheet.body.as_mut()) {
            body.statements.iter_mut().for_each(|node| rename(node, "FN_THREE", "ADD"));
            for call in body.calls.iter_mut().flat_map(|calls| &mut calls.calls).filter(|call| call.callee == "FN_THREE") {
                call.callee = "ADD".into();
                call.callee_origin = "external".into();
                for (index, argument) in call.arguments.iter_mut().enumerate() {
                    argument.formal_name = format!("IN{}", index + 1);
                }
                found += 1;
            }
        }
        assert_eq!(found, 2);
        let mut runner = ScanRunner::new(gx3sim_engine::Engine::new(&ir).unwrap());
        runner.scan().unwrap();
        let range = DeviceRange { area: "D".into(), start: 340, points: 8, unit: AccessUnit::Word };
        let values = runner.io().read(&[range]).unwrap();
        // The sum, two words that stay 0, and D100.
        assert_eq!(values[0], [35, 0, 0, 12, 33, 0, 0, 11]);
    }
}

#[cfg(test)]
mod trigger_tests {
    use super::*;

    #[test]
    fn an_ei_counts_only_outside_the_fixed_scan_programs() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/iec-periodic.gx3");
        let (doc, ir) = convert(&path, &Options::default()).unwrap();
        assert_eq!(ir.plan.triggers.len(), 5);
        assert!(ir.plan.skipped_programs.is_empty());
        let key = |name: &str| {
            let sheets = doc["plan"]["sheets"].as_array().unwrap();
            &sheets.iter().find(|sheet| sheet["program_name"] == name).unwrap()["key"]
        };
        // MAIN has the EI of the sample.
        assert!(enables_interrupts(&doc["st"], &[]));
        assert!(enables_interrupts(&doc["st"], &[key("FAST"), key("SLOW")]));
        assert!(!enables_interrupts(&doc["st"], &[key("MAIN")]));
    }
}
