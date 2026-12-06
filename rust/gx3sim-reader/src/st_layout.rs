//! Saved ST source and the monitor points proven by its compiled worksheet.
use crate::{mil, mil_row_key, project, saved_mil, st, st_source, Archive, Result, Symbols};
use gx3sim_ir::{st::StBody, TrialIr};
use serde::Serialize;
use serde_json::{json, Value};
use std::cell::OnceCell;
use std::collections::BTreeSet;

#[derive(Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Reference {
    pub start: i64,
    pub end: i64,
    pub device: String,
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(skip)]
    pub operand: String,
}

/// Reads multiple ST rows from the same archive, sharing the symbol declarations.
pub struct StLayoutReader<'a> {
    archive: &'a Archive,
    symbols: OnceCell<Result<Symbols>>,
}

impl<'a> StLayoutReader<'a> {
    pub fn new(archive: &'a Archive) -> Self {
        Self {
            archive,
            symbols: OnceCell::new(),
        }
    }

    fn references(
        &self,
        row: &project::LdBlock,
        text: &str,
        body: &StBody,
    ) -> Result<Vec<Reference>> {
        let entries = mil::mil_entries(&saved_mil(self.archive, row)?)?;
        let symbols = self
            .symbols
            .get_or_init(|| Symbols::open(self.archive))
            .as_ref()
            .map_err(Clone::clone)?;
        let table = symbols.program_scope(&entries)?.unwrap_or_default();
        let mut refs = Vec::new();
        st::scheduled_worksheet(
            &row.block_name,
            text,
            entries,
            &row.body_member,
            &table,
            symbols,
            Some(&mut refs),
        )?;
        let spans: BTreeSet<_> = body
            .devices
            .iter()
            .map(|(s, e, op)| (*s, *e, op.as_str()))
            .collect();
        refs.retain(|r| spans.contains(&(r.start, r.end, r.operand.as_str())));
        refs.sort_unstable();
        refs.dedup();
        Ok(refs)
    }

    /// Read the exact saved ST row and join its identity to the scheduled executable.
    pub fn sheet(&self, row: &project::LdBlock, ir: Option<&TrialIr>) -> Result<Value> {
        if row.language != project::Language::St {
            return Err("ST以外の本文が指定されました".into());
        }
        let text = st_source(self.archive, row)?;
        let mut execution = Value::Null;
        let mut refs = Vec::new();
        let mut diagnostics = Vec::new();
        if let Some(ir) = ir.filter(|doc| doc.source.sha256 == self.archive.sha256()) {
            let key = (row.body_member.clone(), row.row_id.clone());
            let scheduled = |language: &str, key: &gx3sim_ir::Key| {
                ir.plan
                    .sheets
                    .iter()
                    .any(|s| s.language == language && s.key == *key)
            };
            if let Some(sheet) = ir
                .st
                .iter()
                .flatten()
                .find(|s| s.key == key && scheduled("ST", &key))
            {
                if let Some(body) = &sheet.body {
                    execution = json!({"language":"ST","key":key});
                    match self.references(row, &text, body) {
                        Ok(points) => refs = points,
                        Err(error) => diagnostics.push(error),
                    }
                } else if let Some(reason) = &sheet.stop {
                    diagnostics.push(reason.clone());
                }
            } else if let Ok(key) = mil_row_key(row) {
                if scheduled("FBD", &key)
                    && ir
                        .fbd
                        .as_ref()
                        .is_some_and(|f| f.sheets.iter().any(|s| s.key == key))
                {
                    execution = json!({"language":"FBD","key":key});
                    diagnostics.push(
                        "FBDとして実行されるSTです。ソース位置に対応する監視点はありません".into(),
                    );
                }
            }
        }
        if execution.is_null() {
            diagnostics.push("保存ST本文に対応する実行行を確認できません".into());
        }
        Ok(
            json!({"text":text, "execution":execution, "references":refs, "diagnostics":diagnostics}),
        )
    }
}

#[cfg(all(test, gx3sim_private_regressions))]
mod tests {
    use super::*;
    use crate::{convert, tree::Tree, Options};
    use std::path::PathBuf;

    #[cfg(gx3sim_private_regressions)]
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../private-regressions/gx3sim-reader/st_layout-1.rs"));
    #[cfg(gx3sim_private_regressions)]
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../private-regressions/gx3sim-reader/st_layout-2.rs"));
}
