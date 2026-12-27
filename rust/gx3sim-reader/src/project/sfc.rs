//! An SFC StepInfo contains compiled diagram rows followed by Zoom source rows.
use super::{file, guid, pos, Archive, Database, Files, Value};
use crate::mil::{mil_entries, MilEntry};
use std::collections::{BTreeSet, HashSet};

pub(super) struct Diagram {
    pub id: u64,
    pub body: String,
    pub mil: String,
    pub row_id: String,
    pub zoom: HashSet<u64>,
}
pub(super) fn diagram(
    a: &Archive,
    files: &Files,
    rows: &[Vec<Value>],
) -> Result<Option<Diagram>, String> {
    let body_ids = rows
        .iter()
        .map(|r| {
            r[2].integer()
                .map(|i| i as u64)
                .ok_or_else(|| {
                    let block = r[1].text().unwrap_or_default();
                    format!("StepInfoの本文を決められない {block}（最適化しない変換では本文番号が保存されない）")
                })
        })
        .collect::<Result<HashSet<_>, _>>()?;
    let mut ids = body_ids
        .iter()
        .copied()
        .filter(|id| files.contains_key(&format!("{id:016x}_sfcdb.db")));
    let Some(id) = ids.next() else {
        return Ok(None);
    };
    if ids.next().is_some() {
        return Err("multiple SFC diagrams in one POU".into());
    }
    let body = file(files, &format!("{id:016x}_sfcdb.db"))?.to_owned();
    let mil = file(files, &format!("{id:016x}_mildb.db"))?.to_owned();
    let sheets = Database::member(a, &body)?.query("SELECT id FROM worksheet")?;
    let [sheet] = sheets.as_slice() else {
        return Err(format!("{body}: expected one diagram"));
    };
    let row_id = sheet[0]
        .text()
        .ok_or("SFC source GUID is missing")?
        .to_owned();
    guid(&row_id)?;
    let expected = rows
        .iter()
        .filter(|r| r[2].integer().map(|v| v as u64) == Some(id))
        .map(|r| {
            Ok((
                guid(r[1].text().ok_or("invalid SFC StepInfo GUID")?)?,
                pos(&r[0])?.to_bits(),
            ))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let mut actual = vec![];
    let mut zoom = HashSet::new();
    let mut positions = BTreeSet::new();
    for row in Database::member(a, &mil)?.query("SELECT id,pos,data FROM MIL ORDER BY pos")? {
        let p = pos(&row[1])?.to_bits();
        if !positions.insert(p) {
            return Err(format!("{mil}: duplicate SFC MIL position"));
        }
        actual.push((guid(row[0].text().ok_or("invalid SFC MIL GUID")?)?, p));
        for entry in mil_entries(row[2].text().ok_or("invalid SFC MIL payload")?)? {
            if let MilEntry::Annotation {
                key, parameters, ..
            } = entry
            {
                if key == "@BE/INLINE" {
                    let sources: Vec<_> = parameters.iter().filter(|(k, _)| k == "src").collect();
                    let [(_, source)] = sources.as_slice() else {
                        return Err(format!("{mil}: ambiguous Zoom source"));
                    };
                    zoom.insert(super::id(source)?);
                }
            }
        }
    }
    if actual != expected {
        return Err(format!("{body}: ordered SFC MIL rows differ from StepInfo"));
    }
    if !body_ids
        .into_iter()
        .filter(|&v| v != id)
        .collect::<HashSet<_>>()
        .eq(&zoom)
    {
        return Err(format!(
            "{body}: StepInfo Zoom IDs differ from compiled diagram"
        ));
    }
    Ok(Some(Diagram {
        id,
        body,
        mil,
        row_id,
        zoom,
    }))
}
