//! Reads a GX Works2 project in one file (`.gxw`) without GX Works2.
//!
//! The parts, their ST and ladder bodies and the labels are read.
//! The file does not encrypt a part that has a password, but its author did not
//! want it shown: such a part has its name and the reason here, and nothing else.
mod compound;
mod compound_write;
mod item;
mod ladder;
mod ladder_write;
mod steps;
#[cfg(test)]
mod tests;
mod write;
#[cfg(test)]
mod write_tests;

use crate::archive::read_snapshot;
use crate::tree::{Reader, XmlEvent};
use compound::Compound;
pub use ladder::{Content, Row};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
pub use write::{write, Input};

type Result<T> = std::result::Result<T, String>;

const BODY: &str = ".Program.pou";
const LABELS: &str = ".Labels.lh";
const GLOBALS: &str = ".gh";
const STRUCTURE: &str = ".str";

#[derive(Debug, Serialize)]
pub struct Project {
    pub sha256: String,
    /// GX Works2 asks for a user and a password to open the project.
    pub user_management: bool,
    /// Saved with the check of GX Works2 that the file was not changed.
    pub security_check: bool,
    pub parts: Vec<Part>,
    pub global_labels: Vec<Labels>,
    pub structures: Vec<Structure>,
    /// What could not be read, with the item and the place in it.
    pub problems: Vec<Problem>,
}

impl Project {
    /// What could not be read of the body and the labels of a part.
    pub fn problems_of<'a>(&'a self, part: &Part) -> impl Iterator<Item = &'a Problem> {
        let items = [BODY, LABELS].map(|kind| format!("{}{kind}", part.name));
        let problems = self.problems.iter();
        problems.filter(move |problem| items.contains(&problem.item))
    }
}

#[derive(Debug, Serialize)]
pub struct Part {
    pub name: String,
    /// None when the item with the labels could not be read or has another mark.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<Kind>,
    /// Why nothing else of the part is here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hidden: Option<Hidden>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<Language>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub st: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ladder: Option<Vec<Row>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<Label>>,
    /// A label that is shown has this part as its type.
    pub used_as_fb: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Hidden {
    BlockPassword,
    /// The list of the passwords does not tell about the part.
    Unknown,
    UserManagement,
}

impl Hidden {
    pub fn reason(self) -> &'static str {
        match self {
            Self::BlockPassword => "保護されています（ブロックパスワード）",
            Self::Unknown => "保護の有無が分からないので、表示しません",
            Self::UserManagement => "ユーザ管理が付いたプロジェクトなので、表示しません",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    Program,
    FunctionBlock,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    St,
    Ladder,
}

#[derive(Debug, Serialize)]
pub struct Labels {
    pub name: String,
    pub labels: Vec<Label>,
}

#[derive(Debug, Serialize)]
pub struct Label {
    pub name: String,
    pub data_type: String,
    pub class: String,
    /// Empty when GX Works2 chooses the device.
    pub device: String,
    /// The same device as an address of IEC 61131-3 (`%IX16`).
    pub address: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub member_devices: Vec<String>,
    /// The value of a constant.
    pub initial: String,
    pub comment: String,
    pub remark: String,
    #[serde(skip)]
    fb: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Structure {
    pub name: String,
    pub members: Vec<Member>,
}

#[derive(Debug, Serialize)]
pub struct Member {
    pub name: String,
    pub data_type: String,
    pub initial: String,
    pub comment: String,
}

#[derive(Debug, Serialize)]
pub struct Problem {
    pub item: String,
    pub id: String,
    pub message: String,
}

pub fn open(path: &Path) -> Result<Project> {
    read(&read_snapshot(path)?)
}

/// The items of the project, as (name, number). The number names the stream.
fn catalog(xml: &[u8]) -> Result<Vec<(String, String)>> {
    let (mut items, mut ids, mut names) = (Vec::new(), BTreeSet::new(), BTreeSet::new());
    for row in rows(xml, "D_Projectdata")? {
        let value = |tag: &str| {
            row.get(tag)
                .cloned()
                .ok_or_else(|| format!("プロジェクトの目録に {tag} の無い項目があります。"))
        };
        let (id, name) = (value("iID")?, value("szName")?);
        // An item that was thrown away is not in the project any more.
        match value("bScrapFlag")?.as_str() {
            "false" => {}
            "true" => continue,
            _ => return Err("プロジェクトの目録の bScrapFlag を読めません。".into()),
        }
        if !ids.insert(id.clone()) || !names.insert(name.clone()) {
            return Err(format!("プロジェクトの目録に {name} が重なっています。"));
        }
        items.push((name, id));
    }
    Ok(items)
}

/// The elements in each `tag`, by their names. One that comes twice or has elements
/// of its own is refused, because it would not be certain which value counts.
fn rows(xml: &[u8], tag: &str) -> Result<Vec<BTreeMap<String, String>>> {
    let mut reader = Reader::new(xml, None, "プロジェクトの目録")?;
    let mut rows: Vec<BTreeMap<String, String>> = Vec::new();
    // The depth of the row and the element in it that is being read.
    let (mut row, mut field) = (None, None);
    while let Some((event, depth)) = reader.next(true)? {
        if matches!(event, XmlEvent::Element(_)) {
            if row.is_some_and(|row| depth <= row) {
                row = None;
            }
            if row.is_some_and(|row| depth > row + 1) {
                return Err(format!("プロジェクトの目録の {tag} の形が違います。"));
            }
        }
        match event {
            XmlEvent::Element(name) if row.is_none() && name == tag => {
                rows.push(BTreeMap::new());
                (row, field) = (Some(depth), None);
            }
            XmlEvent::Element(name) => {
                field = row.map(|_| name.to_owned());
                if let (Some(field), Some(values)) = (&field, rows.last_mut()) {
                    if values.insert(field.clone(), String::new()).is_some() {
                        return Err(format!("プロジェクトの目録に {field} が重なっています。"));
                    }
                }
            }
            XmlEvent::Text(text) => {
                if let (Some(row), Some(field), Some(values)) = (row, &field, rows.last_mut()) {
                    if depth == row + 2 {
                        values.entry(field.clone()).or_default().push_str(text);
                    }
                }
            }
        }
    }
    Ok(rows)
}

fn read(bytes: &[u8]) -> Result<Project> {
    let outer = Compound::new(bytes)?;
    let items = catalog(&outer.stream("projectdatalist.xml")?)?;
    // Anything but one plain "false" is taken as managed.
    let settings = rows(&outer.stream("projectlist.xml")?, "D_Project")?;
    let user_management = settings.len() != 1
        || settings
            .iter()
            .any(|row| row.get("bUserManage").map(String::as_str) != Some("false"));
    let security_check = outer.has("Project.gd2") && !outer.stream("Project.gd2")?.is_empty();
    let data = outer.stream("_hdb")?;
    let inner = Compound::new(&data)?;

    let mut problems = Vec::new();
    let mut note = |name: &str, id: &str, message: String| {
        problems.push(Problem {
            item: name.into(),
            id: id.into(),
            message,
        });
    };
    let find = |name: &str| items.iter().find(|(item, _)| item == name);
    let locks = match find("BlockPassword.bpw") {
        Some((name, id)) => match inner.stream(id).and_then(|bytes| item::locks(&bytes)) {
            Ok(locks) => locks,
            Err(error) => {
                note(name, id, error);
                BTreeMap::new()
            }
        },
        None => BTreeMap::new(),
    };

    let (mut parts, mut global_labels, mut structures) = (Vec::new(), Vec::new(), Vec::new());
    for (name, id) in &items {
        if let Some(part) = name.strip_suffix(BODY) {
            let hidden = match locks.get(part) {
                Some(true) => Some(Hidden::BlockPassword),
                None => Some(Hidden::Unknown),
                Some(false) => user_management.then_some(Hidden::UserManagement),
            };
            let mut found = Part {
                name: part.into(),
                kind: None,
                hidden,
                language: None,
                st: None,
                ladder: None,
                labels: None,
                used_as_fb: false,
            };
            if hidden.is_none() {
                match inner.stream(id).and_then(|bytes| item::body(&bytes)) {
                    Ok(item::Body::St(text)) => {
                        found.language = Some(Language::St);
                        found.st = Some(text);
                    }
                    Ok(item::Body::Ladder(ladder)) => {
                        found.language = Some(Language::Ladder);
                        found.ladder = Some(ladder.rows);
                        for problem in ladder.problems {
                            note(name, id, problem);
                        }
                    }
                    Err(error) => note(name, id, error),
                }
                match find(&format!("{part}{LABELS}")) {
                    Some((name, id)) => {
                        match inner.stream(id).and_then(|bytes| item::labels(&bytes)) {
                            Ok((kind, labels)) => {
                                found.kind = kind;
                                found.labels = Some(labels);
                            }
                            Err(error) => note(name, id, error),
                        }
                    }
                    None => note(name, id, "ラベルの項目がありません。".into()),
                }
            }
            parts.push(found);
        } else if user_management {
            // Nothing of the project is shown, so the shared labels are not either.
        } else if let Some(group) = name.strip_suffix(GLOBALS) {
            match inner
                .stream(id)
                .and_then(|bytes| item::global_labels(&bytes))
            {
                Ok(labels) => global_labels.push(Labels {
                    name: group.into(),
                    labels,
                }),
                Err(error) => note(name, id, error),
            }
        } else if let Some(structure) = name.strip_suffix(STRUCTURE) {
            match inner.stream(id).and_then(|bytes| item::structure(&bytes)) {
                Ok(members) => structures.push(Structure {
                    name: structure.into(),
                    members,
                }),
                Err(error) => note(name, id, error),
            }
        }
    }
    let used = parts
        .iter()
        .flat_map(|part| part.labels.iter().flatten())
        .chain(global_labels.iter().flat_map(|group| &group.labels))
        .filter_map(|label| label.fb.clone())
        .collect::<BTreeSet<_>>();
    for part in &mut parts {
        part.used_as_fb = used.contains(&part.name);
    }
    Ok(Project {
        sha256: hex::encode(Sha256::digest(bytes)),
        user_management,
        security_check,
        parts,
        global_labels,
        structures,
        problems,
    })
}
