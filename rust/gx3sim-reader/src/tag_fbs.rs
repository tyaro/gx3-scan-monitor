//! Applied process-control tags and their saved physical device assignments.
use crate::{archive::Archive, database::Database, device, tree::Reader};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

pub mod fadb;
mod scada;

const SETTINGS: &str = "TagFbSetting.xml";

#[derive(Serialize)]
pub struct Tag {
    number: u32,
    name: String,
    label: String,
    fb_type: String,
    tag_type: String,
    structure: String,
    comment: String,
    start: Option<String>,
    members: Vec<Member>,
}

#[derive(Serialize)]
struct Member {
    name: String,
    device: String,
    offset: u32,
    kind: &'static str,
}

pub fn read(archive: &Archive) -> Result<Vec<Tag>, String> {
    if !archive.names().any(|name| name == SETTINGS) {
        return Ok(vec![]);
    }
    let mut tags = applied_tags(&archive.read(SETTINGS)?)?;
    if tags.is_empty() {
        return Ok(tags);
    }
    let db = Database::member(archive, "LabelData.db")?;
    let rows = db.query(
        "SELECT g.ColumnStrValue, ty.ColumnStrValue, CAST(g.LabelID AS TEXT), g.RowID,
                n.ColumnStrValue, a.MELSECDevice, m.ColumnIntValue
         FROM DeviceAssignTbl a
         JOIN LabelTbl scope ON scope.LabelID = a.LabelID AND scope.LabelTypeID = 5122
         JOIN ColumnDataTbl g ON g.LabelID = a.LabelID AND g.RowID = a.RowID AND g.ColumnID = 2
         JOIN ColumnDataTbl ty ON ty.LabelID = a.LabelID AND ty.RowID = a.RowID
              AND ty.ColumnID = 3 AND ty.ColumnIntValue = 99
         JOIN InstanceLayerTbl child ON child.InstanceID = a.InstanceID
              AND child.LabelID = a.RelatedLabelID AND child.RowID = a.RelatedRowID
         JOIN InstanceLayerTbl parent ON parent.InstanceID = child.ParentInstanceID
              AND parent.ParentInstanceID = -1
              AND parent.LabelID = a.LabelID AND parent.RowID = a.RowID
         JOIN ColumnDataTbl n ON n.LabelID = a.RelatedLabelID AND n.RowID = a.RelatedRowID AND n.ColumnID = 2
         JOIN ColumnDataTbl m ON m.LabelID = n.LabelID AND m.RowID = n.RowID AND m.ColumnID = 3
         WHERE a.RowID > 0 AND n.ColumnStrValue IN
               ('FUNC','MAN','AUT','CAS','MANI','AUTI','CASI','CSV','CMV','CASDR',
                'TRKF','PV','MV','SVC','SV')",
    )?;
    let mut assignments = BTreeMap::<_, BTreeMap<_, BTreeMap<_, BTreeSet<_>>>>::new();
    for row in &rows {
        let (Some(label), Some(structure), Some(member), Some(address), Some(kind)) = (
            row[0].text(),
            row[1].text(),
            row[4].text(),
            row[5].text(),
            row[6].integer(),
        ) else {
            continue;
        };
        if let (Some(id), Some(number)) = (row[2].text(), row[3].integer()) {
            assignments
                .entry((label, structure))
                .or_default()
                .entry((id, number))
                .or_default()
                .entry(member)
                .or_default()
                .insert((address, kind));
        }
    }
    for tag in &mut tags {
        let Some(owners) = assignments.get(&(tag.label.as_str(), tag.structure.as_str())) else {
            continue;
        };
        if owners.len() != 1 {
            continue;
        }
        let members = owners.values().next().expect("one owner");
        let Some(func) = members.get("FUNC").filter(|addresses| addresses.len() == 1) else {
            continue;
        };
        let Some(&(start, 4)) = func.first() else {
            continue;
        };
        let Some(base) = device::parse(start).filter(|device| device.area == "ZR") else {
            continue;
        };
        tag.start = Some(base.name());
        tag.members = members
            .iter()
            .filter(|(_, addresses)| addresses.len() == 1)
            .filter_map(|(&name, addresses)| {
                let &(address, kind) = addresses.first()?;
                member(name, address, kind, base.address)
            })
            .collect();
        tag.members
            .sort_by(|a, b| (a.offset, &a.device).cmp(&(b.offset, &b.device)));
    }
    Ok(tags)
}

fn member(name: &str, address: &str, kind: i64, start: u32) -> Option<Member> {
    let (word, bit) = address
        .split_once('.')
        .map_or((address, None), |(word, bit)| (word, Some(bit)));
    let word = device::parse(word).filter(|word| word.area == "ZR")?;
    let kind = match (kind, bit) {
        (1, Some(bit)) if bit.len() == 1 && u8::from_str_radix(bit, 16).is_ok() => "BOOL",
        (2, None) => "WORD",
        (4, None) => "INT",
        (6, None) if word.address < u32::MAX => "REAL",
        _ => return None,
    };
    Some(Member {
        name: name.into(),
        device: address.into(),
        offset: word.address.checked_sub(start)?,
        kind,
    })
}

fn applied_tags(xml: &[u8]) -> Result<Vec<Tag>, String> {
    let mut reader = Reader::new(xml, None, SETTINGS)?;
    if reader.element()? != Some(("TagFbSetting", 0)) {
        return Err(format!("{SETTINGS}: ルート要素が不正です"));
    }
    let mut applied = false;
    let mut tags = BTreeMap::new();
    while let Some((name, depth)) = reader.element()? {
        if depth == 1 {
            applied = name == "ApplyTagFbSettingRows";
        } else if applied && depth == 2 && name == "ApplyRow" {
            let number = reader
                .attribute(c"No")?
                .and_then(|s| s.parse::<u32>().ok())
                .filter(|number| *number > 0)
                .ok_or("タグFBの適用番号が不正です")?;
            let tag = Tag {
                number,
                name: reader
                    .attribute(c"Name")?
                    .filter(|s| !s.is_empty())
                    .ok_or("タグFBの名前がありません")?,
                label: reader.attribute(c"ApplyName")?.unwrap_or_default(),
                fb_type: reader.attribute(c"Type")?.unwrap_or_default(),
                tag_type: reader.attribute(c"TagType")?.unwrap_or_default(),
                structure: reader.attribute(c"TagStruct")?.unwrap_or_default(),
                comment: reader.attribute(c"Comment")?.unwrap_or_default(),
                start: None,
                members: vec![],
            };
            if tags.insert(number, tag).is_some() {
                return Err(format!("タグFBの適用番号が重複しています: {number}"));
            }
        }
    }
    Ok(tags.into_values().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_uses_applied_rows_and_saved_word_addresses() {
        let tags = applied_tags(
            br#"<TagFbSetting>
            <TagFbSettingRows><SettingRow No="42" Name="PendingEdit"/></TagFbSettingRows>
            <ApplyTagFbSettingRows>
                <ApplyRow No="42" Name="DEMO_VALVE_01" ApplyName="DEMO_VALVE_01" TagStruct="M+TM_SWM"/>
            </ApplyTagFbSettingRows>
        </TagFbSetting>"#,
        )
        .unwrap();
        assert_eq!(tags.len(), 1);
        assert_eq!((&*tags[0].name, &*tags[0].label), ("DEMO_VALVE_01", "DEMO_VALVE_01"));
        assert!(tags[0].start.is_none());

        let trkf = member("TRKF", "ZR8334.D", 1, 8330).unwrap();
        assert_eq!((trkf.offset, trkf.kind), (4, "BOOL"));
        assert_eq!(member("MV", "ZR8342", 6, 8330).unwrap().offset, 12);
        assert!(member("SV", "ZR8329", 6, 8330).is_none());
    }
}
