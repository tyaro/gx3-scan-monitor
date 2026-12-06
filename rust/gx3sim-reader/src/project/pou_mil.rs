//! Locate a whole-POU compilation using the complete multiset of StepInfo keys.
use super::{guid, pos, Archive, Database, Value};
use std::collections::HashMap;

type Keys = Vec<(String, u64)>;
pub(crate) struct Index(HashMap<(String, Keys), Vec<String>>);

fn directory(member: &str) -> String {
    member
        .replace('\\', "/")
        .rsplit_once('/')
        .map(|(parent, _)| parent.to_owned())
        .unwrap_or_default()
}

fn keys(rows: impl Iterator<Item = Result<(String, f64), String>>) -> Result<Keys, String> {
    let mut result = rows
        .map(|r| r.map(|(guid, pos)| (guid, if pos == 0. { 0 } else { pos.to_bits() })))
        .collect::<Result<Vec<_>, _>>()?;
    result.sort();
    Ok(result)
}
impl Index {
    pub(crate) fn open(a: &Archive) -> Result<Self, String> {
        let mut by_keys = HashMap::new();
        for m in a.members().iter().filter(|m| {
            !m.is_dir && m.size > 0 && m.name.to_ascii_lowercase().ends_with("_mildb.db")
        }) {
            let db = Database::member(a, &m.name)?;
            if db
                .query(
                    "SELECT 1 FROM sqlite_master WHERE type='table' AND name='MIL' COLLATE NOCASE",
                )?
                .is_empty()
            {
                continue;
            }
            let rows = db.query("SELECT id,pos FROM MIL")?;
            if rows.len() < 2 {
                continue;
            }
            let ids = keys(rows.iter().map(|r| {
                Ok((
                    guid(r[0].text().ok_or("invalid MIL block ID")?)?,
                    pos(&r[1])?,
                ))
            }))?;
            by_keys
                .entry((directory(&m.name), ids))
                .or_insert_with(Vec::new)
                .push(m.name.clone());
        }
        Ok(Self(by_keys))
    }
    pub(crate) fn member(&self, source: &str, rows: &[Vec<Value>]) -> Result<Option<&str>, String> {
        let expected = keys(rows.iter().map(|r| {
            Ok((
                guid(r[1].text().ok_or("invalid StepInfo GUID")?)?,
                pos(&r[0])?,
            ))
        }))?;
        match self
            .0
            .get(&(directory(source), expected))
            .map(Vec::as_slice)
        {
            None => Ok(None),
            Some([one]) => Ok(Some(one)),
            Some(members) => Err(format!("ambiguous whole-POU MIL: {}", members.join(", "))),
        }
    }
}
pub(crate) fn data(
    a: &Archive,
    member: &str,
    id: &str,
    position: f64,
) -> Result<Option<String>, String> {
    let db = Database::member(a, member)?;
    let mut found = None;
    for r in db.query_params(
        "SELECT id,data FROM MIL WHERE pos=?",
        &[Value::Real(position)],
    )? {
        if guid(r[0].text().ok_or("invalid MIL GUID")?)? != id {
            continue;
        }
        if found.is_some() {
            return Err(format!("{member}: repeated MIL row {id}"));
        }
        found = Some(r[1].text().ok_or("invalid MIL payload")?.to_owned());
    }
    Ok(found)
}

/// Resolve FUNCALL IDs through their independent QPG and POU link tables.
pub(super) struct FunctionNames {
    pous: HashMap<u64, Option<String>>,
    instances: HashMap<String, Option<String>>,
}
impl FunctionNames {
    pub(super) fn open(a: &Archive) -> Result<Self, String> {
        let mut names = HashMap::new();
        for member in a.names() {
            let path = member.replace('\\', "/");
            let parts: Vec<_> = path.split('/').collect();
            let [dir, g, file] = parts.as_slice() else {
                continue;
            };
            if !dir.eq_ignore_ascii_case("ConvertData")
                || !file.eq_ignore_ascii_case("PouLinkOrder.info")
            {
                continue;
            }
            let bytes = a.read(member)?;
            let ids = std::str::from_utf8(&bytes)
                .map_err(|e| e.to_string())?
                .lines()
                .map(|s| super::id(s.trim()))
                .collect::<Result<Vec<_>, _>>()?;
            let name_table = a
                .read(&format!("{dir}/{g}/Program.qpg"))
                .and_then(|data| super::qpg_names(&data, ids.len()))
                .ok();
            for (index, pou) in ids.into_iter().enumerate() {
                let name = name_table.as_ref().map(|n| n[index].to_lowercase());
                names
                    .entry(pou)
                    .and_modify(|old| *old = None)
                    .or_insert(name);
            }
        }
        let mut instances = HashMap::new();
        let db = Database::member(a, "LabelData.db")?;
        for r in db.query("SELECT CAST(r.LabelID AS TEXT), r.RowID, t.ColumnStrValue
            FROM RowTbl r JOIN ColumnDataTbl n ON n.LabelID=r.LabelID AND n.RowID=r.RowID AND n.ColumnID=2
            JOIN ColumnDataTbl t ON t.LabelID=r.LabelID AND t.RowID=r.RowID AND t.ColumnID=3
            WHERE r.RowID>0 AND n.ColumnStrValue<>'' AND t.ColumnStrValue<>''")?{
            let (Some(table),Some(row),Some(typ))=(r[0].text(),r[1].integer(),r[2].text())else{continue};
            instances.entry(format!("_lid/{table}/{row}")).and_modify(|v|*v=None).or_insert_with(||Some(typ.to_lowercase()));
        }
        Ok(Self {
            pous: names,
            instances,
        })
    }
    fn called(&self, code: &str) -> Result<Option<Vec<String>>, String> {
        use crate::mil::{mil_entries, MilEntry};
        let mut calls = vec![];
        for e in mil_entries(code)? {
            if let MilEntry::Instruction {
                operation,
                operands,
                ..
            } = e
            {
                if operation == "FBCALL" {
                    let [operand] = operands.as_slice() else {
                        return Ok(None);
                    };
                    let Some(Some(name)) = self.instances.get(operand) else {
                        return Ok(None);
                    };
                    calls.push(name.clone());
                    continue;
                }
                if operation != "FUNCALL" {
                    continue;
                }
                let [operand] = operands.as_slice() else {
                    return Ok(None);
                };
                let Some(id) = operand
                    .strip_prefix("e{id=_pouid/")
                    .and_then(|s| s.strip_suffix('}'))
                    .and_then(|s| super::id(s).ok())
                else {
                    return Ok(None);
                };
                let Some(Some(name)) = self.pous.get(&id) else {
                    return Ok(None);
                };
                calls.push(name.clone());
            }
        }
        calls.sort();
        Ok(Some(calls))
    }
    pub(super) fn select<'a>(
        &self,
        a: &Archive,
        body: &str,
        key: &str,
        step: &str,
        block_id: &Value,
        candidates: [(&'a str, &str); 2],
    ) -> Result<Option<&'a str>, String> {
        let source = Database::member(a, body)?.query("SELECT id,data FROM worksheet")?;
        let mut matches = source
            .iter()
            .filter(|r| r[0].text().and_then(|s| guid(s).ok()).as_deref() == Some(key));
        let Some(row) = matches.next() else {
            return Ok(None);
        };
        if matches.next().is_some() {
            return Ok(None);
        }
        let mut xml = match &row[1] {
            Value::Blob(v) => crate::tree::Reader::new(v, None, "FBD"),
            Value::Text(t) => crate::tree::Reader::new(t.as_bytes(), Some(c"UTF-8"), "FBD"),
            _ => return Ok(None),
        }?;
        let mut diagram = None;
        let mut active = None;
        let mut wanted = vec![];
        let mut ids = HashMap::new();
        while let Some((tag, depth)) = xml.element()? {
            if active.is_some_and(|d| depth <= d) {
                active = None
            }
            if depth <= 1 && matches!(tag, "LD" | "FBD") {
                if diagram.is_some() {
                    return Ok(None);
                }
                diagram = Some(depth);
                active = diagram;
            } else if active.is_some_and(|d| depth == d + 1) && tag == "block" {
                let Some(name) = xml.attribute(c"typeName")? else {
                    return Ok(None);
                };
                let Some(id) = xml.attribute(c"localId")? else {
                    return Ok(None);
                };
                let kind = if xml.attribute(c"instanceName")?.is_some() {
                    "FBCALL"
                } else {
                    "FUNCALL"
                };
                if ids.insert(id, kind).is_some() {
                    return Ok(None);
                }
                wanted.push(name.to_lowercase());
            }
        }
        if diagram.is_none() {
            return Ok(None);
        }
        wanted.sort();
        if let Some(chosen) = select_by_sites(a, step, block_id, &ids, candidates)? {
            return Ok(Some(chosen));
        }
        let mut chosen = None;
        for (name, data) in candidates {
            if self.called(data)?.as_ref() == Some(&wanted) {
                if chosen.is_some() {
                    return Ok(None);
                }
                chosen = Some(name);
            }
        }
        Ok(chosen)
    }
}

/// Join the current source object's localId and FUN/FB role to the operation at
/// the exact zero-based conversion position. Ignore connection endpoints whose
/// source position has a GraphicObjectId_sub.
fn select_by_sites<'a>(
    a: &Archive,
    step: &str,
    block_id: &Value,
    ids: &HashMap<String, &'static str>,
    candidates: [(&'a str, &str); 2],
) -> Result<Option<&'a str>, String> {
    let db = Database::member(a, step)?;
    if ids.is_empty()
        || db
            .query("SELECT 1 FROM sqlite_master WHERE name='T_SourcePos' COLLATE NOCASE")?
            .is_empty()
    {
        return Ok(None);
    }
    let mut positions = HashMap::new();
    for row in db.query_params(
        "SELECT MilID, SourcePosition FROM T_SourcePos WHERE BlockID=?",
        std::slice::from_ref(block_id),
    )? {
        let Some(id) = row[1]
            .text()
            .and_then(|s| s.strip_prefix("GraphicObjectId="))
            .filter(|id| ids.contains_key(*id))
        else {
            continue;
        };
        let index = row[0]
            .integer()
            .and_then(|i| usize::try_from(i).ok())
            .ok_or("invalid SourcePos MilID")?;
        if positions.insert(index, id.to_owned()).is_some() {
            return Err("duplicate SourcePos MilID".into());
        }
    }
    let mut chosen = None;
    for (name, data) in candidates {
        let mut remaining = ids.clone();
        let calls_match = crate::mil::mil_entries(data)?.into_iter().all(|e| match e {
            crate::mil::MilEntry::Instruction {
                position,
                operation,
                ..
            } if matches!(operation.as_str(), "FBCALL" | "FUNCALL") => {
                positions
                    .get(&(position - 1))
                    .and_then(|id| remaining.remove(id))
                    == Some(operation.as_str())
            }
            _ => true,
        });
        if calls_match && remaining.is_empty() && chosen.replace(name).is_some() {
            return Ok(None);
        }
    }
    Ok(chosen)
}
