//! Names and callable declarations attested by independent QPG and label tables.
use crate::step_info::Placeholder;
use crate::database::Database;
use crate::{Archive, Result};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PouKind {
    Fb,
    LibraryFb,
    Function,
    Program,
}

#[derive(Debug)]
pub(crate) struct Pou {
    pub name: String,
    pub kind: PouKind,
    pub table: Option<String>,
}

#[derive(Debug)]
pub(crate) struct Declaration {
    pub table: String,
    pub row: i64,
    pub name: String,
    pub class: String,
    pub type_id: i64,
    pub type_name: String,
    pub target_table: Option<String>,
    pub array: bool,
    /// GX Works3's "Access from External Device" check box (column 29 of a global label).
    pub external: bool,
}

impl Declaration {
    pub fn matches_code(&self, code: &str) -> bool {
        !self.array
            && matches!(
                (self.type_id, code),
                (1, "Abl")
                    | (2 | 4, "A16")
                    | (2, "A16u")
                    | (4, "A16s")
                    | (3 | 5 | 8, "A32")
                    | (3, "A32u")
                    | (5, "A32s")
                    | (6, "Ar32")
                    | (7, "Ar64")
                    | (9, "Ass")
                    | (10, "Asd")
            )
    }
}

#[derive(Default)]
pub(crate) struct Symbols {
    pous: BTreeMap<String, Pou>,
    array_dimensions: BTreeMap<String, Vec<(i64, i64)>>,
    whole_mil: RefCell<Option<crate::project::pou_mil::Index>>,
    declarations: BTreeMap<String, Declaration>,
    default_string32: BTreeSet<String>,
    kinds: BTreeMap<String, i64>,
    languages: RefCell<BTreeMap<String, crate::project::Language>>,
}

impl Symbols {
    pub fn scalar_string_capacity(&self, key: &str, label: &Declaration) -> Option<usize> {
        label.type_name.parse::<usize>().ok().filter(|size| (1..=255).contains(size))
            // A saved default with 17 allocated words holds at least 32 data bytes and NUL.
            .or_else(|| self.default_string32.contains(key).then_some(32))
    }

    pub fn open(archive: &Archive) -> Result<Self> {
        let mut symbols = Self::default();
        if archive
            .names()
            .any(|n| n.eq_ignore_ascii_case("LabelData.db"))
        {
            let db = Database::member(archive, "LabelData.db")?;
            for row in db.query("SELECT LabelID,LabelTypeID FROM LabelTbl")? {
                if let (Some(table), Some(kind)) = (row[0].text(), row[1].integer()) {
                    symbols.kinds.insert(table.into(), kind);
                }
            }
            let tables: BTreeSet<_> = db
                .query("SELECT lower(name) FROM sqlite_master WHERE type='table'")?
                .into_iter()
                .filter_map(|r| r[0].text().map(str::to_owned))
                .collect();
            let mut related = BTreeMap::<_, BTreeSet<_>>::new();
            if tables.contains("rowrelationtbl") {
                for row in db.query("SELECT LabelID,RowID,RelatedLabelID FROM RowRelationTbl WHERE RelatedLabelID IS NOT NULL")? {
                    if let (Some(table), Some(row_number), Some(target)) = (row[0].text(), row[1].integer(), row[2].text()) {
                        related.entry(format!("_lid/{table}/{row_number}")).or_default().insert(target.to_owned());
                    }
                }
            }
            let mut arrays = BTreeSet::new();
            if tables.contains("arrayinfotbl") {
                for row in db.query("SELECT LabelID,RowID,StartNo,ArrayCount FROM ArrayInfoTbl ORDER BY LabelID,RowID,ArrayNo")? {
                    if let (Some(table), Some(number)) = (row[0].text(), row[1].integer()) {
                        let key=format!("_lid/{table}/{number}");
                        arrays.insert(key.clone());
                        let first=row[2].integer().ok_or("invalid ST array lower bound")?;
                        let count=row[3].integer().ok_or("invalid ST array element count")?;
                        symbols.array_dimensions.entry(key).or_default().push((first,count));
                    }
                }
            }
            for data in db.query("SELECT n.LabelID,n.RowID,n.ColumnStrValue,t.ColumnIntValue,t.ColumnStrValue,c.ColumnStrValue,x.ColumnStrValue
                FROM ColumnDataTbl n JOIN ColumnDataTbl t ON t.LabelID=n.LabelID AND t.RowID=n.RowID AND t.ColumnID=3
                LEFT JOIN ColumnDataTbl c ON c.LabelID=n.LabelID AND c.RowID=n.RowID AND c.ColumnID=1
                LEFT JOIN ColumnDataTbl x ON x.LabelID=n.LabelID AND x.RowID=n.RowID AND x.ColumnID=29
                WHERE n.ColumnID=2 AND n.ColumnStrValue<>''")? {
                let (Some(table), Some(row), Some(name), Some(type_id)) =
                    (data[0].text(), data[1].integer(), data[2].text(), data[3].integer()) else { continue; };
                let key = format!("_lid/{table}/{row}");
                let target_table = related.get(&key).filter(|r| r.len() == 1).and_then(|r| r.first().cloned());
                let declaration = Declaration { table: table.into(), row, name: name.into(), type_id,
                    class: data[5].text().unwrap_or_default().into(), type_name: data[4].text().unwrap_or_default().into(),
                    target_table, array: arrays.contains(&key), external: data[6].text() == Some("1") };
                if symbols.declarations.insert(key.clone(), declaration).is_some() {
                    return Err(format!("ラベル宣言が重複 {key}"));
                }
            }
            if tables.contains("rowtbl") {
                for data in db.query("SELECT t.LabelID,t.RowID,CAST(r.BitCount AS TEXT) FROM ColumnDataTbl t
                    JOIN RowTbl r ON r.LabelID=t.LabelID AND r.RowID=t.RowID
                    WHERE t.ColumnID=3 AND t.ColumnIntValue=9 AND t.ColumnStrValue='-1'")? {
                    if let (Some(table), Some(row), Some(words)) = (data[0].text(), data[1].integer(), data[2].text().and_then(|n| n.parse::<i64>().ok())) {
                        let key = format!("_lid/{table}/{row}");
                        let dims = symbols.array_dimensions(&key).unwrap_or_default();
                        if dims.iter().try_fold(17_i64, |total, (_, count)| total.checked_mul(*count)) == Some(words) {
                            symbols.default_string32.insert(key);
                        }
                    }
                }
            }
        }
        let mut all_pous = BTreeMap::<String, Option<String>>::new();
        for member in archive.names() {
            let path = member.replace('\\', "/");
            let parts: Vec<_> = path.split('/').collect();
            let [dir, group, leaf] = parts.as_slice() else {
                continue;
            };
            if !dir.eq_ignore_ascii_case("ConvertData")
                || !leaf.eq_ignore_ascii_case("PouLinkOrder.info")
                || group.parse::<u64>().is_err()
            {
                continue;
            }
            let data = archive.read(member)?;
            let text = std::str::from_utf8(&data).map_err(|e| e.to_string())?;
            let ids = text
                .lines()
                .map(|s| s.trim().parse::<u64>().map(|n| n.to_string()))
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(|_| format!("{member}: POU IDが不正"))?;
            let names = archive
                .read(&format!("{dir}/{group}/Program.qpg"))
                .and_then(|q| crate::project::qpg_names(&q, ids.len()))
                .ok();
            for (i, id) in ids.into_iter().enumerate() {
                all_pous
                    .entry(id)
                    .and_modify(|n| *n = None)
                    .or_insert_with(|| names.as_ref().map(|names| names[i].clone()));
            }
        }
        for (id, name) in all_pous {
            let Some(name) = name else {
                continue;
            };
            let tables: BTreeSet<_> = symbols
                .declarations
                .values()
                .filter_map(|declaration| {
                    if declaration.row == -1
                        && symbols.kinds.get(&declaration.table) == Some(&5125)
                        && declaration.name.to_lowercase() == name.to_lowercase()
                    {
                        Some((false, declaration.table.clone()))
                    } else if declaration.row > 0
                        && declaration.type_id == 99
                        && declaration.type_name.to_lowercase() == name.to_lowercase()
                    {
                        declaration
                            .target_table
                            .as_ref()
                            .filter(|t| symbols.kinds.get(*t) == Some(&5126))
                            .map(|table| (true, table.clone()))
                    } else {
                        None
                    }
                })
                .collect();
            let (kind, table) = match tables.iter().collect::<Vec<_>>().as_slice() {
                [] => (PouKind::Program, None),
                [(true, table)] => (PouKind::Fb, Some(table.clone())),
                [(false, table)] => (PouKind::Function, Some(table.clone())),
                _ => continue,
            };
            let kind = if kind == PouKind::Fb
                && crate::library_fb_ports::formals(&name).is_some()
                && library_placeholder(archive, &id)?
            {
                PouKind::LibraryFb
            } else {
                kind
            };
            symbols.pous.insert(id, Pou { name, kind, table });
        }
        Ok(symbols)
    }

    /// Declarations for synthetic tests: `(key, row)` pairs, array dimensions by
    /// key, and the label tables that are global.
    #[cfg(test)]
    pub(crate) fn for_test(
        declarations: Vec<(&str, Declaration)>,
        dimensions: Vec<(&str, Vec<(i64, i64)>)>,
        globals: &[&str],
    ) -> Self {
        Self {
            declarations: declarations.into_iter().map(|(k, d)| (k.to_owned(), d)).collect(),
            array_dimensions: dimensions.into_iter().map(|(k, d)| (k.to_owned(), d)).collect(),
            kinds: globals.iter().map(|t| ((*t).to_owned(), 5122)).collect(),
            ..Self::default()
        }
    }

    pub fn pou(&self, id: &str) -> Option<&Pou> {
        self.pous.get(id)
    }

    pub fn array_dimensions(&self, id: &str) -> Option<&[(i64, i64)]> {
        self.array_dimensions.get(id).map(Vec::as_slice)
    }

    pub fn declaration(&self, raw: &str) -> Option<&Declaration> {
        let key = raw
            .strip_prefix("l{id=")
            .and_then(|s| s.strip_suffix('}'))
            .unwrap_or(raw);
        self.declarations.get(key)
    }

    pub fn fb(&self, name: &str) -> Option<(&str, &Pou)> {
        self.named(name, PouKind::Fb)
    }

    /// The same project with an FB whose labels are in the table.
    #[cfg(test)]
    pub fn with_fb(mut self, name: &str, table: &str) -> Self {
        self.pous.insert(table.into(), Pou { name: name.into(), kind: PouKind::Fb, table: Some(table.into()) });
        self
    }

    /// A project with one function, whose declarations are the given (row, name, class).
    #[cfg(test)]
    pub fn of_function(name: &str, declarations: &[(i64, &str, &str)]) -> Self {
        let table = "10".to_owned();
        let pou = Pou { name: name.into(), kind: PouKind::Function, table: Some(table.clone()) };
        let declarations = declarations.iter().map(|&(row, name, class)| {
            let declaration = Declaration {
                table: table.clone(),
                row,
                name: name.into(),
                class: class.into(),
                type_id: 3,
                type_name: "INT".into(),
                target_table: None,
                array: false,
                external: false,
            };
            (format!("_lid/{table}/{row}"), declaration)
        });
        Self { pous: [("1".into(), pou)].into(), declarations: declarations.collect(), ..Default::default() }
    }

    pub fn function(&self, name: &str) -> Option<(&str, &Pou)> {
        self.named(name, PouKind::Function)
    }

    fn named(&self, name: &str, kind: PouKind) -> Option<(&str, &Pou)> {
        let name = name.to_lowercase();
        let mut matches = self
            .pous
            .iter()
            .filter(|(_, p)| p.kind == kind && p.name.to_lowercase() == name);
        let (id, pou) = matches.next()?;
        matches.next().is_none().then_some((id.as_str(), pou))
    }

    pub fn declarations(&self) -> impl Iterator<Item = (&str, &Declaration)> {
        self.declarations
            .iter()
            .map(|(key, row)| (key.as_str(), row))
    }

    /// The declared bytes of the labels and members of STRING that are shorter than `SHORT_STRING`.
    pub fn short_strings(&self) -> BTreeMap<&str, usize> {
        self.declarations()
            // Row -1 is the result of a function.
            .filter(|(_, declaration)| declaration.type_id == 9 && declaration.row >= 0)
            .filter_map(|(key, declaration)| Some((key, self.scalar_string_capacity(key, declaration)?)))
            .filter(|(_, size)| *size < gx3sim_ir::SHORT_STRING as usize)
            .collect()
    }

    pub fn structure(&self, table: &str) -> bool {
        self.kinds.get(table) == Some(&5123)
    }

    pub fn global(&self, table: &str) -> bool {
        self.kinds.get(table) == Some(&5122)
    }

    pub fn program_local(&self, table: &str) -> bool {
        self.kinds.get(table) == Some(&5121)
    }

    pub fn library_fb(&self, name: &str) -> Option<(&str, BTreeMap<&str, i64>)> {
        let formals = crate::library_fb_ports::formals(name)?;
        if self.fb(name).is_some() {
            return None;
        }
        let tables: BTreeSet<_> = self
            .declarations
            .values()
            .filter(|d| d.type_id == 99 && d.type_name == name)
            .filter_map(|d| d.target_table.as_deref())
            .filter(|t| self.kinds.get(*t) == Some(&5126))
            .collect();
        if tables.len() != 1 {
            return None;
        }
        let table = *tables.first()?;
        let mut rows = BTreeMap::new();
        for &formal in formals {
            let mut candidates = self
                .declarations
                .values()
                .filter(|d| d.table == table && d.name == formal);
            let declaration = candidates.next()?;
            if candidates.next().is_some() {
                return None;
            }
            rows.insert(formal, declaration.row);
        }
        Some((table, rows))
    }

    pub fn pous(&self) -> impl Iterator<Item = (&str, &Pou)> {
        self.pous.iter().map(|(key, pou)| (key.as_str(), pou))
    }
}

/// A vendor FB can have a linked POU and a sentinel StepInfo record but no user body.
fn library_placeholder(archive: &Archive, id: &str) -> Result<bool> {
    let Some(step) = unique_member(archive, &format!("{id}_StepInfo.db"))? else {
        return Ok(false);
    };
    let rows = crate::step_info::rows(archive, step, "Pos")?;
    let [row] = rows.as_slice() else {
        return Ok(false);
    };
    if crate::project::pos(&row[0])? != 0. {
        return Ok(false);
    }
    let body = match crate::step_info::placeholder(row, crate::step_info::has_body_ids(archive, step)?) {
        Placeholder::No => return Ok(false),
        Placeholder::Unnumbered => return Ok(true),
        Placeholder::Body(body) => body,
    };
    for suffix in ["LDDB", "FBDDB", "STDB", "SFCDB", "MilDB"] {
        if unique_member(archive, &format!("{:016x}_{suffix}.db", body))?.is_some() {
            return Ok(false);
        }
    }
    Ok(true)
}

fn unique_member<'a>(archive: &'a Archive, basename: &str) -> Result<Option<&'a str>> {
    let mut matches = archive.names().filter(|name| {
        name.rsplit(['/', '\\'])
            .next()
            .is_some_and(|leaf| leaf.eq_ignore_ascii_case(basename))
    });
    let found = matches.next();
    if matches.next().is_some() {
        return Err(format!("メンバーが重複 {basename}"));
    }
    Ok(found)
}

pub(crate) struct PouBody {
    pub language: crate::project::Language,
    pub sheets: Vec<crate::project::LdBlock>,
}

impl Symbols {
    /// Whether the FB is of the macro type. GX Works3 then marks the steps of its body with the FB's
    /// own ID; it marks none of them in an FB of the subroutine type.
    pub fn is_macro_fb(&self, archive: &Archive, id: &str) -> Result<bool> {
        let Some(step) = unique_member(archive, &format!("{id}_StepInfo.db"))? else {
            return Ok(false);
        };
        let own = id.parse::<u64>().map_err(|_| format!("POU IDが不正 {id}"))? as i64;
        let rows = Database::member(archive, step)?.query_params(
            "SELECT 1 FROM T_Step WHERE ElementIDMacroFB=? LIMIT 1",
            &[crate::database::Value::Integer(own)],
        )?;
        Ok(!rows.is_empty())
    }

    pub fn pou_language(&self, archive: &Archive, id: &str) -> Result<crate::project::Language> {
        if let Some(language) = self.languages.borrow().get(id) {
            return Ok(*language);
        }
        let language = self.pou_body(archive, id)?.language;
        self.languages.borrow_mut().insert(id.to_owned(), language);
        Ok(language)
    }

    pub fn pou_body(&self, archive: &Archive, id: &str) -> Result<PouBody> {
        use crate::project::{guid, pos, Language};
        let pou = self
            .pou(id)
            .ok_or_else(|| format!("POU {id} が一意に定まらない"))?;
        if !matches!(pou.kind, PouKind::Function | PouKind::Fb) {
            return Err(format!("{} ({id}): FB/FUNの宣言表がありません", pou.name));
        }
        let step = unique_member(archive, &format!("{id}_StepInfo.db"))?
            .ok_or_else(|| format!("POU {id}: StepInfoがありません"))?;
        let rows = crate::step_info::rows(archive, step, "Pos,BlockID")?;
        if rows.is_empty() {
            return Err(format!("{step}: 呼出し本文がありません"));
        }
        let mut inline = crate::project::inline::Partition::default();
        let multiple_bodies = rows.iter().any(|r| r[2].integer() != rows[0][2].integer());
        if multiple_bodies {
            let files = crate::project::source_files(archive);
            inline = crate::project::inline::partition(archive, &files, step, &rows)?;
        }
        let rows = rows
            .into_iter()
            .filter(|r| {
                !r[2]
                    .integer()
                    .is_some_and(|id| inline.ids.contains(&(id as u64)))
            })
            .collect::<Vec<_>>();
        let mut sheets = Vec::new();
        let mut seen = BTreeSet::new();
        let multiple_bodies = rows.iter().any(|r| r[2].integer() != rows[0][2].integer());
        let mut body_members = BTreeMap::new();
        let mut source_tables = BTreeMap::new();
        let mut whole = None;
        let mut language = None;
        for (index, row) in rows.iter().enumerate() {
            let position = pos(&row[0])?;
            if index > 0 && position == pos(&rows[index - 1][0])? {
                return Err(format!("{step}: 呼出し本文のPosが重複"));
            }
            let key = guid(row[1].text().ok_or("不正なStepInfo GUID")?)?;
            if !seen.insert(key.clone()) {
                return Err(format!("{step}: 呼出し本文GUIDが重複"));
            }
            let body = row[2]
                .integer()
                .filter(|&n| n != 0)
                .ok_or("呼出し本文BodyIDが不正")? as u64;
            if let std::collections::btree_map::Entry::Vacant(slot) = body_members.entry(body) {
                let mut members = Vec::new();
                for (lang, suffix, query) in [
                    (Language::Ld, "LDDB", "SELECT id,pos FROM LadderBlocks"),
                    (Language::St, "STDB", "SELECT id,pos FROM StBlocks"),
                    (Language::Fbd, "FBDDB", "SELECT id,NULL FROM worksheet"),
                ] {
                    if let Some(member) =
                        unique_member(archive, &format!("{body:016x}_{suffix}.db"))?
                    {
                        members.push((lang, member, query));
                    }
                }
                let [(lang, body_member, query)] = members.as_slice() else {
                    return Err(format!(
                        "{step}: 呼出し本文の言語とメンバーが一意に定まらない"
                    ));
                };
                let own_name = format!("{body:016x}_MilDB.db");
                let own = unique_member(archive, &own_name)?.filter(|name| {
                    archive
                        .members()
                        .iter()
                        .any(|m| m.name == *name && m.size != 0)
                });
                slot.insert((*lang, *body_member, *query, own));
            }
            let (lang, body_member, query, own) = &body_members[&body];
            let own = *own;
            if !source_tables.contains_key(body_member) {
                let mut sources = BTreeMap::new();
                for source in Database::member(archive, body_member)?.query(query)? {
                    let raw = source[0].text().ok_or("呼出し本文GUIDが不正")?;
                    let source_pos = if *lang == Language::Fbd {
                        None
                    } else {
                        Some(pos(&source[1])?)
                    };
                    if sources
                        .insert(guid(raw)?, (raw.to_owned(), source_pos))
                        .is_some()
                    {
                        return Err(format!("{body_member}: 本文GUIDが重複"));
                    }
                }
                source_tables.insert(*body_member, sources);
            }
            if *lang == Language::Fbd && multiple_bodies && whole.is_none() {
                let mut cached = self.whole_mil.borrow_mut();
                if cached.is_none() {
                    *cached = Some(crate::project::pou_mil::Index::open(archive)?);
                }
                whole = Some(
                    cached
                        .as_ref()
                        .unwrap()
                        .member(body_member, &rows)?
                        .map(str::to_owned),
                );
            }
            let compiled = whole.as_ref().and_then(Option::as_deref);
            let mil = match (compiled, own) {
                (Some(all), Some(own)) if all != own => {
                    let data = crate::project::pou_mil::data(archive, all, &key, position)?
                        .ok_or("whole-POU MIL row missing")?;
                    if crate::project::pou_mil::data(archive, own, &key, position)?
                        .is_some_and(|candidate| candidate != data)
                    {
                        return Err(format!("{step}: 呼出しのMIL候補が一致しない {key}"));
                    }
                    all
                }
                (Some(all), _) => all,
                (_, Some(own)) => own,
                _ => return Err(format!("{step}: 呼出し本文のMILがありません {key}")),
            };
            let inline_actions = inline.sheets.remove(&key).unwrap_or_default();
            if !inline_actions.is_empty() {
                let data = crate::project::pou_mil::data(archive, mil, &key, position)?
                    .ok_or("missing owner MIL row")?;
                crate::project::inline::validate_sites(&inline_actions, &data)?;
            }
            let source = source_tables.get_mut(body_member).unwrap().remove(&key);
            let (mut empty, row_id) = if let Some((raw, source_pos)) = source {
                if source_pos.is_some_and(|p| p != position) {
                    return Err(format!("{step}: 呼出し本文 {key} のPosが不一致"));
                }
                (false, raw)
            } else {
                // The final entry can have its own GUID and empty MIL in the full POU,
                // sharing its preceding worksheet's BodyID without a second diagram.
                if *lang != Language::Fbd
                    || index == 0
                    || index + 1 != rows.len()
                    || rows[index - 1][2].integer() != row[2].integer()
                    || crate::project::pou_mil::data(archive, mil, &key, position)?.as_deref()
                        != Some("V1:0:")
                {
                    return Err(format!("{step}: StepInfoに対応する呼出し本文がない {key}"));
                }
                (true, format!("_guid/{key}"))
            };
            let mut effective = *lang;
            if rows.len() == 1
                && *lang == Language::St
                && crate::project::pou_mil::data(archive, mil, &key, position)?.as_deref()
                    == Some("V1:0:")
            {
                let source = Database::member(archive, body_member)?
                    .query("SELECT id,data FROM StBlocks")?;
                if matches!(source.as_slice(),[block] if block[0].text()==Some(&row_id) && block[1].text().is_some_and(|s|s.trim()==";"))
                {
                    empty = true;
                    effective = Language::Fbd;
                }
            }
            if rows.len() == 1 && *lang == Language::Ld {
                let blocks = Database::member(archive, body_member)?
                    .query("SELECT id,blocktype,data FROM LadderBlocks")?;
                if matches!(blocks.as_slice(),[block] if block[0].text()==Some(&row_id) && block[1].integer()==Some(5) && block[2].text()==Some("V1:0:cb{fg=fg{dim=-1x1}}"))
                    && crate::project::pou_mil::data(archive, mil, &key, position)?.as_deref()
                        == Some("V1:0:")
                {
                    empty = true;
                    effective = Language::Fbd;
                }
            }
            if language
                .replace(effective)
                .is_some_and(|old| old != effective)
            {
                return Err(format!("{step}: 呼出し本文が複数の言語に分かれています"));
            }
            sheets.push(crate::project::LdBlock {
                generated_process: false,
                source_step: (effective == Language::Fbd && !empty)
                    .then(|| (step.to_owned(), row[1].text().unwrap().to_owned())),
                program_position: 0,
                block_position: 1,
                sheet_position: index + 1,
                program_name: pou.name.clone(),
                block_name: pou.name.clone(),
                body_member: (*body_member).into(),
                mil_member: mil.into(),
                row_id,
                pos: position,
                mil_pos: position,
                language: effective,
                inline_actions,
                empty_companion: empty,
                binding_evidence: String::new(),
            });
        }
        if !inline.sheets.is_empty() {
            return Err(format!("{step}: unresolved inline ST worksheet"));
        }
        let language = language.unwrap();
        if language != Language::Ld && source_tables.values().any(|r| !r.is_empty()) {
            return Err(format!("{step}: 所有が確定しない呼出し本文"));
        }
        Ok(PouBody { language, sheets })
    }

    pub fn program_scope(&self, entries: &[crate::mil::MilEntry]) -> Result<Option<String>> {
        let mut tables = BTreeSet::new();
        for entry in entries {
            if let crate::mil::MilEntry::Instruction { operands, .. } = entry {
                for operand in operands {
                    for part in operand.match_indices("_lid/") {
                        if let Some((table, _)) = operand[part.0 + 5..].split_once('/') {
                            if self.program_local(table) {
                                tables.insert(table.to_owned());
                            }
                        }
                    }
                }
            }
        }
        if tables.len() > 1 {
            return Err("複数のプログラムローカルラベル表がMILに現れる".into());
        }
        Ok(tables.into_iter().next())
    }
}

#[cfg(test)]
#[test]
fn only_strings_that_end_before_the_digits_of_a_number_are_short() {
    let label = |row: i64, type_id: i64, size: &str| Declaration {
        table: "1".into(), row, name: format!("L{row}"), class: String::new(), type_id, type_name: size.into(),
        target_table: None, array: row == 2, external: false,
    };
    let labels = vec![
        ("_lid/1/-1", label(-1, 9, "4")), ("_lid/1/1", label(1, 9, "2")), ("_lid/1/2", label(2, 9, "9")),
        ("_lid/1/3", label(3, 9, "10")), ("_lid/1/4", label(4, 9, "")), ("_lid/1/5", label(5, 4, "2")),
    ];
    let symbols = Symbols::for_test(labels, vec![], &[]);
    assert_eq!(symbols.short_strings(), [("_lid/1/1", 2), ("_lid/1/2", 9)].into());
}

#[cfg(all(test, gx3sim_private_regressions))]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[cfg(gx3sim_private_regressions)]
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../private-regressions/gx3sim-reader/symbols-1.rs"));

    #[cfg(gx3sim_private_regressions)]
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../private-regressions/gx3sim-reader/symbols-2.rs"));
}
