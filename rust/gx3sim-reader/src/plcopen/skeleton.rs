//! Generate a parameter-matched GX3 skeleton from PLCopen source.
mod container;
mod labels;
mod navigation;
mod parameters;

use super::{gx3_write::{diagram, pair_cpu, Sheet}, structs::parse_pous_for_gx3, read_xml_for_gx3, schedule, Kind, Node, Pou};
use crate::{
    archive::Archive,
    database::{Database, Value},
    tree::Tree,
    Result,
};
use navigation::Element;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

#[derive(Clone, Copy)]
struct SourcePou<'a> {
    name: &'a str,
    pou: &'a Pou,
    node: &'a Node,
}

impl<'a> SourcePou<'a> {
    fn declaration_name(&self, canonical: &str) -> Option<&'a str> {
        self.node
            .children
            .iter()
            .flat_map(|section| {
                let mut variables = Vec::new();
                if section.tag == "Parameters" {
                    variables.extend(
                        section
                            .children
                            .iter()
                            .flat_map(|pins| pins.all("Variable")),
                    );
                } else if matches!(section.tag.as_str(), "Vars" | "TempVars") {
                    variables.extend(section.all("Variable"));
                }
                variables
            })
            .find_map(|variable| {
                let name = variable.attrs.get("name")?;
                name.eq_ignore_ascii_case(canonical)
                    .then_some(name.as_str())
            })
    }
}

struct FileGroup<'a> {
    name: String,
    pous: Vec<SourcePou<'a>>,
}

struct GeneratedPou<'a> {
    source: SourcePou<'a>,
    id: u64,
    label: u64,
    body: u64,
    seed_label: u64,
    seed_body: u64,
}

fn identifier(name: &str) -> Result<&str> {
    if name.is_empty()
        || name.len() > 32
        || name.as_bytes()[0].is_ascii_digit()
        || !name
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == b'_')
    {
        return Err(format!("GX Works3の識別子として未対応です: {name}"));
    }
    Ok(name)
}

fn groups<'a>(root: &'a Node, pous: &'a BTreeMap<String, Pou>) -> Result<Vec<FileGroup<'a>>> {
    if pous.len() > 256 {
        return Err("骨組み生成の上限は256 POUです".into());
    }
    let namespace = root.required("Types")?.required("GlobalNamespace")?;
    let mut all = BTreeMap::new();
    let mut definitions = Vec::new();
    for node in namespace.children.iter().filter(|n| !n.metadata()) {
        let name = identifier(node.attr("name")?)?;
        let canonical = name.to_ascii_uppercase();
        let pou = pous
            .get(&canonical)
            .ok_or_else(|| format!("{name}: POUがありません"))?;
        if pou.declarations.len() > 1024 {
            return Err(format!("{name}: ラベル宣言の上限は1024件です"));
        }
        let entry = SourcePou { name, pou, node };
        definitions.push(entry);
        all.insert(canonical, entry);
    }
    let configuration = root.required("Instances")?.required("Configuration")?;
    let mut files = BTreeSet::new();
    for resource in configuration.elements("Resource")? {
        let name = identifier(resource.attr("name")?)?;
        if !files.insert(name.to_ascii_uppercase()) {
            return Err(format!("{name}: プログラムファイルが重複しています"));
        }
        let instances = resource.elements("ProgramInstance")?;
        if instances.is_empty() {
            return Err(format!("{name}: スキャン対象プログラムがありません"));
        }
        for instance in instances {
            let name = identifier(instance.attr("name")?)?;
            let ty = instance.attr("typeName")?;
            if instance.attrs.contains_key("taskName")
                || (ty != "pou" && !ty.eq_ignore_ascii_case(name))
            {
                return Err(format!(
                    "{name}: タスク指定および異なる名前のPOU参照は未対応です"
                ));
            }
        }
    }
    let mut result: Vec<FileGroup> = Vec::new();
    let mut scheduled = BTreeSet::new();
    for (file, name) in schedule(root)? {
        let entry = all
            .get(&name)
            .filter(|entry| entry.pou.kind == Kind::Program)
            .ok_or_else(|| format!("{file}: スキャンPOUがありません: {name}"))?;
        if !scheduled.insert(name) {
            return Err(format!("{file}: プログラムが重複登録されています"));
        }
        if let Some(last) = result.last_mut().filter(|last| last.name == file) {
            last.pous.push(*entry);
        } else {
            result.push(FileGroup {
                name: file.into(),
                pous: vec![*entry],
            });
        }
    }
    let first_library = result.len();
    for entry in definitions {
        if entry.pou.kind == Kind::Program {
            if !scheduled.contains(&entry.pou.name) {
                return Err(format!("{}: スキャン実行登録がありません", entry.name));
            }
            continue;
        }
        let tag = if entry.pou.kind == Kind::Fb {
            "FbPouFile"
        } else {
            "FunPouFile"
        };
        let extension = format!("http://www.mitsubishielectric.com/xml/{tag}");
        let mut settings = entry
            .node
            .all("AddData")
            .flat_map(|data| data.all("Data"))
            .filter(|data| data.attrs.get("name") == Some(&extension));
        let name = match settings.next() {
            Some(data) => identifier(data.required(tag)?.attr("name")?)?.to_owned(),
            None => identifier(&format!("{}File", entry.name))?.to_owned(),
        };
        if settings.next().is_some() {
            return Err(format!(
                "{}: FB/FUNファイル指定が重複しています",
                entry.name
            ));
        }
        if let Some(file) = result[first_library..]
            .iter_mut()
            .find(|group| group.name.eq_ignore_ascii_case(&name))
        {
            if file.name != name || file.pous[0].pou.kind != entry.pou.kind {
                return Err(format!(
                    "{name}: FB/FUNファイル名または種別が衝突しています"
                ));
            }
            file.pous.push(entry);
        } else {
            if !files.insert(name.to_ascii_uppercase()) {
                return Err(format!(
                    "{name}: スキャンとFB/FUNのファイル名が衝突しています"
                ));
            }
            result.push(FileGroup {
                name,
                pous: vec![entry],
            });
        }
    }
    if result.len() > 128 {
        return Err("骨組み生成のファイル数上限は128件です".into());
    }
    Ok(result)
}

/// Whether the project tree of the XML can be written, without the templates.
pub(super) fn check(root: &Node, pous: &BTreeMap<String, Pou>) -> Result<()> {
    groups(root, pous).map(|_| ())
}

fn input_archive(role: &str, path: &Path, tree: &Tree) -> Result<(Archive, &'static str)> {
    let archive = Archive::open(path)?;
    let cpu = pair_cpu(&archive, tree).map_err(|err| format!("{role}: {err}"))?;
    Ok((archive, cpu))
}

/// The sheets and tables copied from the format sample must be those of the template's CPU.
fn same_cpu(template: &'static str, format: &str) -> Result<&'static str> {
    if template != format {
        return Err(format!(
            "書式見本のCPU（{format}）がテンプレートのCPU（{template}）と違います"
        ));
    }
    Ok(template)
}

/// Members the skeleton takes from the template. `ConvertData` is what a conversion made of
/// the template's programs, and a project newly made by GX Works3 has it. The skeleton is unconverted.
fn copied_from_template(name: &str) -> bool {
    let folder = name.split(['/', '\\']).next();
    name != "_Project.txc"
        && !name.starts_with('!')
        && !(name.contains(['/', '\\']) && matches!(folder, Some(".h" | "ConvertData")))
}

fn empty_body(seed: &Archive, entry: &GeneratedPou<'_>) -> Result<(String, Vec<u8>)> {
    let lang = entry.source.pou.language;
    let (table, suffix) = match lang {
        "ST" => ("StBlocks", "_STDB.db"),
        "LD" => ("LadderBlocks", "_LDDB.db"),
        _ => ("worksheet", "_FBDDB.db"),
    };
    let member = format!("{:016x}{suffix}", entry.seed_body);
    let db = Database::editable_skeleton(seed.read(&member)?, &member, 65536)?;
    let rows = db.query(&format!("SELECT id FROM {table}"))?;
    let [row] = rows.as_slice() else {
        return Err(format!("{member}: 空シートの書式見本が不正です"));
    };
    if lang == "LD"
        && db
            .query("SELECT id FROM LadderBlocks WHERE pos=1000000")?
            .len()
            != 1
    {
        return Err(format!("{member}: 終端だけの空ラダーが必要です"));
    }
    if lang == "FBD" {
        let found = db.query("SELECT data FROM worksheet")?;
        let data = found[0][0].blob().ok_or("FBD書式見本のシートが不正です")?;
        let text = crate::project::parameters::utf16(data)?;
        if !(text.contains("<LD />") || text.contains("<LD/>")) {
            return Err("空FBDシートの書式見本が必要です".into());
        }
    }
    let old = row[0].text().ok_or("書式見本のシート行IDが不正です")?;
    let hash = hex::encode(Sha256::digest(entry.body.to_le_bytes()));
    let guid = format!(
        "_guid/{}-{}-5{}-8{}-{}",
        &hash[..8],
        &hash[8..12],
        &hash[13..16],
        &hash[17..20],
        &hash[20..32]
    );
    db.query_params(
        &format!("UPDATE {table} SET id=? WHERE id=?"),
        &[Value::Text(guid), Value::Text(old.into())],
    )?;
    if lang == "ST" {
        db.query("UPDATE StBlocks SET data=';'")?;
    }
    Ok((format!("{:016x}{suffix}", entry.body), db.edited_bytes()?))
}

/// A sheet as a compressed project holds it: ST and FBD are text there, a ladder stays a database.
/// GX Works3 opens a compressed project with the database of an ST or FBD sheet as an empty one.
fn compressed_body(member: String, data: Vec<u8>) -> Result<(String, Vec<u8>)> {
    let Some(stem) = member.strip_suffix("_STDB.db").map(|id| format!("{id}_STDB"))
        .or_else(|| member.strip_suffix("_FBDDB.db").map(|id| format!("{id}_FBDDB")))
    else {
        return Ok((member, data));
    };
    let st = stem.ends_with("_STDB");
    let db = Database::open(data, &member)?;
    let rows = db.query(if st { "SELECT id, data FROM StBlocks" } else { "SELECT id, data FROM worksheet" })?;
    let [row] = rows.as_slice() else {
        return Err(format!("{member}: 本文行を一意に特定できません"));
    };
    let id = row[0].text().ok_or("本文行IDが不正です")?;
    let text = if st {
        // The line between is the position of the block. A sheet has one block here.
        format!("\u{feff}{id}\r\n1\r\n{}", row[1].text().ok_or("ST本文が不正です")?)
    } else {
        let sheet = crate::project::parameters::utf16(row[1].blob().ok_or("FBD本文が不正です")?)?;
        format!("\u{feff}{id}\r\n{sheet}")
    };
    Ok((format!("{stem}.txs"), text.into_bytes()))
}

fn step_info(seed: &Archive) -> Result<Vec<u8>> {
    let member = seed
        .names()
        .find(|name| name.ends_with("_StepInfo.db"))
        .ok_or("書式見本にStepInfoがありません")?;
    let db = Database::editable_skeleton(seed.read(member)?, member, 65536)?;
    for table in ["T_Block", "T_Step", "T_SourcePos"] {
        db.query(&format!("DELETE FROM {table}"))?;
    }
    db.edited_bytes()
}

#[derive(Serialize)]
pub struct SkeletonReport {
    pub state: &'static str,
    pub cpu: &'static str,
    pub xml_sha256: String,
    pub template_standard_sha256: String,
    pub template_compressed_sha256: String,
    pub format_standard_sha256: String,
    pub format_compressed_sha256: String,
    pub output_sha256: String,
    pub scan_files: Vec<String>,
    pub library_files: Vec<String>,
    pub pou_count: usize,
}

pub fn build_skeleton(
    xml: &Path,
    standard: &Path,
    compressed: &Path,
    seed_standard: &Path,
    seed_compressed: &Path,
) -> Result<(Vec<u8>, SkeletonReport)> {
    build(xml, [standard, compressed, seed_standard, seed_compressed], false)
}

/// The skeleton with the bodies of the XML in it. It needs no save in GX Works3 in between, only
/// the conversion there.
pub fn build_project(
    xml: &Path,
    standard: &Path,
    compressed: &Path,
    seed_standard: &Path,
    seed_compressed: &Path,
) -> Result<(Vec<u8>, SkeletonReport)> {
    build(xml, [standard, compressed, seed_standard, seed_compressed], true)
}

fn build(
    xml: &Path,
    [standard, compressed, seed_standard, seed_compressed]: [&Path; 4],
    with_bodies: bool,
) -> Result<(Vec<u8>, SkeletonReport)> {
    let (source, raw) = read_xml_for_gx3(xml)?;
    let pous = parse_pous_for_gx3(&source, with_bodies)?;
    let files = groups(&source, &pous)?;
    let template =
        fs::read(compressed).map_err(|e| format!("圧縮テンプレートを開けません: {e}"))?;
    let (template_tree, template_xml) = Tree::from_compressed_bytes(&template)?;
    let (seed_tree, seed_xml) = Tree::open_with_xml(seed_compressed)?;
    let (standard, template_cpu) = input_archive("テンプレート", standard, &template_tree)?;
    let (seed, format_cpu) = input_archive("書式見本", seed_standard, &seed_tree)?;
    let cpu = same_cpu(template_cpu, format_cpu)?;
    let mut target = Element::parse(&template_xml)?;
    let reference = Element::parse(&seed_xml)?;
    let xml_sha256 = hex::encode(Sha256::digest(raw));
    let namespace = format!("{xml_sha256}/{}", template_tree.sha256);
    let enabled_fbs = super::ld_enabled_fbs(&source)?;
    let generated = navigation::extend(
        &mut target,
        &reference,
        &files,
        namespace.as_bytes(),
        &enabled_fbs,
    )?;
    let (scan, library): (Vec<_>, Vec<_>) = files
        .iter()
        .partition(|group| group.pous[0].pou.kind == Kind::Program);
    let scan: Vec<_> = scan.iter().map(|file| file.name.as_str()).collect();
    let library: Vec<_> = library.iter().map(|file| file.name.as_str()).collect();
    let mut members = BTreeMap::new();
    for member in standard.members() {
        let name = member.name.as_str();
        if !copied_from_template(name) {
            continue;
        }
        if name.contains(['/', '\\'])
            || member.is_dir
            || members.insert(name.into(), standard.read(name)?).is_some()
        {
            return Err(format!(
                "テンプレートの内部メンバー形式が未対応です: {name}"
            ));
        }
    }
    members.insert(
        "CPU.PRM".into(),
        parameters::cpu_programs(&standard.read("CPU.PRM")?, &scan, &library)?,
    );
    let settings = target.program_settings_name()?;
    let settings_seed = reference.program_settings_name()?;
    members.insert(
        settings.clone(),
        parameters::program_w3pa(
            &standard.read(&settings)?,
            &seed.read(&settings_seed)?,
            &scan,
            &library,
        )?,
    );
    members.insert(
        "LabelData.db".into(),
        labels::write(
            standard.read("LabelData.db")?,
            seed.read("LabelData.db")?,
            &generated,
        )?,
    );
    let step = step_info(&seed)?;
    let sheets: BTreeMap<_, _> = generated
        .iter()
        .map(|entry| (entry.source.name.to_ascii_uppercase(), Sheet { id: entry.id, label: entry.label, body: entry.body }))
        .collect();
    for entry in &generated {
        let (mut member, mut body) = empty_body(&seed, entry)?;
        if with_bodies {
            let node = entry.source.node.required("MainBody")?.required("BodyContent")?;
            body = diagram::replace_body(body, &member, node, entry.source.pou, &pous, &sheets)
                .map_err(|err| format!("{}: {err}", entry.source.name))?;
            (member, body) = compressed_body(member, body)?;
        }
        if members.insert(member, body).is_some()
            || members
                .insert(format!("{}_StepInfo.db", entry.id), step.clone())
                .is_some()
        {
            return Err("生成した本文またはStepInfoのIDが衝突しました".into());
        }
    }
    let bytes = container::build(&template, &target.xml(), members)?;
    let (tree, _) = Tree::from_compressed_bytes(&bytes)?;
    for file in files
        .iter()
        .filter(|file| file.pous[0].pou.kind == Kind::Program)
    {
        let expected: Vec<_> = file
            .pous
            .iter()
            .map(|source| {
                generated
                    .iter()
                    .find(|entry| entry.source.name == source.name)
                    .unwrap()
                    .id
            })
            .collect();
        if tree.programs.get(&file.name) != Some(&expected)
            || tree.execution_folders.get(&file.name).map(String::as_str) != Some("scan")
        {
            return Err(format!(
                "{}: 生成したスキャンファイルの読戻しが一致しません",
                file.name
            ));
        }
    }
    Ok((
        bytes,
        SkeletonReport {
            state: if with_bodies { "awaiting_gx_works3_conversion" } else { "awaiting_gx_works3_standard_save" },
            cpu,
            xml_sha256,
            template_standard_sha256: standard.sha256().into(),
            template_compressed_sha256: template_tree.sha256,
            format_standard_sha256: seed.sha256().into(),
            format_compressed_sha256: seed_tree.sha256,
            output_sha256: tree.sha256,
            scan_files: scan.into_iter().map(str::to_owned).collect(),
            library_files: library.into_iter().map(str::to_owned).collect(),
            pou_count: generated.len(),
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_compressed_project_has_st_and_fbd_as_text() {
        let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples");
        let archive = Archive::open(&samples.join("iec-tank-pump.gx3")).unwrap();
        let mut kinds = BTreeMap::new();
        for name in archive.names().filter(|name| ["_STDB.db", "_LDDB.db", "_FBDDB.db"].iter().any(|end| name.ends_with(end))) {
            let data = archive.read(name).unwrap();
            let (member, body) = compressed_body(name.into(), data.clone()).unwrap();
            let kind = name.rsplit('_').next().unwrap();
            *kinds.entry(kind.to_owned()).or_insert(0) += 1;
            if kind == "LDDB.db" {
                assert_eq!((member.as_str(), &body), (name, &data));
                continue;
            }
            assert_eq!(member, name.replace(".db", ".txs"));
            let text = String::from_utf8(body).unwrap();
            let (id, rest) = text.strip_prefix('\u{feff}').unwrap().split_once("\r\n").unwrap();
            assert!(id.starts_with("_guid/") && id.len() == 42, "{id}");
            if kind == "STDB.db" {
                let db = Database::open(data, name).unwrap();
                let source = db.query("SELECT data FROM StBlocks").unwrap();
                assert_eq!(rest.strip_prefix("1\r\n"), source[0][0].text());
            } else {
                assert!(rest.starts_with("<?xml version=\"1.0\" encoding=\"utf-16\"?><body ") && rest.ends_with("</body>"));
            }
        }
        assert_eq!(kinds, [("FBDDB.db".into(), 3), ("LDDB.db".into(), 2), ("STDB.db".into(), 4)].into());
    }

    #[test]
    fn leaves_the_conversion_of_the_template_behind() {
        for name in ["_Project.txc", "!!Config.xml", ".h/e/.t/HEAD", "ConvertData\\", "ConvertData/1/Program.qpg"] {
            assert!(!copied_from_template(name), "{name}");
        }
        for name in ["CPU.PRM", "LabelData.db", "0312df1d6b28f0ff.w3pa", "Other/file"] {
            assert!(copied_from_template(name), "{name}");
        }
    }

    #[test]
    fn the_format_sample_has_the_cpu_of_the_template() {
        assert_eq!(same_cpu("R04CPU", "R04CPU").unwrap(), "R04CPU");
        let error = same_cpu("R04CPU", "R08ENCPU").unwrap_err();
        assert!(error.contains("R08ENCPU") && error.contains("R04CPU"), "{error}");
    }

    #[test]
    fn rejects_a_standard_and_a_compressed_save_of_different_cpus() {
        let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples");
        let mut tree = Tree::open(&samples.join("st-diagrams/companion.gx3")).unwrap();
        let standard = samples.join("st-dword.gx3");
        assert_eq!(input_archive("見本", &standard, &tree).unwrap().1, "R08ENCPU");
        (tree.unit, tree.unit_id) = ("R04".into(), "4097".into());
        let error = input_archive("見本", &standard, &tree).err().unwrap();
        assert!(error.contains("R08EN") && error.contains("R04"), "{error}");
    }

    #[test]
    fn rejects_a_cpu_that_was_not_compared() {
        let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples");
        let mut tree = Tree::open(&samples.join("st-diagrams/companion.gx3")).unwrap();
        let mut archive = Archive::open(&samples.join("st-dword.gx3")).unwrap();
        for (unit, id, cpu) in [("R04", "4097", Some("R04CPU")), ("R08", "4097", None), ("R08", "4098", None)] {
            (archive.unit, archive.unit_id) = (unit.into(), id.into());
            (tree.unit, tree.unit_id) = (unit.into(), id.into());
            assert_eq!(pair_cpu(&archive, &tree).ok(), cpu, "{unit} {id}");
        }
    }
}
