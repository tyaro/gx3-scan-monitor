//! Resolve CPU scan settings to the saved conversion groups and current LD rows.
pub(crate) mod inline;
pub(crate) mod parameters;
pub(crate) mod pou_mil;
mod sfc;

use crate::archive::Archive;
use crate::database::{Database, Value};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Ld,
    St,
    Fbd,
    Sfc,
}

#[derive(Debug)]
pub struct ProjectSchedule {
    pub rows: Vec<LdBlock>,
    /// Programs of `rows` that run once, before the first scan of the others.
    pub initial: Vec<String>,
    /// When the fixed scan and event execution type programs of `rows` run.
    pub triggers: BTreeMap<String, gx3sim_ir::Trigger>,
    pub standby: Vec<LdBlock>,
    pub zoom: Vec<LdBlock>,
    pub skipped_programs: Vec<(usize, String, String)>,
}

impl ProjectSchedule {
    pub fn ld_rows(rows: Vec<LdBlock>) -> Result<Vec<LdBlock>, String> {
        rows.into_iter()
            .filter(|r| !r.empty_companion)
            .map(|r| {
                if r.language == Language::Ld {
                    Ok(r)
                } else {
                    Err(format!(
                        "{}/{}: unsupported executable body {}",
                        r.program_name, r.block_name, r.body_member
                    ))
                }
            })
            .collect()
    }
}
#[derive(Debug)]
pub struct InlineAction {
    pub local_id: String,
    pub name: String,
    pub mil_id: i64,
    pub body_member: String,
    pub row_id: String,
    pub body_id: u64,
}

#[derive(Debug)]
pub struct LdBlock {
    pub inline_actions: Vec<InlineAction>,
    pub program_position: usize,
    pub block_position: usize,
    pub sheet_position: usize,
    pub program_name: String,
    pub block_name: String,
    pub body_member: String,
    pub mil_member: String,
    pub row_id: String,
    pub pos: f64,
    pub mil_pos: f64,
    pub language: Language,
    pub empty_companion: bool,
    pub(crate) generated_process: bool,
    pub(crate) source_step: Option<(String, String)>,
    pub binding_evidence: String,
}

#[derive(Deserialize)]
struct KnownBinding {
    sha256: String,
    program_name: String,
    group_id: String,
    block_name: String,
}
#[cfg(gx3sim_private_regressions)]
#[derive(Deserialize)]
struct Bindings {
    entries: Vec<KnownBinding>,
}

pub(crate) fn qpg_names(data: &[u8], count: usize) -> Result<Vec<String>, String> {
    fn candidate(data: &[u8], mut offset: usize, count: usize) -> Option<Vec<String>> {
        let mut names = Vec::new();
        for _ in 0..count {
            let size = u16::from_le_bytes(data.get(offset..offset + 2)?.try_into().ok()?) as usize;
            if size < 4 || !size.is_multiple_of(2) {
                return None;
            }
            let name = data.get(offset + 2..offset + 2 + size)?;
            if !name.ends_with(&[0, 0]) {
                return None;
            }
            let name = parameters::utf16(&name[..size - 2]).ok()?;
            if name.chars().any(char::is_control) {
                return None;
            }
            names.push(name);
            offset += 36 + size.div_ceil(4) * 4;
        }
        (data.get(offset + 4..offset + 10)? == [16, 0, 0, 0, 0, 52]).then_some(names)
    }
    let mut found = data
        .iter()
        .enumerate()
        .filter(|(_, v)| **v == 255)
        .filter_map(|(i, _)| candidate(data, i + 1, count));
    let names = found.next().ok_or("missing Program.qpg name table")?;
    if found.next().is_some() {
        return Err("ambiguous Program.qpg name table".into());
    }
    Ok(names)
}
struct Group {
    id: u64,
    blocks: Vec<(u64, String)>,
}
fn id(s: &str) -> Result<u64, String> {
    if s.is_empty() || s.len() > 20 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("invalid decimal project identifier {s:?}"));
    }
    s.parse()
        .map_err(|_| format!("invalid project identifier {s}"))
}
fn groups(a: &Archive, tree: Option<&crate::tree::Tree>) -> Result<Vec<Group>, String> {
    let mut links = BTreeMap::new();
    let mut allocated = BTreeMap::new();
    for n in a.names() {
        let path = n.replace('\\', "/");
        let parts: Vec<_> = path.split('/').collect();
        if let [dir, g, file] = parts.as_slice() {
            if !dir.eq_ignore_ascii_case("ConvertData") {
                continue;
            }
            let table = if file.eq_ignore_ascii_case("PouLinkOrder.info") {
                &mut links
            } else if file.eq_ignore_ascii_case("PmAllocateInfo.bin") {
                &mut allocated
            } else {
                continue;
            };
            if table.insert(id(g)?, path.clone()).is_some() {
                return Err(format!("duplicate conversion group member {path}"));
            }
        }
    }
    let mut result = vec![];
    let mut pous = HashSet::new();
    for g in allocated.keys() {
        let Some(path) = links.get(g) else {
            let empty_in_tree = tree.is_some_and(|tree| {
                tree.file_ids
                    .iter()
                    .any(|(name, id)| id == g && tree.programs.get(name).is_some_and(Vec::is_empty))
            });
            // An allocated program with no POUs has no PouLinkOrder. Verify
            // its entire compiled file is the observed program terminator.
            if empty_in_tree
                && a.read(&format!("ConvertData/{g}/ProgramFilePCode.pcode"))?
                    == [0x07, 0x02, 0x02, 0x15, 0x00, 0xff, 0x07]
            {
                result.push(Group {
                    id: *g,
                    blocks: Vec::new(),
                });
                continue;
            }
            return Err(format!("missing link order for allocated group {g}. {TREE_HINT}"));
        };
        let bytes = a.read(path)?;
        let ids = std::str::from_utf8(&bytes)
            .map_err(|e| e.to_string())?
            .lines()
            .map(|line| id(line.trim()))
            .collect::<Result<Vec<_>, _>>()?;
        if ids.is_empty() || ids.iter().any(|p| !pous.insert(*p)) {
            return Err(format!("empty or duplicate POU in {path}"));
        }
        let folder = path.rsplit_once('/').unwrap().0;
        let names = qpg_names(&a.read(&format!("{folder}/Program.qpg"))?, ids.len())
            .map_err(|e| format!("{path}: {e}"))?;
        result.push(Group {
            id: *g,
            blocks: ids.into_iter().zip(names).collect(),
        });
    }
    Ok(result)
}
/// Saved POU names for ladder bodies that can be browsed without a CPU program binding.
pub fn ld_body_names(a: &Archive) -> Result<BTreeMap<String, String>, String> {
    let mut files = Files::new();
    for member in a.members().iter().filter(|m| !m.is_dir) {
        let basename = member
            .name
            .rsplit(['/', '\\'])
            .next()
            .unwrap()
            .to_ascii_lowercase();
        files.entry(basename).or_default().push(member.name.clone());
    }
    let mut names = BTreeMap::new();
    for link in a.names() {
        let path = link.replace('\\', "/");
        let parts: Vec<_> = path.split('/').collect();
        let [dir, group, filename] = parts.as_slice() else {
            continue;
        };
        if !dir.eq_ignore_ascii_case("ConvertData")
            || !filename.eq_ignore_ascii_case("PouLinkOrder.info")
        {
            continue;
        }
        let order = a.read(link)?;
        let ids = std::str::from_utf8(&order)
            .map_err(|e| e.to_string())?
            .lines()
            .map(|l| id(l.trim()))
            .collect::<Result<Vec<_>, _>>()?;
        if ids.is_empty() {
            continue;
        }
        let labels = qpg_names(&a.read(&format!("{dir}/{group}/Program.qpg"))?, ids.len())?;
        for (pou, label) in ids.into_iter().zip(labels) {
            let step_name = format!("{pou}_stepinfo.db");
            if !files.contains_key(&step_name) {
                continue;
            }
            for r in crate::step_info::rows(a, file(&files, &step_name)?, "Pos")? {
                let Some(body) = r[2].integer() else { continue };
                let filename = format!("{:016x}_lddb.db", body as u64);
                if files.contains_key(&filename) {
                    let member = file(&files, &filename)?.to_owned();
                    if let Some(old) = names.insert(member.clone(), label.clone()) {
                        if old != label {
                            return Err(format!("{member}: 複数のPOUに所属"));
                        }
                    }
                }
            }
        }
    }
    Ok(names)
}
fn binding<'a>(
    groups: &'a [Group],
    name: &str,
    sha: &str,
    known: &[KnownBinding],
) -> Result<(&'a Group, &'static str), String> {
    if let [only] = groups {
        return Ok((only, "single allocated group"));
    }
    let mut candidates = vec![];
    for g in groups {
        let [(_, block)] = g.blocks.as_slice() else {
            continue;
        };
        let evidence = if known.iter().any(|k| {
            k.sha256 == sha
                && k.program_name == name
                && k.group_id == g.id.to_string()
                && &k.block_name == block
        }) {
            "GX Works3 screen confirmation for source digest"
        } else if block == name {
            "unique matching block name candidate"
        } else if name.bytes().all(|b| b.is_ascii_digit())
            && block
                .strip_prefix(name)
                .and_then(|s| s.chars().next())
                .is_some_and(|c| !c.is_ascii_digit())
        {
            "unique numeric block-name prefix candidate"
        } else {
            continue;
        };
        candidates.push((g, evidence));
    }
    match candidates.as_slice() {
        [one] => Ok(*one),
        _ => Err(format!(
            "{name}: {} candidate conversion groups among {} allocated groups ({} multi-block). CPU.PRM and W3PA identify the program by name; PouLinkOrder identifies blocks by ID. Provide the matching compressed project tree to verify the program file ID. {TREE_HINT}",
            candidates.len(),groups.len(),groups.iter().filter(|g|g.blocks.len()>1).count()
        )),
    }
}

/// How to make the file that a project with program files of no or several POUs needs.
const TREE_HINT: &str = "標準GX3だけではプログラムファイルを特定できません。GX Works3で、このGX3の写しを開き、\
    プロジェクトのプロパティでファイルサイズを「圧縮」にして保存し、その写しを対応する圧縮GX3（--tree-from）に指定してください。\
    写しは全変換し直さないでください。";

pub(crate) fn guid(value: &str) -> Result<String, String> {
    let lower = value.to_ascii_lowercase();
    let v = lower.strip_prefix("_guid/").unwrap_or(&lower);
    let v = v
        .strip_prefix('{')
        .and_then(|x| x.strip_suffix('}'))
        .unwrap_or(v);
    if v.len() != 36
        || !v.bytes().enumerate().all(|(i, b)| {
            if [8, 13, 18, 23].contains(&i) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
        || !v.bytes().any(|b| b != b'0' && b != b'-')
    {
        return Err(format!("invalid block GUID {value}"));
    }
    Ok(v.into())
}
pub(crate) fn pos(v: &Value) -> Result<f64, String> {
    match v {
        Value::Integer(i) if i.unsigned_abs() <= (1u64 << 53) => Ok(*i as f64),
        Value::Real(f) if f.is_finite() => Ok(*f),
        _ => Err("invalid row position".into()),
    }
}
type Files = HashMap<String, Vec<String>>;
pub(crate) fn source_files(archive: &Archive) -> Files {
    let mut files = Files::new();
    for member in archive.members().iter().filter(|m| !m.is_dir) {
        let name = member
            .name
            .rsplit(['/', '\\'])
            .next()
            .unwrap()
            .to_ascii_lowercase();
        files.entry(name).or_default().push(member.name.clone());
    }
    files
}

fn file<'a>(files: &'a Files, name: &str) -> Result<&'a str, String> {
    match files.get(name).map(Vec::as_slice) {
        Some([one]) => Ok(one),
        _ => Err(format!("missing or ambiguous project member {name}")),
    }
}

const EMPTY_FBD: &str = r#"<?xml version="1.0" encoding="utf-16"?><body xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xsd="http://www.w3.org/2001/XMLSchema"><LD /></body>"#;
const END_ONLY: &str = "V1:1:3:END:ms{el=[mc{op=cl{op=#:ct=a}}]}";
fn empty_companion(
    a: &Archive,
    member: &str,
    mil: &str,
    key: &str,
    position: f64,
    is_st: bool,
) -> Result<bool, String> {
    let db = Database::member(a, member)?;
    let query = if is_st {
        "SELECT id,data,pos FROM StBlocks"
    } else {
        "SELECT id,data,NULL FROM worksheet"
    };
    let rows = db.query(query)?;
    let [source] = rows.as_slice() else {
        return Ok(false);
    };
    if guid(source[0].text().ok_or("missing companion row id")?)? != key {
        return Ok(false);
    }
    let empty = if is_st {
        source[1].text() == Some(";") && pos(&source[2])? == position
    } else {
        source[1]
            .blob()
            .map(parameters::utf16)
            .transpose()?
            .as_deref()
            == Some(EMPTY_FBD)
    };
    if !empty {
        return Ok(false);
    }
    let rows = Database::member(a, mil)?.query("SELECT id,pos,data,ConvTarget FROM MIL")?;
    let [r] = rows.as_slice() else {
        return Ok(false);
    };
    Ok(
        guid(r[0].text().ok_or("invalid companion MIL GUID")?)? == key
            && pos(&r[1])? == position
            && r[2].text() == Some(END_ONLY)
            && r[3].integer() == Some(1),
    )
}

fn verify_generated_process(
    archive: &Archive,
    step: &str,
    block_id: &Value,
    body: i64,
    position: f64,
    mil: &str,
    key: &str,
) -> Result<(), String> {
    let db = Database::member(archive, step)?;
    let args = std::slice::from_ref(block_id);
    let blocks = db.query_params("SELECT StepSize FROM T_Block WHERE BlockID=?", args)?;
    let [block] = blocks.as_slice() else {
        return Err("generated process body ownership is ambiguous".into());
    };
    let rows = db.query_params(
        "SELECT s.MilID, s.Pos, s.ElementIDMacroFB, s.StepSize, p.SourcePosition
         FROM T_Step s LEFT JOIN T_SourcePos p ON s.BlockID=p.BlockID AND s.MilID=p.MilID
         WHERE s.BlockID=? ORDER BY s.MilID",
        args,
    )?;
    let total = rows
        .iter()
        .enumerate()
        .try_fold(0i64, |total, (index, row)| {
            if row[0].integer() != i64::try_from(index).ok()
                || pos(&row[1])? != position
                || row[2].integer() != Some(0)
                || row[4].text() != Some("GraphicObjectId=0")
            {
                return Err("invalid generated process source position".to_owned());
            }
            total
                .checked_add(
                    row[3]
                        .integer()
                        .filter(|n| *n >= 0)
                        .ok_or("invalid generated step size")?,
                )
                .ok_or_else(|| "generated process step size overflow".to_owned())
        })?;
    let own_mil = format!("{:016x}_mildb.db", body as u64);
    let data =
        pou_mil::data(archive, mil, key, position)?.ok_or("missing generated process MIL")?;
    let entries = crate::mil::mil_entries(&data)?;
    if !mil
        .rsplit(['/', '\\'])
        .next()
        .is_some_and(|name| name.eq_ignore_ascii_case(&own_mil))
        || Some(total) != block[0].integer()
        || entries.len() != rows.len()
        || !matches!(entries.last(), Some(crate::MilEntry::Instruction {
            kind, operation, condition, operands, operand_types, ..
        }) if kind == "cl" && operation == "END" && condition == "a"
            && operands.is_empty() && operand_types.is_empty())
        || !entries.iter().all(|entry| {
            matches!(entry, crate::MilEntry::Instruction {
            kind, operation, ..
        } if matches!(kind.as_str(), "cl" | "sct" | "lct")
            && !matches!(operation.as_str(), "FUNCALL" | "FBCALL"))
        })
    {
        return Err("generated process StepInfo and MIL differ".into());
    }
    Ok(())
}

/// A fixed-period/event program is harmless to omit only when its entire
/// current and compiled contents consist of the matching END placeholder.
fn confirm_end_placeholders(
    a: &Archive,
    files: &Files,
    group: &Group,
    tree: &crate::tree::Tree,
) -> Result<(), String> {
    for (pou, name) in &group.blocks {
        let step = file(files, &format!("{pou}_stepinfo.db"))?;
        let rows = crate::step_info::rows(a, step, "Pos")?;
        let [r] = rows.as_slice() else {
            return Err(format!(
                "{name}: periodic/event program has executable or unresolved rows"
            ));
        };
        let id = r[2]
            .integer()
            .filter(|n| *n != 0)
            .ok_or("unknown periodic/event body")? as u64;
        let block = tree
            .blocks
            .get(pou)
            .ok_or("periodic/event POU missing in tree")?;
        if block.unresolved_body_order || block.body_ids != [id] {
            return Err(format!(
                "{name}: periodic/event body differs from companion tree"
            ));
        }
        let key = guid(r[1].text().ok_or("invalid END placeholder GUID")?)?;
        let body = file(files, &format!("{id:016x}_lddb.db"))?;
        let db = Database::member(a, body)?;
        let rows = db.query("SELECT id,pos,blocktype,data FROM LadderBlocks")?;
        let [source] = rows.as_slice() else {
            return Err(format!(
                "{body}: periodic/event program requires an END-only LD body"
            ));
        };
        if guid(source[0].text().ok_or("invalid END placeholder source")?)? != key
            || pos(&source[1])? != pos(&r[0])?
            || source[2].integer() != Some(5)
            || source[3].text() != Some("V1:0:end{type=end:dim=1x1}")
        {
            return Err(format!(
                "{body}: periodic/event program requires an END-only LD body"
            ));
        }
        let mil = file(files, &format!("{id:016x}_mildb.db"))?;
        let rows = Database::member(a, mil)?.query("SELECT id,pos,data FROM MIL")?;
        let [compiled] = rows.as_slice() else {
            return Err(format!(
                "{mil}: periodic/event program requires END-only compilation"
            ));
        };
        if guid(compiled[0].text().ok_or("invalid END placeholder MIL")?)? != key
            || pos(&compiled[1])? != pos(&r[0])?
            || compiled[2].text() != Some(END_ONLY)
        {
            return Err(format!(
                "{mil}: periodic/event program requires END-only compilation"
            ));
        }
    }
    Ok(())
}

pub fn schedule(a: &Archive) -> Result<Vec<LdBlock>, String> {
    ProjectSchedule::ld_rows(schedule_mixed(a)?.rows)
}

pub fn schedule_mixed(a: &Archive) -> Result<ProjectSchedule, String> {
    schedule_with_tree(a, None)
}

fn tree_binding<'a>(
    tree: &crate::tree::Tree,
    groups: &'a [Group],
    name: &str,
) -> Result<(&'a Group, &'static str), String> {
    let file_id = tree
        .file_ids
        .get(name)
        .ok_or_else(|| format!("{name}: CPU program is missing from compressed tree"))?;
    let group = groups
        .iter()
        .find(|g| &g.id == file_id)
        .ok_or_else(|| format!("{name}: no allocation group for tree file ID {file_id}"))?;
    let ids = tree
        .programs
        .get(name)
        .ok_or_else(|| format!("{name}: missing tree POU list"))?;
    if !ids.is_empty() && tree.unresolved_order.contains(name) {
        return Err(format!("{name}: unresolved block order in compressed tree"));
    }
    if !ids
        .iter()
        .copied()
        .eq(group.blocks.iter().map(|(id, _)| *id))
    {
        return Err(format!(
            "{name}: tree block IDs/order differ from PouLinkOrder in group {file_id}"
        ));
    }
    Ok((
        group,
        "compressed tree program file ID and verified POU order",
    ))
}

pub fn schedule_with_tree(
    a: &Archive,
    tree: Option<&crate::tree::Tree>,
) -> Result<ProjectSchedule, String> {
    let settings = parameters::settings(a)?;
    if let Some(t) = tree {
        if a.unit_id.is_empty() || t.unit_id != a.unit_id || t.unit != a.unit {
            return Err(format!(
                "compressed tree CPU {} ({}) differs from standard save {} ({})",
                t.unit, t.unit_id, a.unit, a.unit_id
            ));
        }
    }
    let groups = groups(a, tree)?;
    let expected_count = tree.map_or(settings.len(), |t| t.programs.len());
    if groups.len() != expected_count || settings.is_empty() {
        return Err(format!(
            "{} program files for {} allocation groups",
            expected_count,
            groups.len()
        ));
    }
    if let Some(t) = tree {
        for name in t
            .programs
            .keys()
            .filter(|n| !settings.iter().any(|(s, _)| s == *n))
        {
            if t.execution_folders.get(name).map(String::as_str) != Some("no_execution_type") {
                return Err(format!(
                    "{name}: tree program absent from CPU settings outside NoExecutionType"
                ));
            }
            tree_binding(t, &groups, name)?;
        }
    }
    #[cfg(gx3sim_private_regressions)]
    let bindings: Bindings = serde_json::from_str(include_str!(
        "../../../gx3reader/program_bindings_confirmed.json"
    ))
    .map_err(|e| e.to_string())?;
    #[cfg(gx3sim_private_regressions)]
    let known = bindings.entries.as_slice();
    #[cfg(not(gx3sim_private_regressions))]
    let known = &[];
    let files = source_files(a);
    let mut schedule = ProjectSchedule {
        rows: vec![],
        initial: vec![],
        triggers: BTreeMap::new(),
        standby: vec![],
        zoom: vec![],
        skipped_programs: vec![],
    };
    let empty_members: HashSet<_> = a
        .members()
        .iter()
        .filter(|m| m.size == 0)
        .map(|m| m.name.as_str())
        .collect();
    let mut pou_mil_index = None;
    let mut call_names = None;
    let mut used = HashSet::new();
    let mut scheduled_rows = HashSet::new();
    let mut source_index = HashMap::<String, HashMap<String, (String, Option<f64>)>>::new();
    for (p, (name, kind)) in settings.iter().enumerate() {
        let (group, evidence) = match tree {
            Some(t) => tree_binding(t, &groups, name)?,
            None => binding(&groups, name, a.sha256(), known)?,
        };
        if !used.insert(group.id) {
            return Err(format!("{name}: repeated program binding"));
        }
        let mode = match kind {
            0 => "standby",
            1 => "scan",
            2 => "initial",
            4 => "fixed_scan",
            5 => "event",
            _ => return Err(format!("{name}: unsupported CPU execution type {kind}")),
        };
        if let Some(t) = tree {
            if t.execution_folders.get(name).map(String::as_str) != Some(mode) {
                return Err(format!(
                    "{name}: CPU code {kind} differs from companion tree execution folder"
                ));
            }
        }
        match kind {
            // Nothing but END: left out, whatever starts it.
            4 | 5 if tree.is_some_and(|tree| confirm_end_placeholders(a, &files, group, tree).is_ok()) => {
                schedule
                    .skipped_programs
                    .push((p + 1, name.clone(), mode.into()));
                continue;
            }
            0 => schedule
                .skipped_programs
                .push((p + 1, name.clone(), "standby".into())),
            1 => (),
            2 => schedule.initial.push(name.clone()),
            4 | 5 => {
                schedule.triggers.insert(name.clone(), parameters::trigger(a, p)?);
            }
            _ => return Err(format!("{name}: unsupported CPU execution type {kind}")),
        }
        for (b, (pou, block)) in group.blocks.iter().enumerate() {
            let step = file(&files, &format!("{pou}_stepinfo.db"))?;
            let rows = crate::step_info::rows(a, step, "Pos")?;
            if rows.is_empty() {
                return Err(format!("{step}: empty T_Block"));
            }
            let diagram = sfc::diagram(a, &files, &rows)?;
            if let Some(d) = &diagram {
                if *kind != 1 {
                    return Err(format!("{name}/{block}: {mode} SFC is unsupported"));
                }
                schedule.rows.push(LdBlock {
                    generated_process: false,
                    source_step: None,
                    inline_actions: Vec::new(),
                    language: Language::Sfc,
                    empty_companion: false,
                    program_position: p + 1,
                    block_position: b + 1,
                    sheet_position: 1,
                    program_name: name.clone(),
                    block_name: block.clone(),
                    body_member: d.body.clone(),
                    mil_member: d.mil.clone(),
                    row_id: d.row_id.clone(),
                    pos: pos(&rows[0][0])?,
                    mil_pos: pos(&rows[0][0])?,
                    binding_evidence: evidence.into(),
                });
            }
            let mut inline = inline::partition(a, &files, step, &rows)
                .map_err(|err| format!("{name}/{block}: {err}"))?;
            let rows = rows
                .into_iter()
                .filter(|r| !inline.ids.contains(&(r[2].integer().unwrap() as u64)))
                .collect::<Vec<_>>();
            if let Some(t) = tree {
                let tree_block = t
                    .blocks
                    .get(pou)
                    .ok_or_else(|| format!("{step}: POU absent in companion tree"))?;
                if tree_block
                    .inline_body_ids
                    .iter()
                    .copied()
                    .collect::<HashSet<_>>()
                    != inline.ids
                    || tree_block.inline_body_ids.len() != inline.ids.len()
                {
                    return Err(format!(
                        "{name}/{block}: companion inline body IDs disagree with StepInfo"
                    ));
                }
                let mut seen = HashSet::new();
                let body_ids = rows
                    .iter()
                    .map(|r| {
                        r[2].integer()
                            .map(|i| i as u64)
                            .ok_or("invalid StepInfo BodyID")
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let order: Vec<_> = body_ids
                    .into_iter()
                    .filter(|i| {
                        diagram.as_ref().is_none_or(|d| !d.zoom.contains(i)) && seen.insert(*i)
                    })
                    .collect();
                if let Some(d) = &diagram {
                    let from_tree: HashSet<_> = tree_block.zoom_body_ids.iter().copied().collect();
                    if from_tree.len() != tree_block.zoom_body_ids.len() || from_tree != d.zoom {
                        return Err(format!(
                            "{name}/{pou}: companion Zoom IDs disagree with compiled SFC diagram"
                        ));
                    }
                }
                if tree_block.unresolved_body_order || tree_block.body_ids != order {
                    return Err(format!(
                        "{name}/{block} (POU {pou}): 補助ツリーと {step} の本文ID・順序が不一致（ツリー {:?}、StepInfo {:?}）",
                        tree_block.body_ids, order
                    ));
                }
            }
            let mut whole_mil = None;
            let mut previous = HashMap::new();
            for (s, r) in rows.iter().enumerate() {
                let position = pos(&r[0])?;
                let zoom_id = r[2].integer().ok_or("invalid body ID")? as u64;
                if diagram.as_ref().is_some_and(|d| d.id == zoom_id) {
                    continue;
                }
                if previous.insert(diagram.as_ref().map(|_| zoom_id), position) == Some(position) {
                    return Err(format!("{step}: tied StepInfo positions"));
                }

                let key = guid(r[1].text().ok_or("invalid StepInfo GUID")?)?;
                let body_id = r[2]
                    .integer()
                    .filter(|i| *i != 0)
                    .ok_or_else(|| format!("{step}: unresolved BodyID for {key}"))?;
                let prefix = format!("{:016x}", body_id as u64);
                let matching: Vec<_> = [
                    (Language::Ld, "lddb"),
                    (Language::St, "stdb"),
                    (Language::Fbd, "fbddb"),
                ]
                .into_iter()
                .filter_map(|(kind, suffix)| {
                    let n = format!("{prefix}_{suffix}.db");
                    files.contains_key(&n).then_some((kind, n))
                })
                .collect();
                let [(language, base)] = matching.as_slice() else {
                    return Err(format!("{step}: missing or ambiguous body {prefix}"));
                };
                let member = file(&files, base)?;
                let own_name = format!("{prefix}_mildb.db");
                let own = files
                    .get(&own_name)
                    .map(|_| file(&files, &own_name))
                    .transpose()?;
                if (*language == Language::Fbd || own.is_none())
                    && rows.len() > 1
                    && whole_mil.is_none()
                {
                    if pou_mil_index.is_none() {
                        pou_mil_index = Some(pou_mil::Index::open(a)?)
                    }
                    whole_mil = Some(
                        pou_mil_index
                            .as_ref()
                            .unwrap()
                            .member(member, &rows)?
                            .map(str::to_owned),
                    );
                }
                let whole = whole_mil.as_ref().and_then(Option::as_deref);
                // A zero-byte own member contains no compiled row. A complete
                // POU table can independently prove that worksheet's MIL.
                let own = own.filter(|n| *language != Language::Fbd || !empty_members.contains(n));
                let mil = match (own, whole) {
                    (Some(own), Some(whole)) if own != whole && *language == Language::Fbd => {
                        let compiled = pou_mil::data(a, whole, &key, position)?
                            .ok_or("whole-POU MIL row missing")?;
                        if let Some(other) =
                            pou_mil::data(a, own, &key, position)?.filter(|v| *v != compiled)
                        {
                            let candidates = [(own, other.as_str()), (whole, compiled.as_str())];
                            if call_names.is_none() {
                                call_names = Some(pou_mil::FunctionNames::open(a)?)
                            }
                            call_names.as_ref().unwrap()
                                .select(a, member, &key, step, &r[1], candidates)?
                                .ok_or_else(|| format!(
                                    "{name}/{block}: different MIL payloads for {key} in {own} and {whole}; StepInfo and current FBD call types do not identify one candidate"
                                ))?
                        } else {
                            whole
                        }
                    }
                    (Some(own), _) => own,
                    (None, Some(whole)) => whole,
                    _ => {
                        return Err(format!(
                            "{name}/{block}: no MIL member for {member} and StepInfo {key}"
                        ))
                    }
                };
                let inline_actions = inline.sheets.remove(&key).unwrap_or_default();
                if !inline_actions.is_empty() {
                    let data =
                        pou_mil::data(a, mil, &key, position)?.ok_or("missing owner MIL row")?;
                    inline::validate_sites(&inline_actions, &data)
                        .map_err(|e| format!("{name}/{block}: {e}"))?;
                }
                if !scheduled_rows.insert((member, key.clone())) {
                    return Err(format!("{step}: repeated body row {key}"));
                }
                if !source_index.contains_key(member) {
                    let mut by_guid = HashMap::new();
                    let query = match language {
                        Language::Ld => "SELECT id,pos FROM LadderBlocks",
                        Language::St => "SELECT id,pos FROM StBlocks",
                        Language::Fbd => "SELECT id,NULL FROM worksheet",
                        Language::Sfc => unreachable!("handled by diagram loader"),
                    };
                    for row in Database::member(a, member)?.query(query)? {
                        let row_id = row[0].text().ok_or("invalid current body row id")?;
                        let pos = if *language == Language::Fbd {
                            None
                        } else {
                            Some(pos(&row[1])?)
                        };
                        if by_guid
                            .insert(guid(row_id)?, (row_id.to_owned(), pos))
                            .is_some()
                        {
                            return Err(format!("{member}: duplicate block GUID"));
                        }
                    }
                    source_index.insert(member.to_owned(), by_guid);
                }
                let index = &source_index[member];
                let (row_id, source_pos) = index
                    .get(&key)
                    .ok_or_else(|| format!("{step}: missing block GUID {key} in {member}"))?;
                let empty_companion = *language != Language::Ld
                    && index.len() == 1
                    && empty_companion(a, member, mil, &key, position, *language == Language::St)?;
                let generated_process = *language == Language::Fbd
                    && !empty_companion
                    && matches!(block.as_str(), "M+PHEADER" | "M+PFOOTER")
                    && rows.len() == 1
                    && index.len() == 1;
                if generated_process {
                    verify_generated_process(a, step, &r[1], body_id, position, mil, &key)
                        .map_err(|e| format!("{name}/{block}: {e}"))?;
                }
                let output = if diagram.is_some() {
                    if *language != Language::Ld {
                        return Err(format!("{member}: non-LD SFC Zoom is unsupported"));
                    }
                    &mut schedule.zoom
                } else if *kind == 0 {
                    &mut schedule.standby
                } else {
                    &mut schedule.rows
                };
                output.push(LdBlock {
                    inline_actions,
                    generated_process,
                    source_step: (*language == Language::Fbd)
                        .then(|| (step.to_owned(), r[1].text().unwrap().to_owned())),
                    language: *language,
                    empty_companion,
                    program_position: p + 1,
                    block_position: b + 1,
                    sheet_position: s + 1,
                    program_name: name.clone(),
                    block_name: block.clone(),
                    body_member: member.into(),
                    mil_member: mil.into(),
                    row_id: row_id.clone(),
                    pos: source_pos.unwrap_or(position),
                    mil_pos: if whole == Some(mil) {
                        position
                    } else {
                        source_pos.unwrap_or(position)
                    },
                    binding_evidence: evidence.into(),
                });
            }
        }
    }
    Ok(schedule)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_ambiguous_numeric_bindings_and_malformed_guids() {
        let groups = [
            Group {
                id: 1,
                blocks: vec![(1, "001入力".into())],
            },
            Group {
                id: 2,
                blocks: vec![(2, "001出力".into())],
            },
        ];
        assert!(binding(&groups, "001", "", &[]).is_err());
        assert!(guid("{00000000-0000-0000-0000-000000000000}").is_err());
        assert!(guid("_guid/00112233445566778899aabbccddeeff").is_err());
    }

    // The files stand in the order MAIN, LATER, INIT_A, INIT_B, WAITING.
    #[test]
    fn initial_and_standby_programs_are_told_apart() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../samples/iec-execution.gx3");
        let archive = Archive::open(&path).unwrap();
        let codes: Vec<_> = parameters::settings(&archive)
            .unwrap()
            .into_iter()
            .map(|(_, code)| code)
            .collect();
        let read = schedule_with_tree(&archive, None).unwrap();
        assert_eq!(read.initial, ["INIT_A", "INIT_B"]);
        let names = |rows: &[LdBlock]| rows.iter().map(|r| r.program_name.clone()).collect::<Vec<_>>();
        let mut rows = names(&read.rows);
        rows.sort();
        assert_eq!(rows, ["INIT_A", "INIT_B", "LATER", "MAIN"]);
        assert_eq!(names(&read.standby), ["WAITING"]);
        assert_eq!(read.skipped_programs.len(), 1);
        assert_eq!(codes.iter().filter(|code| **code == 2).count(), 2);
    }

    // Expected row order from the independently read project tree. The
    // optional Rust companion also checks the layouts that need names or Zooms.
    #[cfg(gx3sim_private_regressions)]
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../private-regressions/gx3sim-reader/project-1.rs"));
}
