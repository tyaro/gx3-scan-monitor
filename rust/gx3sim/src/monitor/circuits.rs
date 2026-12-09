//! Static sheet contents for the selected original.

use gx3sim_ir::TrialIr;
use gx3sim_reader::{
    archive::Archive, project::Language, project::ProjectSchedule, FbdLayoutReader, LdLayoutReader,
    StLayoutReader,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};

pub(super) const SHEET_WATCH_LIMIT: usize = 1024;

#[derive(Default)]
pub(super) struct Circuits {
    pub sheets: BTreeMap<String, Value>,
}

fn call_sites(drawing: &mut Value) -> impl Iterator<Item = &mut Value> {
    let ladder = drawing["language"] == "LD";
    drawing
        .get_mut(if ladder { "rungs" } else { "nodes" })
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
        .filter_map(move |item| {
            if ladder {
                item.get_mut("call")
            } else {
                Some(item)
            }
        })
        .filter(|call| call["callee_pou"].is_string())
}

impl Circuits {
    pub fn read(
        archive: &Archive,
        plan: &ProjectSchedule,
        ir: Option<&TrialIr>,
        project: &mut Value,
    ) -> Self {
        let mut result = Self::default();
        let mut blocks = BTreeMap::<_, Vec<Value>>::new();
        let mut default = None;
        let mut priority = 0;
        let diagnostics = project["diagnostics"]
            .as_array_mut()
            .expect("project diagnostics");
        let rows = plan
            .rows
            .iter()
            .chain(&plan.standby)
            .chain(&plan.zoom)
            .filter(|row| !row.empty_companion);
        let reader = rows
            .clone()
            .any(|row| row.language == Language::Fbd)
            .then(|| FbdLayoutReader::new(archive));
        let st = StLayoutReader::new(archive);
        let ld = LdLayoutReader::new(archive);
        let mut seen_ld = HashSet::new();
        let mut additional_blocks = BTreeMap::new();
        for row in rows {
            let (language, content) = match row.language {
                Language::Fbd => {
                    let drawing = match reader.as_ref().expect("FBD rows have a drawing reader") {
                        Ok(reader) => reader.sheet(&row.body_member, &row.row_id),
                        Err(error) => Err(error.clone()),
                    };
                    ("FBD", drawing)
                }
                Language::St => ("ST", st.sheet(row, ir)),
                Language::Ld
                    if seen_ld.insert((
                        row.program_position,
                        row.block_position,
                        &row.body_member,
                    )) =>
                {
                    ("LD", ld.sheet(row, ir))
                }
                _ => continue,
            };
            let id = format!(
                "{}-{}-{}{}",
                row.program_position,
                row.block_position,
                row.sheet_position,
                if language == "LD" { "-ld" } else { "" }
            );
            let mut content = match content {
                Ok(content) => content,
                Err(error) => {
                    diagnostics.push(json!(format!(
                        "{} / {} / {}: {error}",
                        row.program_name, row.block_name, row.body_member
                    )));
                    json!({"read_error": error})
                }
            };
            let title = format!(
                "{} / {} · {language} {}",
                row.program_name, row.block_name, row.sheet_position
            );
            if language == "ST" {
                let mut sheet_devices = HashSet::new();
                let devices: Vec<_> = content["references"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|reference| reference["device"].as_str())
                    .filter(|name| sheet_devices.insert(*name))
                    .collect();
                content["devices"] = json!(devices);
            }
            let count = content["devices"].as_array().map_or(0, Vec::len);
            if let Some(items) = content["diagnostics"]
                .as_array_mut()
                .filter(|_| count > SHEET_WATCH_LIMIT)
            {
                items.push(json!(format!(
                    "監視点{count}件のうち先頭{SHEET_WATCH_LIMIT}件を確定ENDから取得します"
                )));
            }
            let rank = if content["read_error"].is_string() {
                0
            } else if language == "FBD" {
                2 + u8::from(
                    content["wires"]
                        .as_array()
                        .is_some_and(|wires| !wires.is_empty()),
                ) + u8::from(
                    content["devices"]
                        .as_array()
                        .is_some_and(|devices| !devices.is_empty()),
                )
            } else if language == "LD" {
                2 + u8::from(count != 0)
            } else {
                1
            };
            if rank > priority {
                priority = rank;
                default = Some(id.clone());
            }
            content["id"] = json!(id);
            content["title"] = json!(title);
            content["language"] = json!(language);
            content["project_sha256"] = json!(archive.sha256());
            content["source"] = json!({"body_member": row.body_member, "row_id": row.row_id, "mil_member": row.mil_member});
            if language == "FBD" && content["read_error"].is_null() {
                let compiled = ir.and_then(|doc| doc.fbd.as_ref()).and_then(|section| {
                    let key = gx3sim_reader::mil_row_key(row).ok()?;
                    section.sheets.iter().find(|sheet| sheet.key == key)
                });
                if let Some(compiled) =
                    compiled.filter(|sheet| !sheet.row.binding.trace_logic.is_empty())
                {
                    content["trace_logic"] = json!(compiled.row.binding.trace_logic);
                    content["fc_trace"] = json!({"pou":gx3sim_ir::fbd::worksheet_trace_key(&compiled.key),
                        "kind":"FBD","can_step":true,"sheets":[{"id":id,"title":title,"language":"FBD","position":1}]});
                }
            }
            let block = (row.program_position, row.block_position - 1);
            additional_blocks.entry(block).or_insert_with(|| json!({"program_position":block.0,
                "block_position":block.1,"program_name":row.program_name,"block_name":row.block_name}));
            let mut descriptor = json!({
                "id": id, "title": title, "language": language, "position": row.sheet_position,
                "body_member": row.body_member, "read_error": content["read_error"],
            });
            if content["read_error"].is_null() {
                match row.language {
                    Language::St if content["execution"]["key"].is_array() => {
                        descriptor["execution_key"] = content["execution"]["key"].clone();
                    }
                    Language::Fbd => {
                        if let Ok(key) = gx3sim_reader::mil_row_key(row) {
                            descriptor["execution_key"] = json!(key);
                        }
                    }
                    _ => {}
                }
            }
            blocks.entry(block).or_default().push(descriptor);
            result.sheets.insert(id, content);
        }
        let callee_blocks = result.read_callee_sheets(archive, &ld, reader, ir);
        if let Some(items) = project["blocks"].as_array_mut() {
            for block in items.iter_mut() {
                let key = (
                    block["program_position"].as_u64(),
                    block["block_position"].as_u64(),
                );
                if let (Some(program), Some(position)) = key {
                    let key = (program as usize, position as usize);
                    additional_blocks.remove(&key);
                    if let Some(sheets) = blocks.get(&key) {
                        block["sheets"] = json!(sheets);
                    }
                }
            }
            for (key, mut block) in additional_blocks {
                block["sheets"] = json!(blocks[&key]);
                items.push(block);
            }
            items.sort_by_key(|block| {
                (
                    block["program_position"].as_u64(),
                    block["block_position"].as_u64(),
                )
            });
            items.extend(callee_blocks);
        }
        project["default_sheet"] = json!(default);
        result
    }

    fn read_callee_sheets<'a>(
        &mut self,
        archive: &'a Archive,
        ld: &LdLayoutReader<'a>,
        mut fbd: Option<Result<FbdLayoutReader<'a>, String>>,
        ir: Option<&TrialIr>,
    ) -> Vec<Value> {
        let referenced = |sheet: &mut Value| {
            call_sites(sheet)
                .filter_map(|call| call["callee_pou"].as_str().map(str::to_owned))
                .collect::<Vec<_>>()
        };
        let mut pending: BTreeSet<_> = self.sheets.values_mut().flat_map(referenced).collect();
        let mut visited = HashSet::new();
        let mut targets = BTreeMap::new();
        let mut blocks = Vec::new();
        while let Some(pou) = pending.pop_first() {
            if !visited.insert(pou.clone()) {
                continue;
            }
            let Ok(definition) = ld.callee_rows(&pou) else {
                continue;
            };
            let (is_fb, rows) = (definition.is_fb, definition.rows);
            let prefix = if is_fb { "fb" } else { "fc" };
            let Some(name) = rows.first().map(|row| row.block_name.clone()) else {
                continue;
            };
            let compiled = ir
                .and_then(|ir| ir.fbd.as_ref())
                .and_then(|section| {
                    if is_fb {
                        section.fb_bodies.get(&name).map(|body| &body.rows)
                    } else {
                        section.functions.get(&pou).map(|body| &body.rows)
                    }
                })
                .filter(|compiled| compiled.len() == rows.len());
            let trace_key = if is_fb {
                format!("fb/{name}")
            } else {
                pou.clone()
            };
            let mut sheets = Vec::new();
            let mut seen_ld = HashSet::new();
            for (index, row) in rows
                .iter()
                .enumerate()
                .filter(|(_, row)| !row.empty_companion)
            {
                let (language, drawing) = match row.language {
                    Language::Ld if seen_ld.insert(&row.body_member) => ("LD", ld.sheet(row, None)),
                    Language::St => ("ST", StLayoutReader::new(archive).sheet(row, None)),
                    Language::Fbd => (
                        "FBD",
                        fbd.get_or_insert_with(|| FbdLayoutReader::new(archive))
                            .as_ref()
                            .map_err(Clone::clone)
                            .and_then(|reader| match definition.table.as_deref() {
                                Some(table) => {
                                    reader.function_sheet(&row.body_member, &row.row_id, table)
                                }
                                _ => reader.sheet(&row.body_member, &row.row_id),
                            }),
                    ),
                    _ => continue,
                };
                let Ok(mut drawing) = drawing else { continue };
                let position = row.sheet_position;
                if language == "FBD" && position == index + 1 {
                    if let Some(trace) = compiled
                        .map(|rows| &rows[index].binding.trace_logic)
                        .filter(|blocks| !blocks.is_empty())
                    {
                        drawing["trace_logic"] = json!(trace);
                    }
                }
                let id = format!("{prefix}-{pou}-{position}");
                let title = format!("{name} · {language} {position}");
                drawing["id"] = json!(id);
                drawing["title"] = json!(title);
                drawing["language"] = json!(language);
                drawing["project_sha256"] = json!(archive.sha256());
                drawing["source"] = json!({"body_member":row.body_member,"row_id":row.row_id,"mil_member":row.mil_member});
                pending.extend(referenced(&mut drawing));
                sheets.push(json!({"id":id,"title":title,"language":language,"position":position,"body_member":row.body_member}));
                self.sheets.insert(id, drawing);
            }
            for descriptor in &sheets {
                let id = descriptor["id"].as_str().expect("callable sheet id");
                self.sheets.get_mut(id).expect("callable drawing")["fc_trace"] = json!({
                    "pou":trace_key,"kind":if is_fb {"FB"}else{"FC"},"can_step":!is_fb,
                    "names":definition.names,"table":definition.table,"sheets":sheets});
            }
            if let Some(first) = sheets.first() {
                targets.insert(pou, first["id"].clone());
                blocks.push(json!({"program_position":0,"block_position":blocks.len(),
                    "program_name":"ファンクションブロック・関数","block_name":name,"sheets":sheets}));
            }
        }
        for sheet in self.sheets.values_mut() {
            for call in call_sites(sheet) {
                if let Some(id) = call["callee_pou"].as_str().and_then(|pou| targets.get(pou)) {
                    call["callee_sheet"] = id.clone();
                }
            }
        }
        blocks
    }

    pub fn unassigned_ladder(archive: &Archive, project: &mut Value) -> Self {
        let reader = LdLayoutReader::new(archive);
        let mut result = Self::default();
        let mut blocks = Vec::new();
        let names = gx3sim_reader::project::ld_body_names(archive).unwrap_or_default();
        let members = archive
            .names()
            .filter(|member| member.to_ascii_lowercase().ends_with("_lddb.db"));
        for (index, member) in members.enumerate() {
            let id = format!("saved-ld-{}", index + 1);
            let basename = member.rsplit(['/', '\\']).next().unwrap_or(member);
            let title = names.get(member).map_or(basename, String::as_str);
            let mut content = reader
                .body(member, None)
                .unwrap_or_else(|error| json!({"read_error":error}));
            content["id"] = json!(id);
            content["title"] = json!(title);
            content["language"] = json!("LD");
            content["project_sha256"] = json!(archive.sha256());
            content["source"] = json!({"body_member":member});
            if project["default_sheet"].is_null() && content["read_error"].is_null() {
                project["default_sheet"] = json!(id);
            }
            blocks.push(json!({"program_position":1,"block_position":index,"program_name":"対応未確定の保存LD",
               "block_name":title,"sheets":[{"id":id,"title":title,"position":index+1,"language":"LD","read_error":content["read_error"]}]}));
            result.sheets.insert(id, content);
        }
        if !blocks.is_empty() {
            blocks.extend(result.read_callee_sheets(archive, &reader, None, None));
            project["readiness"] = json!("viewable");
            project["blocks"] = json!(blocks);
            project["diagnostics"].as_array_mut().expect("project diagnostics")
                .push(json!("保存LDを確認できたPOU名、または本文メンバー名で表示します。実行順と実行行の対応は未確定です"));
        }
        result
    }
}
