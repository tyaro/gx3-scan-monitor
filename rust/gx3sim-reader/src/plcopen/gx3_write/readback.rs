//! Read back the source sheets written by the PLCopen GX3 generator.
use super::{check_pair, diagram, pair_cpu, parse_pous_for_gx3, read_xml, Archive, Database, Kind, Tree, Value};
use crate::{project, symbols::Symbols, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::Path};

#[derive(Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReadbackHashes {
    pub xml: String,
    pub standard: String,
    pub compressed: String,
}

#[derive(Serialize)]
pub struct Readback {
    pub cpu: &'static str,
    pub archive_type: String,
    pub companion_app_version: Option<String>,
    pub sha256: ReadbackHashes,
    pub pous: Vec<ReadbackPou>,
}

#[derive(Serialize)]
pub struct ReadbackPou {
    pub pou: String,
    pub language: &'static str,
    pub body_member: String,
    pub mil_members: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct ReadbackError {
    pub pou: Option<String>,
    pub reason: String,
}

impl From<String> for ReadbackError {
    fn from(reason: String) -> Self {
        Self { pou: None, reason }
    }
}

pub fn readback(
    xml: &Path,
    standard: &Path,
    compressed: &Path,
    expected: &ReadbackHashes,
) -> std::result::Result<Readback, ReadbackError> {
    read(xml, standard, compressed, Some(expected))
}

/// Read back the files as they are now, without a definition that names them.
pub(in crate::plcopen) fn readback_files(
    xml: &Path,
    standard: &Path,
    compressed: &Path,
) -> std::result::Result<Readback, ReadbackError> {
    read(xml, standard, compressed, None)
}

fn read(
    xml: &Path,
    standard: &Path,
    compressed: &Path,
    expected: Option<&ReadbackHashes>,
) -> std::result::Result<Readback, ReadbackError> {
    let (root, raw_xml) = read_xml(xml)?;
    let archive = Archive::open(standard)?;
    let (tree, raw_tree) = Tree::open_with_xml(compressed)?;
    let sha256 = ReadbackHashes {
        xml: hex::encode(Sha256::digest(raw_xml)),
        standard: archive.sha256().to_owned(),
        compressed: tree.sha256.clone(),
    };
    for (role, actual, expected) in expected.into_iter().flat_map(|expected| [
        ("PLCopen XML", &sha256.xml, &expected.xml),
        ("標準GX3", &sha256.standard, &expected.standard),
        ("圧縮GX3", &sha256.compressed, &expected.compressed),
    ]) {
        if !actual.eq_ignore_ascii_case(expected) {
            return Err(
                format!("{role} のSHA-256が試験定義と一致しません（実際: {actual}）").into(),
            );
        }
    }
    let pous = parse_pous_for_gx3(&root, true)?;
    if pous.len() > 256 {
        return Err("比較の上限は256 POUです".to_owned().into());
    }
    let sheets = check_pair(&root, &pous, &archive, &tree, &raw_tree)?;
    let schedule = project::schedule_with_tree(&archive, Some(&tree))?;
    let symbols = Symbols::open(&archive)?;
    let mut evidence = Vec::new();
    let mut callees = crate::callees::Callees::default();
    for node in root
        .required("Types")?
        .required("GlobalNamespace")?
        .children
        .iter()
        .filter(|node| !node.metadata())
    {
        let pou_name = node.attr("name")?;
        let name = pou_name.to_ascii_uppercase();
        let result = (|| -> Result<ReadbackPou> {
            let pou = &pous[&name];
            let sheet = &sheets[&name];
            let (lang, suffix, query) = match pou.language {
                "ST" => (
                    project::Language::St,
                    "STDB",
                    "SELECT data FROM StBlocks ORDER BY pos",
                ),
                "LD" => (
                    project::Language::Ld,
                    "LDDB",
                    "SELECT blocktype,data FROM LadderBlocks ORDER BY pos",
                ),
                _ => (
                    project::Language::Fbd,
                    "FBDDB",
                    "SELECT data FROM worksheet ORDER BY id",
                ),
            };
            let member = format!("{:016x}_{suffix}.db", sheet.body);
            let actual = Database::member(&archive, &member)?.query(query)?;
            let source = node.required("MainBody")?.required("BodyContent")?;
            let expected_body =
                diagram::replace_body(archive.read(&member)?, &member, source, pou, &pous, &sheets)?;
            let expected = Database::open(expected_body, &member)?.query(query)?;
            if !body_matches(&actual, &expected, lang) {
                return Err(format!("PLCopen XMLと保存済み本文が一致しません: {member}"));
            }
            let library = if pou.kind == Kind::Program {
                None
            } else {
                let id = sheet.id.to_string();
                callees.add(&id);
                Some(symbols.pou_body(&archive, &id)?)
            };
            let rows = library
                .as_ref()
                .map_or(schedule.rows.as_slice(), |body| &body.sheets);
            let mut mil_members = Vec::new();
            for row in rows
                .iter()
                .filter(|row| row.body_member == member && !row.empty_companion)
            {
                if row.language != lang {
                    return Err("本文とMILの言語が一致しません".into());
                }
                let mil = if lang == project::Language::Ld {
                    // Normal-save LD uses the StepInfo binding and permits ConvTarget=0.
                    crate::project::pou_mil::data(
                        &archive,
                        &row.mil_member,
                        &project::guid(&row.row_id)?,
                        row.mil_pos,
                    )?
                    .ok_or("本文に対応するLDのMILがありません")?
                } else {
                    crate::saved_mil(&archive, row)?
                };
                if !crate::mil::mil_entries(&mil)?.iter().any(|entry| {
                    matches!(entry, crate::MilEntry::Instruction { operation, .. } if operation != "END")
                }) {
                    continue;
                }
                if !mil_members.contains(&row.mil_member) {
                    mil_members.push(row.mil_member.clone());
                }
            }
            if mil_members.is_empty() {
                return Err(format!("実行命令を持つ変換済みMILがありません: {member}"));
            }
            Ok(ReadbackPou {
                pou: pou_name.into(),
                language: pou.language,
                body_member: member,
                mil_members,
            })
        })();
        evidence.push(result.map_err(|reason| ReadbackError {
            pou: Some(pou_name.into()),
            reason,
        })?);
    }
    // Also bind the saved source and MIL of library POUs outside the scan call graph.
    callees.load(
        &archive,
        &symbols,
        &mut crate::fbd::Section::default(),
        &mut crate::ld::Conversion::default(),
        None,
    )?;
    Ok(Readback {
        cpu: pair_cpu(&archive, &tree)?,
        archive_type: archive.archive_type,
        companion_app_version: tree.app_version,
        sha256,
        pous: evidence,
    })
}

fn body_matches(actual: &[Vec<Value>], expected: &[Vec<Value>], lang: project::Language) -> bool {
    if lang == project::Language::Ld {
        return !actual.is_empty()
            && actual.len() == expected.len()
            && actual
                .iter()
                .zip(expected)
                .all(|(actual, expected)| same_ladder_row(actual, expected));
    }
    if lang != project::Language::St {
        return !actual.is_empty() && actual == expected;
    }
    match (actual, expected) {
        ([actual], [expected]) => match (actual[0].text(), expected[0].text()) {
            (Some(a), Some(b)) => a.replace("\r\n", "\n") == b.replace("\r\n", "\n"),
            _ => false,
        },
        _ => false,
    }
}

fn same_ladder_row(actual: &[Value], expected: &[Value]) -> bool {
    let ([kind, Value::Text(actual)], [other, Value::Text(expected)]) = (actual, expected) else {
        return false;
    };
    if kind != other {
        return false;
    }
    if actual == expected {
        return true;
    }
    if kind.integer() != Some(0) {
        return false;
    }
    match (ladder_grid(actual), ladder_grid(expected)) {
        (Ok(actual), Ok(expected)) => actual == expected,
        _ => false,
    }
}

#[derive(PartialEq, Eq)]
struct LadderGrid {
    block_fields: BTreeMap<String, String>,
    grid_fields: BTreeMap<String, Vec<String>>,
}

fn ladder_grid(source: &str) -> Result<LadderGrid> {
    use crate::mil::{fields, items, Template};
    let template = Template::parse(source)?;
    let mut block = fields(&template.body, "cb")?;
    let grid = fields(block.remove("fg").ok_or("LDグリッドがありません")?, "fg")?;
    let block_fields = block
        .into_iter()
        .map(|(name, value)| Ok((name.to_owned(), template.expand(value)?)))
        .collect::<Result<_>>()?;
    let grid_fields = grid
        .into_iter()
        .map(|(name, value)| {
            let mut elements = if matches!(name, "es" | "vs") {
                items(value)?
                    .into_iter()
                    .map(|item| template.expand(item))
                    .collect::<Result<Vec<_>>>()?
            } else {
                vec![template.expand(value)?]
            };
            // GX Works3 may reorder the serialized elements. Their coordinates
            // and contents, including polarity and every wire, must still match.
            elements.sort_unstable();
            Ok((name.to_owned(), elements))
        })
        .collect::<Result<_>>()?;
    Ok(LadderGrid {
        block_fields,
        grid_fields,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ladder_readback_preserves_polarity_and_connections_but_ignores_storage_order() {
        let source = "V1:0:cb{fg=fg{dim=3x2:es=[e{s=a:pos=1,0}:e{s=b:pos=0,1}:e{s=-:pos=1,1}]:vs=[v{pos=0,1}:v{pos=2,1}]}}";
        let row = |payload: &str| vec![Value::Integer(0), Value::Text(payload.into())];
        let reordered = source.replace(
            "e{s=b:pos=0,1}:e{s=-:pos=1,1}",
            "e{s=-:pos=1,1}:e{s=b:pos=0,1}",
        );
        assert!(same_ladder_row(&row(source), &row(&reordered)));
        assert!(!same_ladder_row(
            &row(source),
            &row(&source.replace("s=b", "s=a"))
        ));
        assert!(!same_ladder_row(
            &row(source),
            &row(&source.replace("v{pos=2,1}", "v{pos=1,1}"))
        ));
    }
}
