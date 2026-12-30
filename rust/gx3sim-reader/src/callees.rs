//! Prepare the callable definitions reachable from verified program MIL.
use crate::project::Language;
use crate::symbols::{PouKind, Symbols};
use crate::{fbd, fbd_source, ld, mil, saved_mil, st, st_source, Archive, CallablePou, Result, SheetMil};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(crate) struct Callees {
    pending: BTreeSet<String>,
    seen: BTreeSet<String>,
    ld_fbs: BTreeMap<String, Value>,
    ld_functions: BTreeMap<String, Value>,
    st_fbs: BTreeMap<String, Value>,
    st_functions: BTreeMap<String, Value>,
    st_function_sources: BTreeMap<String, (String, String)>,
    st_expression_tables: BTreeMap<String, String>,
    fb_languages: BTreeMap<String, [&'static str; 1]>,
    library_fbs: BTreeMap<String, Value>,
}

impl Callees {
    pub fn has_references(&self) -> bool {
        !self.pending.is_empty() || !self.library_fbs.is_empty()
    }

    pub(crate) fn add(&mut self, id: &str) {
        if !self.seen.contains(id) {
            self.pending.insert(id.into());
        }
    }

    pub fn ld_references(&mut self, rows: &[Value], symbols: &Symbols) -> Result<()> {
        for row in rows {
            let call = &row["call"];
            if call.is_null() {
                continue;
            }
            match call["kind"].as_str() {
                Some("FB") => {
                    let name = call["type_name"].as_str().ok_or("LD FB型名がありません")?;
                    let (id, _) = symbols
                        .fb(name)
                        .ok_or_else(|| format!("LD FB定義が不明 {name}"))?;
                    self.add(id);
                }
                Some("関数") => {
                    let id = call["target"]
                        .as_str()
                        .and_then(|s| s.strip_prefix("e{id=_pouid/"))
                        .and_then(|s| s.strip_suffix('}'))
                        .ok_or("LD FUNのPOU IDが不正")?;
                    self.add(id);
                }
                _ => return Err("LD呼出しの種別が不正".into()),
            }
        }
        Ok(())
    }

    fn fbd_references(&mut self, fbd: &fbd::Section, symbols: &Symbols) -> Result<()> {
        for (kind, target) in fbd.calls() {
            if kind == "fun" {
                self.add(&target);
            } else if kind == "library" {
                if let std::collections::btree_map::Entry::Vacant(entry) =
                    self.library_fbs.entry(target)
                {
                    let (table, rows) = symbols
                        .library_fb(entry.key())
                        .ok_or_else(|| format!("FBDの汎用FB宣言が不明 {}", entry.key()))?;
                    entry.insert(json!({"table":table,"rows":rows}));
                }
            } else {
                let (id, _) = symbols
                    .fb(&target)
                    .ok_or_else(|| format!("FBD FB定義が不明 {target}"))?;
                self.add(id);
            }
        }
        Ok(())
    }

    pub fn st_references(&mut self, body: &Value, symbols: &Symbols) -> Result<()> {
        for call in body["calls"]["calls"].as_array().into_iter().flatten() {
            if call["callee_origin"] == "native_fb" {
                let name = call["fb_type"].as_str().ok_or("ST library FB has no type")?;
                let (table, rows) = symbols.library_fb(name).ok_or_else(|| format!("STの汎用FB宣言が不明 {name}"))?;
                self.library_fbs.entry(name.into()).or_insert_with(|| json!({"table":table,"rows":rows}));
                continue;
            }
            let kind = match call["callee_origin"].as_str() {
                Some("project") => PouKind::Function,
                Some("project_fb") => PouKind::Fb,
                _ => continue,
            };
            let id = call["callee_pou"]
                .as_str()
                .ok_or("ST call has no project POU ID")?;
            let table = call["callee_table"]
                .as_str()
                .ok_or("ST call has no label table")?;
            let target = symbols
                .pou(id)
                .ok_or_else(|| format!("ST function POU {id} is missing"))?;
            if target.kind != kind || target.table.as_deref() != Some(table) {
                return Err(format!(
                    "ST function {} has a different declaration table",
                    target.name
                ));
            }
            if kind == PouKind::Function {
                self.st_expression_tables.insert(id.into(), table.into());
            }
            self.add(id);
        }
        Ok(())
    }

    pub fn load(
        &mut self,
        archive: &Archive,
        symbols: &Symbols,
        fbd: &mut fbd::Section,
        plan: &mut ld::Conversion,
        mut captured: Option<&mut Vec<SheetMil>>,
    ) -> Result<()> {
        self.fbd_references(fbd, symbols)?;
        while let Some(id) = self.pending.pop_first() {
            self.seen.insert(id.clone());
            let pou = symbols
                .pou(&id)
                .ok_or_else(|| format!("POU {id} の呼出し先が不明"))?;
            let name = &pou.name;
            let is_fb = pou.kind == PouKind::Fb;
            let table = pou
                .table
                .as_deref()
                .ok_or_else(|| format!("{name} ({id}): 呼出し先ラベル表が不明"))?;
            let owner = captured.as_ref().map(|_| CallablePou {
                id: id.clone(),
                name: name.clone(),
                is_fb,
                table: table.into(),
            });
            let body = symbols
                .pou_body(archive, &id)
                .map_err(|e| format!("{name} ({id}): {e}"))?;
            let sheets = &body.sheets;
            let language = match body.language {
                Language::Ld => {
                    let converted = ld::callee_rows(archive, &body, symbols)
                        .map_err(|e| format!("{name} ({id}): {e}"))?;
                    if !converted.targets.is_empty() || !converted.standby.is_empty() {
                        return Err(format!("{name} ({id}): LD呼出し先のプログラム制御は未対応"));
                    }
                    let keys: Vec<_> = converted
                        .rows
                        .iter()
                        .map(|row| row["key"].clone())
                        .collect();
                    if keys
                        .iter()
                        .any(|key| !sheets.iter().any(|s| key[1] == s.row_id))
                    {
                        return Err(format!(
                            "{name} ({id}): StepInfoで所有を確認できないLD実行行"
                        ));
                    }
                    self.ld_references(&converted.rows, symbols)?;
                    if let (Some(captured), Some(owner)) = (&mut captured, &owner) {
                        for key in &keys {
                            let key = serde_json::from_value(key.clone()).map_err(|e| e.to_string())?;
                            captured.push(SheetMil::new(
                                key, Language::Ld, Some(owner.clone()), vec![], symbols,
                            ));
                        }
                    }
                    plan.rows.extend(converted.rows);
                    plan.versions.extend(converted.versions);
                    if is_fb {
                        let mut value = json!({"table":table,"rows":keys});
                        if symbols.is_macro_fb(archive, &id)? {
                            value["macro_type"] = json!(true);
                        }
                        self.ld_fbs.insert(name.clone(), value);
                    } else {
                        self.ld_functions.insert(id, json!({
                            "table":table,"name":name,"version":"ld-function-bodies-provisional-1","rows":keys,
                        }));
                    }
                    "LD"
                }
                Language::St => {
                    let [sheet] = sheets.as_slice() else {
                        return Err(format!("{name}: ST呼出し本文が複数行に分かれています"));
                    };
                    let raw_mil = saved_mil(archive, sheet)?;
                    let value = st::worksheet(
                        if is_fb { name } else { &id },
                        &st_source(archive, sheet)?,
                        &raw_mil,
                        table,
                        Some(symbols),
                    )
                    .map_err(|e| format!("{name} ({id}): {e}"))?;
                    self.st_references(&value, symbols)
                        .map_err(|e| format!("{name} ({id}): {e}"))?;
                    if let (Some(captured), Some(owner)) = (&mut captured, &owner) {
                        let mut saved = SheetMil::new(
                            (sheet.body_member.clone(), sheet.row_id.clone()),
                            Language::St,
                            Some(owner.clone()),
                            mil::mil_entries(&raw_mil)?,
                            symbols,
                        );
                        saved.st_fb_calls = SheetMil::bound_st_fb_calls(&value)?;
                        captured.push(saved);
                    }
                    if is_fb {
                        let mut value = value;
                        if symbols.is_macro_fb(archive, &id)? {
                            value["macro_type"] = json!(true);
                        }
                        self.st_fbs.insert(name.clone(), value);
                    } else {
                        self.st_function_sources.insert(
                            id.clone(),
                            (sheet.body_member.clone(), sheet.row_id.clone()),
                        );
                        self.st_functions.insert(id, value);
                    }
                    "ST"
                }
                Language::Fbd => {
                    let mut saved = Vec::new();
                    for sheet in sheets {
                        // Symbols proved the exact empty payload at the saved position. Such
                        // a terminal entry has no diagram and can have ConvTarget zero.
                        let (mil, xml) = if sheet.empty_companion {
                            ("V1:0:".to_owned(), Vec::new())
                        } else {
                            (saved_mil(archive, sheet)?, fbd_source(archive, sheet)?)
                        };
                        saved.push((sheet, mil, xml));
                    }
                    let source: Vec<_> = saved
                        .iter()
                        .map(|(sheet, mil, xml)| (*sheet, mil.as_str(), xml.as_slice()))
                        .collect();
                    fbd.push_body((&id, name, is_fb), &source, (symbols, table, archive))
                        .map_err(|e| format!("{name} ({id}): {e}"))?;
                    if let (Some(captured), Some(owner)) = (&mut captured, &owner) {
                        for (sheet, raw_mil, _) in
                            saved.iter().filter(|(sheet, _, _)| !sheet.empty_companion)
                        {
                            captured.push(SheetMil::new(
                                (sheet.body_member.clone(), sheet.row_id.clone()),
                                Language::Fbd,
                                Some(owner.clone()),
                                mil::mil_entries(raw_mil)?,
                                symbols,
                            ));
                        }
                    }
                    self.fbd_references(fbd, symbols)?;
                    "FBD"
                }
                Language::Sfc => return Err(format!("{name}: SFCのFB/FUN呼出し本文は未対応")),
            };
            if is_fb {
                self.fb_languages.insert(name.clone(), [language]);
            }
        }
        Ok(())
    }

    pub fn finish(
        self,
        mut section: Value,
        plan: &mut ld::Conversion,
        symbols: &Symbols,
        archive: &Archive,
    ) -> Result<Value> {
        let mut versions = BTreeSet::from([fbd::VERSION]);
        if !self.ld_fbs.is_empty() {
            versions.insert("ld-fb-calls-provisional-1");
        }
        if !self.ld_functions.is_empty() {
            versions.insert("ld-function-bodies-provisional-1");
        }
        if !self.st_fbs.is_empty() || !self.st_functions.is_empty() {
            versions.extend(st::MODELS);
            versions.insert(gx3sim_ir::st::BODY_VERSION);
        }
        for (key, declaration) in symbols.declarations() {
            if declaration.type_id == 99
                && symbols.fb(&declaration.type_name).is_some_and(|(id, pou)| {
                    self.seen.contains(id) && pou.table == declaration.target_table
                })
            {
                section["fb_instances"][key] = json!(declaration.type_name);
            }
        }
        section["table_classes"] = json!(crate::settings::fbd_classes(archive)?);
        section["project_pous"] = json!(symbols.pous().map(|(id, _)| id).collect::<Vec<_>>());
        for (_, pou) in symbols.pous().filter(|(id, _)| self.seen.contains(*id)) {
            if let Some(table) = pou
                .table
                .as_deref()
                .filter(|_| pou.kind == PouKind::Function)
            {
                section["table_names"][table] = json!(pou.name);
            }
        }
        section["fb_languages"] = json!(self.fb_languages);
        section["ld_fb_types"] = json!(self.ld_fbs.keys().collect::<Vec<_>>());
        section["ld_fbs"] = json!(self.ld_fbs);
        section["ld_functions"] = json!(self.ld_functions);
        section["library_fbs"] = json!(self.library_fbs);
        section["aggregates"] = crate::settings::fbd_aggregates(archive)?;
        section["st"]["functions"] =
            json!(self.st_expression_functions(symbols, &section["functions"])?);
        section["st"]["fb_bodies"] = json!(self.st_fbs);
        section["st"]["function_bodies"] = json!(self.st_functions);
        plan.versions.extend(versions.iter().copied());
        let collected =
            section["sheets"]
                .as_array()
                .into_iter()
                .flatten()
                .chain(["functions", "fb_bodies"].into_iter().flat_map(|key| {
                    section[key].as_object().into_iter().flat_map(|bodies| {
                        bodies
                            .values()
                            .flat_map(|body| body["rows"].as_array().into_iter().flatten())
                    })
                }))
                .flat_map(|row| {
                    let binding = &row["binding"];
                    binding["ld_forms"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|form| form["version"].as_str())
                        .chain(
                            binding["functions"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(|call| call["model"]["version"].as_str()),
                        )
                        .chain(binding["inline_actions"].as_object().into_iter().flat_map(
                            |actions| {
                                actions.values().flat_map(|action| {
                                    let body = &action["body"];
                                    body["version"].as_str().into_iter().chain(
                                        body["models"].as_object().into_iter().flat_map(|models| {
                                            models.values().filter_map(Value::as_str)
                                        }),
                                    )
                                })
                            },
                        ))
                });
        let versions: BTreeSet<_> = versions.into_iter().chain(collected).collect();
        section["model_versions"] = json!(versions);
        Ok(section)
    }

    fn st_expression_functions(
        &self,
        symbols: &Symbols,
        fbd_functions: &Value,
    ) -> Result<BTreeMap<&str, Value>> {
        let mut expressions = BTreeMap::new();
        for (id, table) in &self.st_expression_tables {
            if self.ld_functions.contains_key(id) || fbd_functions.get(id).is_some() {
                continue;
            }
            let target = symbols
                .pou(id)
                .ok_or("missing ST expression function target")?;
            let body = self.st_functions.get(id).ok_or_else(|| {
                format!(
                    "ST expression function {} has no supported ST body",
                    target.name
                )
            })?;
            let (member, row) = self
                .st_function_sources
                .get(id)
                .ok_or("missing source for ST expression function")?;
            let prefix = format!("_lid/{table}/");
            // The labels inside a member's indexes are listed as labels too.
            let own_members = body["members"].as_array().is_some_and(|members| {
                members.iter().all(|member| {
                    let operand = member[2].as_str().unwrap_or_default();
                    operand.find("_lid/").is_some_and(|at| operand[at..].starts_with(&prefix))
                })
            });
            if body["table"] != *table || !own_members {
                return Err(format!(
                    "ST expression function {} has non-local operands",
                    target.name
                ));
            }
            let rows = body["labels"]
                .as_array()
                .ok_or("missing ST function label spans")?
                .iter()
                .map(|span| {
                    let start = span[0].as_i64().ok_or("invalid ST function label span")?;
                    let end = span[1].as_i64().ok_or("invalid ST function label span")?;
                    let index = span[2]
                        .as_str()
                        .and_then(|key| key.strip_prefix(&prefix))
                        .and_then(|row| row.parse::<i64>().ok())
                        .ok_or("unsupported non-local ST function label")?;
                    Ok::<_, &str>((start, end, index))
                })
                .collect::<std::result::Result<Vec<_>, _>>()?;
            expressions.insert(
                id.as_str(),
                json!({
                    "models": body["models"],
                    "definition": {
                        "pou_id": id, "name": target.name, "table": table,
                        "body_member": member, "row_id": row,
                        "version": body["models"]["function"], "verification": "provisional_oracle",
                        "statements": body["statements"], "operators": body["operators"],
                        "calls": body["calls"], "rows": rows, "members": body["members"],
                        "devices": body["devices"],
                        "shapes": body["shapes"], "lines": body["lines"],
                        "string_limits": body.get("string_limits").cloned().unwrap_or_else(|| json!({})),
                    },
                }),
            );
        }
        Ok(expressions)
    }
}

#[cfg(all(test, gx3sim_private_regressions))]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[cfg(gx3sim_private_regressions)]
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../private-regressions/gx3sim-reader/callees-1.rs"));
}
