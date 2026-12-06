//! Generate the verified R08ENCPU template FB and identify it in a rebuilt GX3 pair.
use crate::{
    archive::Archive, database::Database, project, settings, st_source, symbols::Symbols,
    tree::Tree,
};
use serde::Serialize;
use std::path::Path;

pub const CPU: &str = "R08ENCPU";
pub const FB: &str = "FB_AddOne";
pub const BODY: &str = "IF InValue < 0 THEN\r\n    OutValue := -1;\r\nELSIF InValue > 100 THEN\r\n    OutValue := -1;\r\nELSE\r\n    OutValue := InValue + 1;\r\nEND_IF;\r\n";
pub const HARNESS: &str = "TransferProbe(InValue := D5100, OutValue => D5101);";

#[cfg(gx3sim_private_regressions)]
include!("../../../private-regressions/st-fb-template.rs");
#[cfg(not(gx3sim_private_regressions))]
const TEMPLATE: Option<&[u8]> = None;
const MEMBER: &str = "617c9635161c8cf6_STDB.db";
const ROW: &str = "_guid/5bc06a33-baf7-4e01-a1be-af8b39244f42";

fn fb_sheet(archive: &Archive) -> Result<project::LdBlock, String> {
    let symbols = Symbols::open(archive)?;
    let (id, _) = symbols.fb(FB).ok_or("FB_AddOne が見つかりません")?;
    let mut body = symbols.pou_body(archive, id)?;
    if body.language != project::Language::St || body.sheets.len() != 1 {
        return Err("FB_AddOne のST本文が一意に定まりません".into());
    }
    Ok(body.sheets.remove(0))
}

pub fn generate() -> Result<(Vec<u8>, String), String> {
    let template = TEMPLATE.ok_or("このビルドにはST FB生成用スケルトンが含まれていません")?;
    let skeleton = Archive::from_bytes(template.to_vec())?;
    let fb = fb_sheet(&skeleton)?;
    if fb.body_member != MEMBER || !fb.row_id.eq_ignore_ascii_case(ROW) {
        return Err("同梱スケルトンのST FBを特定できません".into());
    }
    let database = Database::update_template_st(skeleton.read(MEMBER)?, MEMBER, ROW, BODY)?;
    let bytes = skeleton.replace_template_member(MEMBER, &database)?;
    let generated = Archive::from_bytes(bytes.clone())?;
    if generated.names().ne(skeleton.names()) || st_source(&generated, &fb)? != BODY {
        return Err("生成GX3を読み戻せませんでした".into());
    }
    for name in generated
        .members()
        .iter()
        .filter(|entry| !entry.is_dir && entry.name != MEMBER)
        .map(|entry| &entry.name)
    {
        if generated.read(name)? != skeleton.read(name)? {
            return Err(format!("ST本文以外のメンバーが変わりました: {name}"));
        }
    }
    Ok((bytes, generated.sha256().to_owned()))
}

#[derive(Serialize)]
pub struct Readback {
    pub cpu: &'static str,
    pub fb: &'static str,
    pub gx_works3_version: Option<String>,
    pub st_member: String,
    pub fb_st: String,
    pub mil_rows: i64,
    pub caller_st_member: String,
    pub caller_st: String,
    pub caller_mil_rows: i64,
    pub standard_sha256: String,
    pub compressed_sha256: String,
}

fn normalized(st: &str) -> String {
    st.chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

fn mil_rows(archive: &Archive, sheet: &project::LdBlock) -> Result<i64, String> {
    let rows = Database::member(archive, &sheet.mil_member)?.query("SELECT count(*) FROM MIL")?;
    rows[0][0]
        .integer()
        .filter(|&count| count > 0)
        .ok_or_else(|| format!("変換済みMILが空です: {}", sheet.mil_member))
}

pub fn readback(standard: &Path, compressed: &Path) -> Result<Readback, String> {
    let archive = Archive::open(standard)?;
    if settings::hardware(&archive)?.cpu_model.as_deref() != Some(CPU) {
        return Err(format!("CPU型式が {CPU} と一致しません"));
    }
    let tree = Tree::open(compressed)?;
    let schedule = project::schedule_with_tree(&archive, Some(&tree))?;
    let fb = fb_sheet(&archive)?;
    let fb_st = st_source(&archive, &fb)?;
    if normalized(&fb_st) != normalized(BODY) {
        return Err("移植先のFB本文が生成STと一致しません".into());
    }
    let mut calls = Vec::new();
    for sheet in schedule
        .rows
        .iter()
        .filter(|row| row.language == project::Language::St)
    {
        let source = st_source(&archive, sheet)?;
        if normalized(&source).trim_matches(';') == normalized(HARNESS).trim_matches(';') {
            calls.push((sheet, source));
        }
    }
    let [(caller, caller_st)] = calls.as_slice() else {
        return Err("スキャン実行のST試験呼出しが一意に定まりません".into());
    };
    Ok(Readback {
        cpu: CPU,
        fb: FB,
        gx_works3_version: tree.app_version,
        mil_rows: mil_rows(&archive, &fb)?,
        st_member: fb.body_member,
        fb_st,
        caller_mil_rows: mil_rows(&archive, caller)?,
        caller_st_member: caller.body_member.clone(),
        caller_st: caller_st.clone(),
        standard_sha256: archive.sha256().into(),
        compressed_sha256: tree.sha256,
    })
}

#[cfg(all(test, gx3sim_private_regressions))]
mod tests {
    use super::*;

    #[test]
    fn embedded_template_generation_is_reproducible() {
        let first = generate().expect("embedded template should generate a readable GX3");
        assert_eq!(first, generate().unwrap());
    }
}
