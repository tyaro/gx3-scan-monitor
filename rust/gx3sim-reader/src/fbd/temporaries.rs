//! Temporary IDs are allocated for the POU, including across worksheet boundaries.
use super::Result;
use gx3sim_ir::fbd::{FbdRow, MilEntry};
use std::collections::BTreeMap;

pub(super) fn validate(rows: &[FbdRow]) -> Result<()> {
    if rows
        .iter()
        .flat_map(|r| &r.entries)
        .any(|e| matches!(e,MilEntry::Annotation(a) if a.annotation=="@FE/RETURN_DST"))
        && gx3sim_ir::fbd::return_destination(&rows.iter().collect::<Vec<_>>())
            != "after_last_sheet"
    {
        return Err("FBD return destination is not unique at end of block".into());
    }
    let mut types = BTreeMap::new();
    for entry in rows.iter().flat_map(|r| &r.entries) {
        match entry {
            MilEntry::Annotation(a) if a.annotation == "@BE/DEF_TEMP" => {
                let mut fields = a
                    .parameters
                    .iter()
                    .map(|(k, v)| (k.as_str(), v.as_str()))
                    .collect::<BTreeMap<_, _>>();
                let id = fields
                    .remove("ID")
                    .and_then(|v| v.parse::<u32>().ok())
                    .filter(|v| *v > 0)
                    .ok_or("invalid FBD temporary id")?;
                let ty = fields.remove("TYPE").ok_or("missing FBD temporary type")?;
                let array = fields.remove("ARRAY");
                let code = match (ty, array) {
                    (_, Some(shape))
                        if shape
                            .strip_prefix('(')
                            .and_then(|s| s.strip_suffix(')'))
                            .and_then(|s| s.parse::<u32>().ok())
                            .is_some_and(|n| n > 0) =>
                    {
                        "Awa"
                    }
                    ("BOOL", None) => "Abl",
                    ("INT", None) => "A16s",
                    ("WORD", None) => "A16u",
                    ("DINT", None) => "A32s",
                    ("DWORD", None) => "A32u",
                    ("REAL", None) => "Ar32",
                    ("LREAL", None) => "Ar64",
                    (name, None)
                        if name
                            .rsplit_once('(')
                            .and_then(|(_, id)| id.strip_suffix(')'))
                            .and_then(|id| id.parse::<u64>().ok())
                            .is_some() =>
                    {
                        "Ast"
                    }
                    _ => return Err(format!("unknown FBD temporary type {ty:?} {array:?}")),
                };
                if fields.remove("ALLLOC") != Some("NO")
                    || !fields.is_empty()
                    || a.parameters.len() != 3 + usize::from(array.is_some())
                    || types.insert(id, code).is_some()
                {
                    return Err(format!("invalid FBD temporary declaration {id}"));
                }
            }
            MilEntry::Annotation(a) if a.annotation == "@BE/FREE_TEMP" => {
                let [(k, v)] = a.parameters.as_slice() else {
                    return Err("invalid FBD temporary release".into());
                };
                if k != "ID"
                    || v.parse::<u32>()
                        .ok()
                        .and_then(|id| types.remove(&id))
                        .is_none()
                {
                    return Err(format!("release of undeclared FBD temporary {v}"));
                }
            }
            MilEntry::Instruction(i) => {
                for (operand, code) in i.operands.iter().zip(&i.operand_types) {
                    for (_, tail) in operand
                        .match_indices("tl{id=_iid/")
                        .map(|(at, p)| (at, &operand[at + p.len()..]))
                    {
                        let (id, _) = tail.split_once('}').ok_or("malformed FBD temporary")?;
                        let expected = id
                            .parse::<u32>()
                            .ok()
                            .and_then(|id| types.get(&id))
                            .ok_or_else(|| format!("reference to undeclared FBD temporary {id}"))?;
                        let compatible = code == expected
                            || matches!(
                                (*expected, code.as_str()),
                                ("A16s" | "A16u", "A16") | ("A32s" | "A32u", "A32")
                            );
                        if operand == &format!("tl{{id=_iid/{id}}}") && !compatible {
                            return Err(format!(
                                "FBD temporary {id} type {expected} differs from {code}"
                            ));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    if !types.is_empty() {
        return Err("unreleased FBD temporaries".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    fn row(entries: Vec<Value>) -> FbdRow {
        serde_json::from_value(
            json!({"entries":entries,"binding":super::super::calls::Bindings::default().row()}),
        )
        .unwrap()
    }

    #[test]
    fn temporary_scope_spans_sheets_and_checks_release_and_type() {
        let declaration = json!({"position":1,"annotation":"@BE/DEF_TEMP","parameters":[["ID","1"],["TYPE","REAL"],["ALLLOC","NO"]]});
        let transfer = |code| json!({"position":1,"kind":"cl","operation":"MOV","logic_type":"","condition":"a","operand_types":[code,code],"operands":["tl{id=_iid/1}","D0"]});
        let release = json!({"position":2,"annotation":"@BE/FREE_TEMP","parameters":[["ID","1"]]});
        assert!(validate(&[
            row(vec![declaration.clone()]),
            row(vec![transfer("Ar32"), release.clone()])
        ])
        .is_ok());
        assert!(validate(&[
            row(vec![declaration.clone()]),
            row(vec![transfer("A16"), release.clone()])
        ])
        .is_err());
        assert!(validate(&[row(vec![declaration, release.clone()]), row(vec![release])]).is_err());
    }
}
