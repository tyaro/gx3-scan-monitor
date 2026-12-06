//! Bind ST source rows to their owning FBD action using saved conversion positions.
use super::{file, guid, Archive, Database, Files, InlineAction, Value};
use crate::tree::Reader;
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(crate) struct Partition {
    pub ids: HashSet<u64>,
    pub sheets: HashMap<String, Vec<InlineAction>>,
}

fn graphics(xml: &[u8]) -> Result<HashMap<String, String>, String> {
    let mut reader = Reader::new(xml, Some(c"UTF-16LE"), "FBD action worksheet")?;
    let mut path = Vec::new();
    let mut local_id = None;
    let mut parts = HashMap::new();
    while let Some((tag, depth)) = reader.element()? {
        path.truncate(depth as usize);
        path.push(tag.to_owned());
        let tags: Vec<_> = path.iter().map(String::as_str).collect();
        let tags = tags.strip_prefix(&["body"]).unwrap_or(&tags);
        match tags {
            ["LD" | "FBD", "actionBlock"] => local_id = reader.attribute(c"localId")?,
            ["LD" | "FBD", "actionBlock", "action", "inline"] => {
                let id = local_id.clone().ok_or("missing actionBlock localId")?;
                let name = reader
                    .attribute(c"WorksheetName")?
                    .ok_or("missing inline WorksheetName")?;
                if parts.insert(id, name).is_some() {
                    return Err("repeated inline action localId".into());
                }
            }
            _ => (),
        }
    }
    Ok(parts)
}

pub(crate) fn partition(
    a: &Archive,
    files: &Files,
    step: &str,
    rows: &[Vec<Value>],
) -> Result<Partition, String> {
    let mut st = Vec::new();
    let mut fbd = Vec::new();
    for r in rows {
        let id = r[2].integer().ok_or("invalid body ID")? as u64;
        for (suffix, list) in [("stdb", &mut st), ("fbddb", &mut fbd)] {
            let base = format!("{id:016x}_{suffix}.db");
            if files.contains_key(&base) {
                list.push((
                    id,
                    file(files, &base)?,
                    guid(r[1].text().ok_or("invalid StepInfo GUID")?)?,
                ));
            }
        }
    }
    if st.is_empty() || fbd.is_empty() {
        return Ok(Partition::default());
    }
    let mut actions = HashMap::new();
    for (_, member, key) in fbd {
        for row in Database::member(a, member)?.query("SELECT id,data FROM worksheet")? {
            if guid(row[0].text().ok_or("invalid worksheet id")?)? == key {
                for (id, name) in graphics(row[1].blob().ok_or("invalid worksheet data")?)? {
                    if actions.insert((key.clone(), id), name).is_some() {
                        return Err("ambiguous worksheet inline action".into());
                    }
                }
            }
        }
    }
    let db = Database::member(a, step)?;
    let refs = db.query("SELECT s.BlockID,s.ElementIDMacroFB,s.MilID,p.SourcePosition FROM T_Step s JOIN T_SourcePos p ON p.BlockID=s.BlockID AND p.MilID=s.MilID WHERE s.ElementIDMacroFB != 0")?;
    let mut links = HashMap::new();
    for r in refs {
        let fields = r[3].text().unwrap_or("").split(',');
        for id in fields.filter_map(|s| s.strip_prefix("GraphicObjectId=")) {
            let key = (
                guid(r[0].text().ok_or("invalid inline owner id")?)?,
                id.to_owned(),
            );
            if actions.contains_key(&key) {
                let body_id = r[1].integer().ok_or("invalid inline BodyID")? as u64;
                let link = (key, r[2].integer().ok_or("invalid inline MilID")?);
                if links
                    .insert(body_id, link.clone())
                    .is_some_and(|old| old != link)
                {
                    return Err(format!("{step}: conflicting inline action for {body_id}"));
                }
            }
        }
    }
    let mut partition = Partition::default();
    for (body_id, member, key) in st {
        if ["lddb", "fbddb", "sfcdb"]
            .iter()
            .any(|suffix| files.contains_key(&format!("{body_id:016x}_{suffix}.db")))
        {
            return Err(format!(
                "{step}: inline body {body_id} has multiple source languages"
            ));
        }
        let ((owner, local_id), mil_id) = links
            .remove(&body_id)
            .ok_or_else(|| format!("{step}: unresolved inline ST owner for {member}"))?;
        let name = actions
            .remove(&(owner.clone(), local_id.clone()))
            .ok_or("shared inline action")?;
        let mut source = None;
        for r in Database::member(a, member)?.query("SELECT id FROM StBlocks")? {
            let raw = r[0].text().ok_or("invalid inline source id")?;
            if guid(raw)? == key && source.replace(raw.to_owned()).is_some() {
                return Err("ambiguous inline ST source row".into());
            }
        }
        let row_id = source.ok_or("missing inline ST source row")?;
        if !partition.ids.insert(body_id) {
            return Err("repeated inline ST body".into());
        }
        partition
            .sheets
            .entry(owner)
            .or_default()
            .push(InlineAction {
                local_id,
                name,
                mil_id,
                body_member: member.into(),
                row_id,
                body_id,
            });
    }
    if !actions.is_empty() || !links.is_empty() {
        return Err(format!("{step}: incomplete inline action partition"));
    }
    for actions in partition.sheets.values_mut() {
        actions.sort_by_key(|a| a.mil_id);
        if actions.windows(2).any(|p| p[0].mil_id == p[1].mil_id) {
            return Err("ambiguous inline MilID order".into());
        }
    }
    Ok(partition)
}

pub(crate) fn validate_sites(actions: &[InlineAction], raw: &str) -> Result<(), String> {
    use crate::mil::{mil_entries, MilEntry};
    let entries = mil_entries(raw)?;
    let note = |index, expected| {
        matches!(
            entries.get(index),
            Some(MilEntry::Annotation {key,parameters,..}) if key == expected && parameters.is_empty()
        )
    };
    let mut expected = actions.iter();
    for (index, entry) in entries.iter().enumerate() {
        if let MilEntry::Annotation {
            key, parameters, ..
        } = entry
        {
            if key != "@BE/INLINE" {
                continue;
            }
            let action = expected.next().ok_or("extra inline MIL call")?;
            let [(kind, raw_id)] = parameters.as_slice() else {
                return Err("invalid inline MIL parameters".into());
            };
            let body_id = raw_id
                .parse::<u64>()
                .ok()
                .or_else(|| raw_id.parse::<i64>().ok().map(|n| n as u64));
            if usize::try_from(action.mil_id) != Ok(index)
                || kind != "src"
                || body_id != Some(action.body_id)
                || index == 0
                || !note(index - 1, "@FE/IST_START")
                || !note(index + 1, "@FE/IST_END")
            {
                return Err(format!(
                    "inline action {}: source link and MIL call disagree",
                    action.name
                ));
            }
        }
    }
    if expected.next().is_some() {
        return Err("missing inline MIL call".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_body_id_and_exact_enclosed_call_position() {
        let raw = "V1:0:ms{el=[ma{k=@FE/IST_START}:ma{k=@BE/INLINE:ps=[p{k=src:v=42}]}:ma{k=@FE/IST_END}]}";
        let mut actions = [InlineAction {
            name: "ST1".into(),
            body_id: 42,
            local_id: "8".into(),
            body_member: "fixture".into(),
            row_id: "row".into(),
            mil_id: 1,
        }];
        validate_sites(&actions, raw).unwrap();
        assert!(validate_sites(&actions, &raw.replace("v=42", "v=43")).is_err());
        assert!(validate_sites(&actions, &raw.replace("@FE/IST_END", "remark")).is_err());
        assert!(validate_sites(&[], raw).is_err());
        actions[0].mil_id = 2;
        assert!(validate_sites(&actions, raw).is_err());
    }
}
