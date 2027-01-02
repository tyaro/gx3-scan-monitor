//! Write the supported source sheets into a matched GX3 pair.
pub(super) mod diagram;
mod readback;

pub(super) use readback::readback_files;
pub use readback::{readback, Readback, ReadbackError, ReadbackHashes};

use super::{structs::parse_pous_for_gx3, read_xml, read_xml_for_gx3, schedule, Class, DeclType, Kind, Node, Pou};
use crate::{
    archive::Archive,
    cpu_settings::writable_cpu,
    database::{Database, Value},
    project::parameters,
    tree::{Reader, Tree},
    Result,
};
use gx3sim_ir::plcopen::Type;
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

pub(super) struct Sheet {
    pub(super) id: u64,
    pub(super) label: u64,
    pub(super) body: u64,
}

fn identify(
    raw: &[u8],
    pous: &BTreeMap<String, Pou>,
    enabled_fbs: &BTreeSet<String>,
) -> Result<BTreeMap<String, Sheet>> {
    let mut reader = Reader::new(raw, Some(c"UTF-16LE"), "GX3編集用ツリー")?;
    let mut result = BTreeMap::new();
    let mut current = None;
    while let Some((tag, depth)) = reader.element()? {
        if current
            .as_ref()
            .is_some_and(|(_, at, _, _, _)| depth <= *at)
        {
            let (name, _, id, label, body) = current.take().unwrap();
            let (Some(label), Some(body)) = (label, body) else {
                return Err(format!("{name}: ローカルラベル表と本文シートが必要です"));
            };
            if result.insert(name, Sheet { id, label, body }).is_some() {
                return Err("同名の対象POUが複数あります".into());
            }
        }
        if !tag.contains(".ProjectInfo.Project.") {
            continue;
        }
        let kind = tag.rsplit('.').next().unwrap();
        if let Some((name, at, _, label, body)) = current.as_mut() {
            if depth != *at + 1 {
                continue;
            }
            let expected = match pous[name].language {
                "ST" => "StBody",
                "LD" => "LdBody",
                _ => "FbdLdBody",
            };
            let slot = match kind {
                "LocalLabel" => label,
                k if k == expected => body,
                k if k.ends_with("Body") => {
                    return Err(format!("{name}: 本文の言語が一致しません"))
                }
                _ => continue,
            };
            if slot.replace(id_of(&reader)?).is_some() {
                return Err(format!("{name}: 複数の本文またはラベル表は未対応です"));
            }
        } else {
            let kind = match kind {
                "PrgPou" => Kind::Program,
                "FbPou" => Kind::Fb,
                "FunPou" => Kind::Function,
                _ => continue,
            };
            let name = reader
                .attribute(c"Name")?
                .unwrap_or_default()
                .to_ascii_uppercase();
            if let Some(pou) = pous.get(&name) {
                if kind != pou.kind {
                    return Err(format!("{name}: POUの種別が一致しません"));
                }
                if enabled_fbs.contains(&name)
                    && reader.attribute(c"FbPouUseENENO")?.as_deref() != Some("1")
                {
                    return Err(format!("{name}: 骨組みでFBのEN/ENOを有効にしてください"));
                }
                current = Some((name, depth, id_of(&reader)?, None, None));
            }
        }
    }
    if result.len() != pous.len() {
        let missing = pous
            .keys()
            .filter(|name| !result.contains_key(*name))
            .cloned()
            .collect::<Vec<_>>();
        return Err(format!(
            "骨組みに対象POUがありません: {}",
            missing.join(", ")
        ));
    }
    for ids in [
        result.values().map(|s| s.id).collect::<BTreeSet<_>>(),
        result.values().map(|s| s.body).collect(),
        result.values().map(|s| s.label).collect(),
    ] {
        if ids.len() != result.len() {
            return Err("GX3のPOU、本文またはラベル表のIDが重複しています".into());
        }
    }
    Ok(result)
}

fn id_of(reader: &Reader<'_>) -> Result<u64> {
    let id = reader
        .attribute(c"TraceabilityId")?
        .ok_or("GX3要素のTraceabilityIdがありません")?;
    u64::from_str_radix(&id, 16).map_err(|_| format!("不正なTraceabilityId: {id}"))
}

fn check_schedule(
    archive: &Archive,
    tree: &Tree,
    requested: &[(&str, String)],
    sheets: &BTreeMap<String, Sheet>,
) -> Result<()> {
    let settings = parameters::settings(archive)?;
    let files: Vec<_> = settings
        .iter()
        .filter(|(_, kind)| *kind == 1)
        .map(|(name, _)| name.as_str())
        .collect();
    let mut ordered = Vec::new();
    for name in files {
        if tree.unresolved_order.contains(name)
            || tree.execution_folders.get(name).map(String::as_str) != Some("scan")
        {
            return Err(format!("{name}: GX3の実行順を照合できません"));
        }
        for id in tree
            .programs
            .get(name)
            .ok_or_else(|| format!("{name}: スキャンファイルがありません"))?
        {
            ordered.push((name.to_ascii_uppercase(), *id));
        }
    }
    let expected = requested
        .iter()
        .map(|(file, name)| {
            let sheet = sheets
                .get(name)
                .ok_or_else(|| format!("{file}/{name}: スキャン対象POUがありません"))?;
            Ok((file.to_ascii_uppercase(), sheet.id))
        })
        .collect::<Result<Vec<_>>>()?;
    if ordered != expected
        || ordered
            .iter()
            .map(|(_, id)| id)
            .collect::<BTreeSet<_>>()
            .len()
            != ordered.len()
    {
        return Err("PLCopen XMLと標準・圧縮GX3のスキャン実行順が一致しません".into());
    }
    Ok(())
}

fn check_labels(
    db: &Database,
    pou: &Pou,
    sheet: &Sheet,
    sheets: &BTreeMap<String, Sheet>,
) -> Result<()> {
    let label = Value::Text(sheet.label.to_string());
    let rows = db.query_params(
        "SELECT RowID, ColumnID, ColumnStrValue, ColumnIntValue
        FROM ColumnDataTbl WHERE LabelID=? AND RowID>0 AND ColumnID IN (1,2,3)",
        &[label.clone()],
    )?;
    let mut fields = BTreeMap::new();
    for row in rows {
        let key = (
            row[0].integer().ok_or("GX3ラベル行IDが不正です")?,
            row[1].integer().ok_or("GX3ラベル列IDが不正です")?,
        );
        if fields
            .insert(
                key,
                (row[2].text().unwrap_or("").to_owned(), row[3].integer()),
            )
            .is_some()
        {
            return Err("GX3ラベル行が重複しています".into());
        }
    }
    let regular = pou
        .declarations
        .iter()
        .filter(|decl| decl.class != Class::Result);
    if fields.len() != regular.clone().count() * 3 {
        return Err("GX3とXMLのローカルラベル行が一致しません".into());
    }
    let label_type = match pou.kind {
        Kind::Program => 5121,
        Kind::Fb => 5126,
        Kind::Function => 5125,
    };
    if db.query_params(
        "SELECT LabelTypeID FROM LabelTbl WHERE LabelID=?",
        &[label.clone()],
    )? != vec![vec![Value::Integer(label_type)]]
    {
        return Err("GX3ラベル表の種別が一致しません".into());
    }
    for (index, decl) in regular.enumerate() {
        let id = index as i64 + 1;
        let class = match decl.class {
            Class::Local => 4,
            Class::Input => 7,
            Class::Output => 9,
            Class::InOut => 11,
            _ => return Err(format!("未対応のローカル宣言: {}", decl.name)),
        };
        let Some((name, _)) = fields.get(&(id, 2)) else {
            return Err(format!("GX3ラベル行がありません: {}", decl.name));
        };
        let Some((decl_type, code)) = fields.get(&(id, 3)) else {
            return Err(format!("GX3ラベル型がありません: {}", decl.name));
        };
        let dimensions = db.query_params(
            "SELECT ArrayNo,StartNo,ArrayCount FROM ArrayInfoTbl WHERE LabelID=? AND RowID=? ORDER BY ArrayNo",
            &[label.clone(), Value::Integer(id)],
        )?;
        let matches_type = match &decl.ty {
            DeclType::Scalar(ty) => *code == Some(type_code(*ty)) && dimensions.is_empty(),
            DeclType::Array {
                element,
                lower,
                count,
            } => {
                *code == Some(type_code(*element))
                    && dimensions
                        == vec![vec![
                            Value::Integer(1),
                            Value::Integer(i64::from(*lower)),
                            Value::Integer(i64::from(*count)),
                        ]]
            }
            DeclType::Struct(_) => return Err(format!("未対応のローカル宣言: {}", decl.name)),
            DeclType::Fb(fb) => {
                let fb_id = sheets
                    .get(fb)
                    .ok_or_else(|| format!("FBの骨組みがありません: {fb}"))?
                    .label;
                *code == Some(99)
                    && dimensions.is_empty()
                    && decl_type.eq_ignore_ascii_case(fb)
                    && db.query_params(
                        "SELECT RelatedLabelID FROM RowRelationTbl WHERE LabelID=? AND RowID=?",
                        &[label.clone(), Value::Integer(id)],
                    )? == vec![vec![Value::Text(fb_id.to_string())]]
            }
        };
        if !name.eq_ignore_ascii_case(&decl.name)
            || !matches_type
            || fields.get(&(id, 1)).and_then(|(_, n)| *n) != Some(class)
        {
            return Err(format!("GX3とXMLの宣言が一致しません: {}", decl.name));
        }
    }
    if pou.kind == Kind::Function {
        let code = pou
            .declarations
            .iter()
            .find_map(|decl| match (&decl.ty, decl.class) {
                (DeclType::Scalar(ty), Class::Result) => Some(type_code(*ty)),
                _ => None,
            })
            .unwrap_or(290);
        if db.query_params(
            "SELECT ColumnIntValue FROM ColumnDataTbl WHERE LabelID=? AND RowID=-1 AND ColumnID=3",
            &[label],
        )? != vec![vec![Value::Integer(code)]]
        {
            return Err("GX3とXMLのFUN戻り値型が一致しません".into());
        }
    }
    Ok(())
}

fn type_code(ty: Type) -> i64 {
    match ty {
        Type::Bool => 1,
        Type::Word => 2,
        Type::Int => 4,
        Type::Dint => 5,
        Type::Real => 6,
    }
}

#[derive(Serialize)]
pub struct BodyWriteReport {
    pub state: &'static str,
    pub standard_sha256: String,
    pub compressed_sha256: String,
    pub output_sha256: String,
    pub body_members: Vec<String>,
}

/// Whether the LD and FBD bodies of the XML can be drawn, without the templates.
pub(super) fn check_bodies(root: &Node, pous: &BTreeMap<String, Pou>) -> Result<()> {
    // The numbers only end up in the text of a drawing, so any will do.
    let sheets = pous.keys().map(|name| (name.clone(), Sheet { id: 1, label: 1, body: 1 })).collect();
    for node in root.required("Types")?.required("GlobalNamespace")?.children.iter().filter(|node| !node.metadata()) {
        let name = node.attr("name")?.to_ascii_uppercase();
        let source = node.required("MainBody")?.required("BodyContent")?;
        diagram::check(source, &pous[&name], pous, &sheets).map_err(|err| format!("{name}: {err}"))?;
    }
    Ok(())
}

pub fn write_standard(
    xml: &Path,
    standard: &Path,
    compressed: &Path,
) -> Result<(Vec<u8>, BodyWriteReport)> {
    let (root, _) = read_xml_for_gx3(xml)?;
    let pous = parse_pous_for_gx3(&root, true)?;
    if pous.len() > 256 {
        return Err("本文生成の上限は256 POUです".into());
    }
    let archive = Archive::open(standard)?;
    let (tree, raw) = Tree::open_with_xml(compressed)?;
    let sheets = check_pair(&root, &pous, &archive, &tree, &raw)?;
    let mut replacements = BTreeMap::new();
    for node in root
        .required("Types")?
        .required("GlobalNamespace")?
        .children
        .iter()
        .filter(|node| !node.metadata())
    {
        let name = node.attr("name")?.to_ascii_uppercase();
        let pou = &pous[&name];
        let sheet = &sheets[&name];
        let source = node.required("MainBody")?.required("BodyContent")?;
        let suffix = match pou.language {
            "ST" => "_STDB.db",
            "LD" => "_LDDB.db",
            _ => "_FBDDB.db",
        };
        let member = format!("{:016x}{suffix}", sheet.body);
        let data = archive
            .read(&member)
            .and_then(|sheet| diagram::replace_body(sheet, &member, source, pou, &pous, &sheets))
            .map_err(|err| format!("{name}: {err}"))?;
        replacements.insert(member, data);
    }
    let bytes = archive.replace_sheet_members(&replacements)?;
    let generated = Archive::from_bytes(bytes.clone())?;
    if archive.names().ne(generated.names()) {
        return Err("出力GX3のメンバーが一致しません".into());
    }
    for name in generated
        .members()
        .iter()
        .filter(|m| !m.is_dir)
        .map(|m| &m.name)
    {
        let actual = generated.read(name)?;
        let expected = match replacements.get(name) {
            Some(data) => data.clone(),
            None => archive.read(name)?,
        };
        if actual != expected {
            return Err(format!("出力GX3の読戻し内容が一致しません: {name}"));
        }
    }
    Ok((
        bytes,
        BodyWriteReport {
            state: "awaiting_gx_works3_conversion",
            standard_sha256: archive.sha256().into(),
            compressed_sha256: tree.sha256,
            output_sha256: generated.sha256().into(),
            body_members: replacements.into_keys().collect(),
        },
    ))
}

/// The CPU model of a standard and a compressed save of one project.
pub(super) fn pair_cpu(archive: &Archive, tree: &Tree) -> Result<&'static str> {
    if archive.archive_type != "0" {
        return Err("標準形式で保存したGX3が必要です".into());
    }
    if archive.unit != tree.unit || archive.unit_id != tree.unit_id {
        return Err(format!(
            "標準GX3のCPU（{}）と圧縮GX3のCPU（{}）が違います",
            archive.unit, tree.unit
        ));
    }
    writable_cpu(&archive.unit, &archive.unit_id).ok_or_else(|| {
        format!(
            "GX3の生成に対応しているのはR04CPUとR08ENCPUだけです（このGX3のCPU: {}）",
            archive.unit
        )
    })
}

fn check_pair(
    root: &super::Node,
    pous: &BTreeMap<String, Pou>,
    archive: &Archive,
    tree: &Tree,
    raw: &[u8],
) -> Result<BTreeMap<String, Sheet>> {
    pair_cpu(archive, tree)?;
    let sheets = identify(raw, pous, &super::ld_enabled_fbs(root)?)?;
    check_schedule(archive, tree, &schedule(root)?, &sheets)?;
    let labels = Database::member(archive, "LabelData.db")?;
    for (name, pou) in pous {
        check_labels(&labels, pou, &sheets[name], &sheets)
            .map_err(|err| format!("{name}: {err}"))?;
    }
    Ok(sheets)
}
