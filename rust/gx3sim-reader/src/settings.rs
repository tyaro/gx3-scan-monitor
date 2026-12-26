//! CPU parameter records and label shapes used by the portable trial.
use crate::database::{Database, Value};
use crate::{Archive, Result};
use serde_json::{json, Value as Json};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) fn timer_limits(data: &[u8]) -> Result<Json> {
    if data.len() < 16 || !data.starts_with(&[0x80, 0]) {
        return Err("CPU.PRM のヘッダー形式が未対応".into());
    }
    let word = |at| u16::from_le_bytes([data[at], data[at + 1]]);
    let mut position = usize::from(word(2));
    if position < 16 || position % 2 != 0 {
        return Err("CPU.PRM のヘッダー長が不正".into());
    }
    let mut limits = Json::Null;
    while let Some(header) = data.get(position..position.saturating_add(8)) {
        let words = u32::from_le_bytes(header[..4].try_into().unwrap()) as usize;
        let size = words.checked_mul(2).ok_or("CPU.PRM の長さが不正")?;
        let end = position.checked_add(size).ok_or("CPU.PRM の長さが不正")?;
        if words < 4 || end > data.len() {
            return Err(format!("CPU.PRM のレコード長が不正 byte {position}"));
        }
        if word(position + 4) == 0x3200 {
            if !limits.is_null() || size != 20 {
                return Err("CPU.PRM のタイマ時限レコードの長さまたは件数が不正".into());
            }
            let interval = |offset| -> Result<String> {
                let value = word(position + offset);
                Ok(match word(position + offset + 2) {
                    0x6000 => value.to_string(),
                    0x4000 => format!("{}.{:02}", value / 100, value % 100),
                    0x3000 => format!("{}.{:03}", value / 1000, value % 1000),
                    code => return Err(format!("CPU.PRM のタイマ時限単位が未対応 {code:04X}")),
                })
            };
            limits = json!({
                "low_speed_ms": interval(8)?,
                "high_speed_ms": interval(12)?,
                "long_ms": interval(16)?,
                "offset": position,
            });
        }
        position = end;
    }
    if data.get(position..) != Some(&[0xff; 4]) {
        return Err(format!("CPU.PRM の終端が不正 byte {position}"));
    }
    Ok(limits)
}

pub(crate) struct Hardware {
    pub control_system: bool,
    pub cpu_model: Option<String>,
    pub units: Vec<(u32, String)>,
}

pub(crate) fn hardware(archive: &Archive) -> Result<Hardware> {
    let db = Database::member(archive, "UnitConfig.dat")?;
    let cpus = db.query(
        "SELECT DISTINCT obj.ObjectName FROM CPUUnit cpu
        JOIN Object obj ON obj.ObjectID = cpu.ObjectID",
    )?;
    if cpus.is_empty() {
        return Err("UnitConfig.dat の CPUUnit に構成CPUがありません".into());
    }
    let mut control = false;
    let mut cpu_models = Vec::new();
    for row in cpus {
        let name = row[0]
            .text()
            .filter(|name| !name.trim().is_empty())
            .ok_or("UnitConfig.dat の CPU型式を特定できません")?;
        control |= name
            .strip_prefix('R')
            .and_then(|name| name.strip_suffix("PCPU"))
            .is_some_and(|digits| {
                !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
            });
        cpu_models.push(name.to_owned());
    }
    let cpu_model = if cpu_models.len() == 1 {
        cpu_models.pop()
    } else {
        cpu_models.into_iter().find(|model| {
            model == &archive.unit || model.strip_suffix("CPU") == Some(archive.unit.as_str())
        })
    };
    let mut units = BTreeMap::new();
    for row in db.query(
        "SELECT o.ObjectName,p.StartIO,p.IOPoint FROM Object o
        JOIN ParameterUnit p ON p.ObjectID=o.ObjectID AND p.Identificationkey=0
        LEFT JOIN CPUUnit c ON c.ObjectID=o.ObjectID WHERE c.ObjectID IS NULL ORDER BY o.ObjectID",
    )? {
        if let (Some(name), Some(start), Some(points)) =
            (row[0].text(), row[1].integer(), row[2].integer())
        {
            if (0..0xffff).contains(&start) && points > 0 {
                units.entry((start >> 4) as u32).or_insert(name.to_owned());
            }
        }
    }
    Ok(Hardware {
        control_system: control,
        cpu_model,
        units: units.into_iter().collect(),
    })
}

fn id_part(value: &Value) -> Result<String> {
    if let Some(name) = value.text() {
        Ok(name.to_owned())
    } else if let Some(number) = value.integer() {
        Ok(number.to_string())
    } else {
        Err("LabelData.db の宣言IDが不正".into())
    }
}

fn label_key(columns: &[Value]) -> Result<String> {
    Ok(format!(
        "_lid/{}/{}",
        id_part(&columns[0])?,
        id_part(&columns[1])?
    ))
}

type Shapes = BTreeMap<String, (Option<i64>, Vec<(i64, i64)>)>;
type DeviceAliases = BTreeMap<String, (String, u32)>;
/// A label and what the trial cannot honour about it. It stops the conversion
/// only when a circuit uses the label.
pub(crate) type Unsupported = (String, String);

pub(crate) struct Labels {
    pub shapes: Json,
    pub aliases: DeviceAliases,
    pub constants: Vec<((String, i64), String)>,
    pub retained: Vec<(String, i64)>,
    pub unsupported: Vec<Unsupported>,
}

/// The decimal (or TRUE/FALSE) text the engine reads as an initial value.
fn constant_value(kind: Option<i64>, text: &str) -> Option<String> {
    let text = text.trim().replace('_', "").to_ascii_uppercase();
    if kind == Some(1) {
        return match text.strip_prefix("BOOL#").unwrap_or(&text) {
            "TRUE" | "1" => Some("TRUE".into()),
            "FALSE" | "0" => Some("FALSE".into()),
            _ => None,
        };
    }
    if matches!(kind, Some(6 | 7)) {
        let digits = ["LREAL#", "REAL#", "E"].iter().find_map(|prefix| text.strip_prefix(prefix)).unwrap_or(&text);
        let valid = if kind == Some(6) {
            gx3sim_ir::real_constant(digits).is_some()
        } else {
            digits.parse::<f64>().is_ok_and(f64::is_finite)
        };
        return valid.then(|| digits.to_owned());
    }
    let limits = match kind {
        Some(2 | 4) => i64::from(i16::MIN)..=i64::from(u16::MAX),
        Some(3 | 5) => i64::from(i32::MIN)..=i64::from(u32::MAX),
        _ => return None,
    };
    let digits = ["DWORD#", "UDINT#", "DINT#", "WORD#", "UINT#", "INT#", "K"]
        .iter()
        .find_map(|prefix| text.strip_prefix(prefix))
        .unwrap_or(&text);
    let radix = [("16#", 16), ("H", 16), ("8#", 8), ("2#", 2)]
        .into_iter()
        .find_map(|(prefix, radix)| digits.strip_prefix(prefix).map(|digits| (digits, radix)));
    let value = match radix {
        Some((digits, _)) if digits.starts_with(['+', '-']) => return None,
        Some((digits, radix)) => i64::from_str_radix(digits, radix),
        None => digits.parse(),
    };
    value.ok().filter(|value| limits.contains(value)).map(|value| value.to_string())
}

fn label_constants(
    db: &Database,
    declarations: &Shapes,
    unsupported: &mut Vec<Unsupported>,
) -> Result<Vec<((String, i64), String)>> {
    let mut constants = Vec::new();
    for row in db.query(
        "SELECT class.LabelID,class.RowID,value.ColumnStrValue
         FROM ColumnDataTbl class LEFT JOIN ColumnDataTbl value
           ON value.LabelID=class.LabelID AND value.RowID=class.RowID AND value.ColumnID=5
         WHERE class.ColumnID=1 AND class.RowID>0
           AND class.ColumnStrValue IN ('VAR_GLOBAL_CONSTANT','VAR_CONSTANT')
         ORDER BY class.LabelID,class.RowID",
    )? {
        let key = label_key(&row)?;
        let text = row[2].text().unwrap_or_default();
        let Some((kind, dims)) = declarations.get(&key) else {
            continue;
        };
        match constant_value(*kind, text).filter(|_| dims.is_empty()) {
            Some(value) => constants.push((
                (id_part(&row[0])?, row[1].integer().ok_or("定数ラベルの行IDが不正")?),
                value,
            )),
            None => unsupported.push((key, format!("定数ラベルの値 {text}"))),
        }
    }
    Ok(constants)
}

/// Labels that keep their values over a power cycle or reset of the CPU: global ones, those of
/// a program, and those of a function block, which every instance of it keeps.
fn retained_labels(db: &Database) -> Result<Vec<(String, i64)>> {
    db.query(
        "SELECT LabelID,RowID FROM ColumnDataTbl
         WHERE ColumnID=1 AND RowID>0 AND ColumnStrValue IN
         ('VAR_GLOBAL_RETAIN','VAR_RETAIN','VAR_OUTPUT_RETAIN','VAR_PUBLIC_RETAIN')
         ORDER BY LabelID,RowID",
    )?
    .iter()
    .map(|row| Ok((id_part(&row[0])?, row[1].integer().ok_or("保持ラベルの行IDが不正")?)))
    .collect()
}

/// Refuse a circuit that uses a label whose value or storage would differ.
pub(crate) fn check_used(unsupported: &[Unsupported], names: impl Fn(&str) -> String, circuits: &[&Json]) -> Result<()> {
    fn uses(value: &Json, id: &str) -> bool {
        match value {
            Json::String(text) => text.match_indices(id).any(|(at, _)| {
                !text[at + id.len()..].starts_with(|next: char| next.is_ascii_digit())
            }),
            Json::Array(items) => items.iter().any(|item| uses(item, id)),
            // Object keys name every declaration; only operands are uses.
            Json::Object(fields) => fields.values().any(|field| uses(field, id)),
            _ => false,
        }
    }
    for (id, reason) in unsupported {
        if circuits.iter().any(|circuit| uses(circuit, id)) {
            return Err(format!("ラベル {} を使う回路があるが、{reason} に未対応", names(id)));
        }
    }
    Ok(())
}

fn device_aliases(
    db: &Database,
    declarations: &Shapes,
    unsupported: &mut Vec<Unsupported>,
) -> Result<DeviceAliases> {
    let columns = db.query("PRAGMA table_info(DeviceAssignTbl)")?;
    if ![
        "LabelID",
        "RowID",
        "RelatedLabelID",
        "RelatedRowID",
        "MELSECDevice",
        "UseBit",
    ]
    .iter()
    .all(|name| columns.iter().any(|row| row[1].text() == Some(*name)))
    {
        return Ok(DeviceAliases::new());
    }
    let mut candidates: BTreeMap<String, Option<(String, u32)>> = BTreeMap::new();
    let manual = if columns.iter().any(|row| row[1].text() == Some("ManualSet")) {
        "a.ManualSet"
    } else {
        "0"
    };
    for row in db.query(&format!(
        "SELECT a.LabelID,a.RowID,a.MELSECDevice,a.UseBit,{manual}
        FROM DeviceAssignTbl a JOIN LabelTbl scope ON a.LabelID=scope.LabelID
        WHERE scope.LabelTypeID=5122 AND a.RowID>0
          AND a.LabelID=a.RelatedLabelID AND a.RowID=a.RelatedRowID",
    ))? {
        let key = label_key(&row)?;
        let Some((kind, dims)) = declarations.get(&key) else {
            continue;
        };
        let written = row[2].text().unwrap_or_default().to_ascii_uppercase();
        let assignment = crate::device::parse(&written)
            .filter(|device| {
                row[3].integer() == Some(0)
                    && (dims.is_empty() || row[4].integer() == Some(1))
                    && gx3sim_ir::valid_dimensions_device_alias(device.area, *kind, dims, device.address)
            })
            .map(|device| (device.area.to_owned(), device.address));
        // The trial would otherwise keep such an array apart from its devices.
        if assignment.is_none() && !dims.is_empty() && row[4].integer() == Some(1) && !written.is_empty() {
            unsupported.push((key.clone(), format!("配列ラベルのデバイス割付 {written}")));
        }
        candidates
            .entry(key)
            .and_modify(|previous| {
                if *previous != assignment {
                    *previous = None;
                }
            })
            .or_insert(assignment);
    }
    Ok(candidates
        .into_iter()
        .filter_map(|(key, device)| device.map(|v| (key, v)))
        .collect())
}

// A member of a global structure can have a direct device assignment even
// though its FBD operand names the instance and member rather than the device.
fn real_member_aliases(db: &Database, declarations: &Shapes) -> Result<DeviceAliases> {
    let mut candidates = BTreeMap::<String, Option<(String, u32)>>::new();
    for row in db.query(
        "SELECT a.LabelID,a.RowID,a.RelatedLabelID,a.RelatedRowID,a.MELSECDevice,a.UseBit
         FROM DeviceAssignTbl a JOIN LabelTbl scope ON a.LabelID=scope.LabelID
         JOIN InstanceLayerTbl child ON child.InstanceID=a.InstanceID
         JOIN InstanceLayerTbl parent ON child.ParentInstanceID=parent.InstanceID
         WHERE scope.LabelTypeID=5122 AND a.RowID>0 AND a.RelatedRowID>0
           AND parent.ParentInstanceID=-1
           AND parent.LabelID=a.LabelID AND parent.RowID=a.RowID
           AND child.LabelID=a.RelatedLabelID AND child.RowID=a.RelatedRowID",
    )? {
        let owner = label_key(&row)?;
        let member = label_key(&row[2..])?;
        if !declarations.get(&member).is_some_and(|(kind, dimensions)| {
            *kind == Some(6) && dimensions.is_empty()
        }) || !declarations.get(&owner).is_some_and(|(kind, dimensions)| {
            *kind == Some(99) && dimensions.is_empty()
        }) {
            continue;
        }
        let name = row[4].text().unwrap_or_default().to_ascii_uppercase();
        let assignment = crate::device::parse(&name)
            .filter(|device| {
                row[5].integer() == Some(0) && device.area == "D" && device.address < u32::MAX
            })
            .map(|device| (device.area.to_owned(), device.address));
        let key = format!("I{{b=l{{id={owner}}}:m=pl{{id={member}}}}}");
        candidates
            .entry(key)
            .and_modify(|previous| {
                if *previous != assignment {
                    *previous = None;
                }
            })
            .or_insert(assignment);
    }
    Ok(candidates.into_iter().filter_map(|(key, value)| value.map(|device| (key, device))).collect())
}

pub(crate) fn labels(archive: &Archive) -> Result<Labels> {
    let mut declarations = Shapes::new();
    let mut fb_tables = BTreeSet::new();
    let mut member_locations = Vec::new();
    let mut member_at = Vec::new();
    let mut aliases = DeviceAliases::new();
    let mut constants = Vec::new();
    let mut retained = Vec::new();
    let mut unsupported = Vec::new();
    if archive.names().any(|name| name == "LabelData.db") {
        let db = Database::member(archive, "LabelData.db")?;
        let tables = db.query("SELECT lower(name) FROM sqlite_master WHERE type='table'")?;
        let has = |name| tables.iter().any(|row| row[0].text() == Some(name));
        if has("labeltbl") {
            for row in db.query("SELECT LabelID FROM LabelTbl WHERE LabelTypeID=5126")? {
                fb_tables.insert(id_part(&row[0])?);
            }
        }
        for row in db.query(
            "SELECT LabelID,RowID,ColumnIntValue FROM ColumnDataTbl
            WHERE ColumnID=3 AND (RowID>0 OR RowID=-1)",
        )? {
            if declarations
                .insert(label_key(&row)?, (row[2].integer(), Vec::new()))
                .is_some()
            {
                return Err("LabelData.db で宣言のキーが重複".into());
            }
        }
        if has("arrayinfotbl") {
            for row in db.query(
                "SELECT LabelID,RowID,StartNo,ArrayCount FROM ArrayInfoTbl
                ORDER BY LabelID,RowID,ArrayNo",
            )? {
                if let Some((_, dimensions)) = declarations.get_mut(&label_key(&row)?) {
                    dimensions.push((
                        row[2].integer().ok_or("配列の開始添字が不正")?,
                        row[3].integer().ok_or("配列の要素数が不正")?,
                    ));
                }
            }
        }
        constants = label_constants(&db, &declarations, &mut unsupported)?;
        retained = retained_labels(&db)?;
        if has("labeltbl") && has("deviceassigntbl") {
            aliases = device_aliases(&db, &declarations, &mut unsupported)?;
            if has("instancelayertbl") {
                let columns = db.query("PRAGMA table_info(DeviceAssignTbl)")?;
                if ["InstanceID", "RelatedLabelID", "RelatedRowID", "UseBit", "MELSECDevice"]
                    .iter().all(|name| columns.iter().any(|row| row[1].text() == Some(*name)))
                {
                    aliases.extend(real_member_aliases(&db, &declarations)?);
                }
            }
        }
        if has("instancelayertbl") && has("deviceassigntbl") {
            let columns = db.query("PRAGMA table_info(DeviceAssignTbl)")?;
            let has_columns = [
                "InstanceID",
                "MELSECDevice",
                "BaseRegisterNo",
                "BaseRegisterOffset",
                "UseBit",
            ]
            .iter()
            .all(|name| columns.iter().any(|row| row[1].text() == Some(*name)));
            if has_columns {
                let mut by_member = BTreeMap::<_, BTreeSet<_>>::new();
                let mut by_location = BTreeMap::<_, BTreeSet<_>>::new();
                for row in db.query(
                    "SELECT parent.LabelID,parent.RowID,child.LabelID,child.RowID,
                    address.BaseRegisterNo,address.BaseRegisterOffset
                    FROM InstanceLayerTbl child
                    JOIN InstanceLayerTbl parent ON child.ParentInstanceID=parent.InstanceID
                    JOIN DeviceAssignTbl address ON child.InstanceID=address.InstanceID
                    WHERE parent.ParentInstanceID=-1 AND address.UseBit=0
                    AND (address.MELSECDevice LIKE 'LV:%' OR address.MELSECDevice LIKE 'LLV:%')",
                )? {
                    if !fb_tables.contains(&id_part(&row[2])?) {
                        continue;
                    }
                    let Some((register, offset)) = row[4].integer().zip(row[5].integer()) else {
                        continue;
                    };
                    let instance = label_key(&row)?;
                    let member = label_key(&row[2..])?;
                    by_member
                        .entry((instance.clone(), member.clone()))
                        .or_default()
                        .insert((register, offset));
                    by_location
                        .entry((instance, register, offset))
                        .or_default()
                        .insert(member);
                }
                for ((instance, member), locations) in by_member {
                    if locations.len() == 1 {
                        let (register, offset) = locations.into_iter().next().unwrap();
                        member_locations.push((instance, member, register, offset));
                    }
                }
                for ((instance, register, offset), members) in by_location {
                    if members.len() == 1 {
                        member_at.push((
                            instance,
                            register,
                            offset,
                            members.into_iter().next().unwrap(),
                        ));
                    }
                }
            }
        }
    }
    Ok(Labels {
        shapes: json!({ "declarations": declarations, "fb_tables": fb_tables,
        "member_locations": member_locations, "member_at": member_at }),
        aliases,
        constants,
        retained,
        unsupported,
    })
}

pub(crate) fn fbd_aggregates(archive: &Archive) -> Result<Json> {
    type Fields = (Option<i64>, Vec<(i64, i64)>, Option<String>);
    let mut declarations: BTreeMap<String, Fields> = BTreeMap::new();
    let mut structures = BTreeMap::<String, Vec<i64>>::new();
    if archive
        .names()
        .any(|name| name.eq_ignore_ascii_case("LabelData.db"))
    {
        let db = Database::member(archive, "LabelData.db")?;
        for row in db.query(
            "SELECT c.LabelID,c.RowID,c.ColumnIntValue,t.LabelTypeID
             FROM ColumnDataTbl c LEFT JOIN LabelTbl t ON t.LabelID=c.LabelID
             WHERE c.ColumnID=3 ORDER BY c.LabelID,c.RowID",
        )? {
            let key = label_key(&row)?;
            let number = row[1].integer().ok_or("構造体のラベル行IDが不正")?;
            if row[3].integer() == Some(5123) && number > 0 {
                structures
                    .entry(id_part(&row[0])?)
                    .or_default()
                    .push(number);
            }
            if declarations
                .insert(key.clone(), (row[2].integer(), vec![], None))
                .is_some()
            {
                return Err(format!("{key}: FBD宣言が重複"));
            }
        }
        if !db.query("PRAGMA table_info(ArrayInfoTbl)")?.is_empty() {
            for row in db.query(
                "SELECT LabelID,RowID,StartNo,ArrayCount FROM ArrayInfoTbl ORDER BY LabelID,RowID,ArrayNo",
            )? {
                if let Some((_, dimensions, _)) = declarations.get_mut(&label_key(&row)?) {
                    dimensions.push((
                        row[2].integer().ok_or("配列の開始添字が不正")?,
                        row[3].integer().ok_or("配列の要素数が不正")?,
                    ));
                }
            }
        }
        if !db.query("PRAGMA table_info(RowRelationTbl)")?.is_empty() {
            let mut relations = BTreeMap::<_, BTreeSet<_>>::new();
            for row in db.query(
                "SELECT r.LabelID,r.RowID,r.RelatedLabelID FROM RowRelationTbl r
                 JOIN LabelTbl t ON t.LabelID=r.RelatedLabelID WHERE t.LabelTypeID=5123",
            )? {
                relations
                    .entry(label_key(&row)?)
                    .or_default()
                    .insert(id_part(&row[2])?);
            }
            for (key, targets) in relations {
                if let Some((Some(99), _, structure)) = declarations.get_mut(&key) {
                    if targets.len() == 1 {
                        *structure = targets.into_iter().next();
                    }
                }
            }
        }
    }
    Ok(json!({"declarations": declarations, "structures": structures}))
}

pub(crate) fn fbd_classes(archive: &Archive) -> Result<BTreeMap<String, Vec<(i64, String)>>> {
    let mut classes: BTreeMap<String, Vec<(i64, String)>> = BTreeMap::new();
    if !archive
        .names()
        .any(|name| name.eq_ignore_ascii_case("LabelData.db"))
    {
        return Ok(classes);
    }
    let db = Database::member(archive, "LabelData.db")?;
    for row in db.query(
        "SELECT r.LabelID,r.RowID,c.ColumnStrValue FROM RowTbl r
         LEFT JOIN ColumnDataTbl c ON c.LabelID=r.LabelID AND c.RowID=r.RowID AND c.ColumnID=1
         ORDER BY r.LabelID,r.RowID",
    )? {
        let class = row[2].text().unwrap_or_default().to_owned();
        classes
            .entry(id_part(&row[0])?)
            .or_default()
            .push((row[1].integer().ok_or("FBD宣言の行番号が不正")?, class));
    }
    Ok(classes)
}

#[cfg(test)]
mod special_device_tests {
    use super::*;

    /// samples/label-device-alias.gx3 with ALIASW moved from D200 to `device` (four letters).
    fn alias(device: &str, kind: i64) -> Option<(String, u32)> {
        let utf16 = |text: &str| text.encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<_>>();
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/label-device-alias.gx3");
        let mut data = Archive::open(&path).unwrap().read("LabelData.db").unwrap();
        let (from, to) = (utf16("D200"), utf16(device));
        assert_eq!(from.len(), to.len());
        let found: Vec<_> = (0..data.len() - from.len()).filter(|&at| data[at..].starts_with(&from)).collect();
        assert!(!found.is_empty());
        for at in found {
            data[at..at + to.len()].copy_from_slice(&to);
        }
        let db = Database::open(data, "LabelData.db").unwrap();
        let key = "_lid/669554587792821562/6";
        let declarations = Shapes::from([(key.to_owned(), (Some(kind), Vec::new()))]);
        device_aliases(&db, &declarations, &mut Vec::new()).unwrap().remove(key)
    }

    #[test]
    fn labels_keep_their_special_device_assignments() {
        assert_eq!(alias("D200", 4), Some(("D".into(), 200)));
        assert_eq!(alias("SM52", 1), Some(("SM".into(), 52)));
        assert_eq!(alias("SD20", 4), Some(("SD".into(), 20)));
        assert_eq!(alias("SM52", 4), None);
    }
}

#[cfg(test)]
mod tests {
    use super::constant_value;

    #[test]
    fn a_real_constant_label_out_of_range_is_not_read_as_zero() {
        for text in ["1.5", "REAL#1.5", "E1.5", "0.0", "-0.0", "1.18E-38"] {
            assert!(constant_value(Some(6), text).is_some(), "{text}");
        }
        for text in ["1.0E-99", "1.0E-999", "REAL#1.0E-999", "3.4028236E+38", "1.0E999"] {
            assert_eq!(constant_value(Some(6), text), None, "{text}");
        }
        assert_eq!(constant_value(Some(7), "1.0E-99").as_deref(), Some("1.0E-99"));
    }
}
