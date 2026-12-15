//! Read the saved settings of each unit and compare them with the saved defaults.
//!
//! A unit keeps its settings in a SQLite member named by a decimal object ID.
//! Only rows that record a default are settings a user can compare. The names
//! (`BasePrm4`) have no description in the project, so the saved assignment
//! (`G500`: buffer memory address) is returned as is for looking up the manual.
use crate::{archive::Archive, database::Database, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;

const COLUMNS: [&str; 6] = [
    "Label", "DataArrayIndexX", "DataArrayIndexY", "Data", "DataDefault", "Assign",
];

/// Changed settings come first, then the order of head I/O and of the saved rows.
pub(crate) fn rows(archive: &Archive) -> Vec<Value> {
    let mut rows = Vec::new();
    for name in archive.names().filter(|name| is_unit_member(name)) {
        match archive.read(name).and_then(|data| unit(data, name)) {
            Ok(unit) => rows.extend(unit),
            // Keep the other units, and show which one could not be read.
            Err(problem) => rows.push((true, u32::MAX, json!({ "source": name, "problem": problem }))),
        }
    }
    rows.sort_by_key(|(first, head, _)| (!first, *head));
    rows.into_iter().map(|(_, _, row)| row).collect()
}

fn is_unit_member(name: &str) -> bool {
    name.rsplit(['/', '\\']).next()
        .and_then(|file| file.strip_suffix(".db"))
        .is_some_and(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()))
}

fn unit(data: Vec<u8>, name: &str) -> Result<Vec<(bool, u32, Value)>> {
    let db = Database::open(data, name)?;
    let tables: Vec<String> = db
        .query("SELECT name FROM sqlite_master WHERE type='table' ORDER BY rowid")?
        .iter()
        .filter_map(|row| row[0].text().map(str::to_owned))
        .collect();
    if !tables.iter().any(|table| table == "DeviceInfo") {
        return Err("ユニット設定の形式を確認できません（DeviceInfo がありません）".into());
    }
    let device: BTreeMap<String, String> = db
        .query("SELECT Label,Data FROM DeviceInfo")?
        .iter()
        .filter_map(|row| Some((row[0].text()?.to_owned(), row[1].text()?.to_owned())))
        .collect();
    let model = device.get("DeviceModel").filter(|model| !model.is_empty())
        .ok_or("ユニット設定の型式を読み取れません")?;
    let head = device.get("_HeadIO").and_then(|head| head.parse::<u32>().ok())
        .ok_or("ユニット設定の先頭I/Oを読み取れません")?;
    let mut rows = Vec::new();
    // The accepted values only supplement the settings. Report them separately
    // when they cannot be read, and keep the values and defaults.
    let ranges = if tables.iter().any(|table| table == "_RangeData") {
        ranges(&db).unwrap_or_else(|problem| {
            rows.push((true, head, json!({
                "model": model, "head_io": format!("{head:04X}"), "source": name,
                "problem": format!("選べる値を読み取れません: {problem}"),
            })));
            Ranges::new()
        })
    } else {
        Ranges::new()
    };
    let notices = rows.len();

    for table in tables.iter().filter(|table| !matches!(table.as_str(), "DeviceInfo" | "ProfileTableInfo")) {
        let quoted = format!("\"{}\"", table.replace('"', "\"\""));
        let columns = db.query(&format!("PRAGMA table_info({quoted})"))?;
        if !COLUMNS.iter().all(|name| columns.iter().any(|column| column[1].text() == Some(name))) {
            continue;
        }
        for row in db.query(&format!(
            "SELECT Label,DataArrayIndexX,DataArrayIndexY,Data,DataDefault,Assign FROM {quoted}
            WHERE DataDefault<>'' ORDER BY rowid"
        ))? {
            let (Some(label), Some(x), Some(y)) = (row[0].text(), row[1].integer(), row[2].integer()) else {
                return Err(format!("ユニット設定 {table} の行を読み取れません"));
            };
            let changed = row[3].text() != row[4].text();
            rows.push((changed, head, json!({
                "model": model, "head_io": format!("{head:04X}"), "group": table, "name": label,
                "index": x, "sub_index": y, "address": row[5].text(), "value": row[3].text(),
                "default": row[4].text(), "changed": changed,
                "allowed": ranges.get(&(table.clone(), label.to_owned(), x)), "source": name,
            })));
        }
    }
    if rows.len() == notices {
        rows.push((false, head, json!({
            "model": model, "head_io": format!("{head:04X}"), "source": name,
            "problem": "既定値のある設定がありません",
        })));
    }
    Ok(rows)
}

type Ranges = BTreeMap<(String, String, i64), String>;

/// `0, 1, 10–15`: the values accepted for a setting. Y numbers the alternatives.
fn ranges(db: &Database) -> Result<Ranges> {
    let mut ranges = Ranges::new();
    for row in db.query(
        "SELECT PartLabel,Label,DataArrayIndexX,CAST(Min AS TEXT),CAST(Max AS TEXT) FROM _RangeData
        ORDER BY PartLabel,Label,DataArrayIndexX,DataArrayIndexY",
    )? {
        let (Some(part), Some(label), Some(x), Some(min), Some(max)) =
            (row[0].text(), row[1].text(), row[2].integer(), row[3].text(), row[4].text())
        else {
            return Err("ユニット設定の範囲を読み取れません".into());
        };
        let text = ranges.entry((part.to_owned(), label.to_owned(), x)).or_default();
        if !text.is_empty() {
            text.push_str(", ");
        }
        text.push_str(min);
        if min != max {
            text.push('–');
            text.push_str(max);
        }
    }
    Ok(ranges)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_changed_unit_settings_first_and_keeps_unreadable_units() {
        // Synthetic save: an analog output unit with one changed channel, an
        // input unit without changes, a numbered member of another form, and a
        // unit whose accepted values are saved in another form.
        let archive = Archive::from_bytes(
            include_bytes!("../tests/fixtures/unit-parameters.zip").to_vec(),
        ).unwrap();
        let rows = rows(&archive);
        let found: Vec<_> = rows.iter().map(|row| {
            (row["model"].as_str(), row["name"].as_str(), row["index"].as_i64(), row["changed"].as_bool())
        }).collect();
        assert_eq!(found, [
            (Some("TESTDA2"), Some("BasePrm4"), Some(2), Some(true)),
            (Some("TESTAD1"), None, None, None),
            (Some("TESTAD1"), Some("BasePrm3"), Some(1), Some(true)),
            (None, None, None, None),
            (Some("TESTX32"), Some("BasePrm1"), Some(1), Some(false)),
            (Some("TESTDA2"), Some("BasePrm4"), Some(1), Some(false)),
        ]);
        assert_eq!(rows[0], json!({
            "model": "TESTDA2", "head_io": "0030", "group": "BasicSetting", "name": "BasePrm4",
            "index": 2, "sub_index": 1, "address": "G700", "value": "0", "default": "1",
            "changed": true, "allowed": "0, 1, 10–15", "source": "1002.db",
        }));
        assert!(rows[1]["problem"].as_str().unwrap().contains("選べる値"));
        assert_eq!((&rows[2]["value"], &rows[2]["default"]), (&json!("2"), &json!("0")));
        assert_eq!(rows[2]["allowed"], Value::Null);
        assert_eq!(rows[3]["source"], "1003.db");
        assert!(rows[3]["problem"].as_str().unwrap().contains("DeviceInfo"));
        assert_eq!(rows[4]["allowed"], Value::Null);
    }

    #[test]
    fn only_decimal_database_names_are_unit_members() {
        assert!(is_unit_member("14134104480332380604.db"));
        assert!(is_unit_member("folder/12.db"));
        for name in ["LabelData.db", "0a1b_LDDB.db", ".db", "12.w3pa"] {
            assert!(!is_unit_member(name), "{name}");
        }
    }
}
