//! Read-only inventory of settings and named data in the saved project.
use crate::{
    archive::Archive, database::Database, initial, network, project, settings, symbols::Symbols,
    tree::Tree, unit_parameters,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn section(rows: Result<Vec<Value>, String>) -> Value {
    match rows {
        Ok(rows) => json!({ "rows": rows }),
        Err(diagnostic) => json!({ "rows": [], "diagnostic": diagnostic }),
    }
}

pub const SECTIONS: &[&str] = &[
    "summary", "hardware", "unit_parameters", "timers", "latch", "execution", "network", "pous", "labels", "tree", "members",
];

pub fn read_section(archive: &Archive, companion: Result<Option<&Tree>, &str>, name: &str) -> Value {
    section(match name {
        "summary" => Ok(vec![json!({
            "archive_type": archive.archive_type, "unit": archive.unit, "unit_id": archive.unit_id,
            "sha256": archive.sha256(), "member_count": archive.members().len(),
            "tree_sha256": companion.ok().flatten().map(|tree| &tree.sha256),
        })]),
        "hardware" => settings::hardware(archive).map(|hardware| {
            let mut rows = vec![
                json!({ "model": hardware.cpu_model, "control_system": hardware.control_system }),
            ];
            rows.extend(hardware.units.into_iter().map(
                |(head, model)| json!({ "model": model, "head_io": format!("{:04X}", head << 4) }),
            ));
            rows
        }),
        "unit_parameters" => Ok(unit_parameters::rows(archive)),
        "timers" => archive.read("CPU.PRM").and_then(|data| {
            let limits = settings::timer_limits(&data)?;
            Ok(if limits.is_null() {
                vec![]
            } else {
                vec![limits]
            })
        }),
        "latch" => initial::configured_latch_ranges(archive).map(|ranges| {
            ranges.into_iter().map(|range| json!({
                "area": range.area, "start": range.start, "points": range.end - u64::from(range.start),
            })).collect()
        }),
        "execution" => project::parameters::settings(archive).map(|programs| {
            programs
                .into_iter()
                .enumerate()
                .map(|(index, (name, code))| {
                    let mode = match code {
                        0 => Some("standby"),
                        1 => Some("scan"),
                        2 => Some("initial"),
                        4 => Some("fixed_scan"),
                        5 => Some("event"),
                        _ => None,
                    };
                    json!({ "order": index + 1, "name": name, "mode": mode, "code": code })
                })
                .collect()
        }),
        "network" => network::modules(archive)
            .map(|modules| modules.into_iter().map(|module| json!(module)).collect()),
        "pous" => Symbols::open(archive).map(|symbols| {
            symbols.pous().map(|(id, pou)| json!({
            "id": id, "name": pou.name, "kind": format!("{:?}", pou.kind), "table": pou.table,
        })).collect()
        }),
        "labels" => Symbols::open(archive).map(|symbols| label_rows(archive, &symbols)),
        "tree" => companion.map_err(str::to_owned).map(|tree| {
        let Some(tree) = tree else { return vec![]; };
        // GX3 object IDs use all 64 bits. Keep the exact digits in JavaScript clients.
        let identifiers = |ids: &[u64]| ids.iter().map(u64::to_string).collect::<Vec<_>>();
        tree.programs.iter().map(|(name, ids)| json!({
            "name": name, "app_version": tree.app_version, "file_id": tree.file_ids.get(name).map(u64::to_string),
            "folder": tree.execution_folders.get(name), "unresolved_order": tree.unresolved_order.contains(name),
            "blocks": ids.iter().map(|id| tree.blocks.get(id).map_or_else(
                || json!({ "id": id.to_string() }),
                |block| json!({ "id": id.to_string(), "language": block.language, "body_ids": identifiers(&block.body_ids),
                    "inline_body_ids": identifiers(&block.inline_body_ids), "zoom_body_ids": identifiers(&block.zoom_body_ids),
                    "unresolved_body_order": block.unresolved_body_order })
            )).collect::<Vec<_>>(),
        })).collect()
        }),
        "members" => Ok(archive.members().iter().map(|member| json!({
        "name": member.name, "size": member.size, "crc32": format!("{:08X}", member.crc32),
        "directory": member.is_dir, "index": member.index,
        })).collect()),
        _ => Err("指定した原本情報を取得できません".into()),
    })
}

fn label_rows(archive: &Archive, symbols: &Symbols) -> Vec<Value> {
    let label_settings = settings::labels(archive);
    let aliases = label_settings.as_ref().ok().map(|labels| &labels.aliases);
    let saved = initial::label_initial(archive).ok();
    let initial_values: BTreeMap<_, _> = saved
        .as_ref()
        .and_then(|values| values["declarations"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|row| Some(((row[0][0].as_str()?, row[0][1].as_i64()?), row[1].as_str()?)))
        .collect();
    symbols.declarations().map(|(id, row)| {
        let scope = if symbols.global(&row.table) { "global" }
            else if symbols.structure(&row.table) { "structure" }
            else if symbols.program_local(&row.table) { "program" }
            else { "pou" };
        let assigned = aliases.and_then(|aliases| aliases.get(id));
        json!({ "name": row.name, "scope": scope, "class": row.class, "data_type": row.type_name,
            "type_id": row.type_id, "target_table": row.target_table, "dimensions": symbols.array_dimensions(id), "array": row.array,
            "device_area": assigned.map(|(area, _)| area), "device_address": assigned.map(|(_, address)| address),
            "initial": initial_values.get(&(row.table.as_str(), row.row)), "id": id })
    }).collect()
}

pub fn assignment_data(archive: &Archive) -> Result<Option<Vec<u8>>, String> {
    archive.names()
        .find(|name| name.eq_ignore_ascii_case("LabelData.db"))
        .map(|name| archive.read(name))
        .transpose()
}

pub fn assignment_page(
    data: Option<&[u8]>,
    filter: &str,
    offset: usize,
    page_size: usize,
) -> Result<(Vec<Value>, usize), String> {
    let Some(data) = data else { return Ok((vec![], 0)); };
    let db = Database::open(data.to_vec(), "LabelData.db")?;
    if db.query("PRAGMA table_info(DeviceAssignTbl)")?.is_empty() {
        return Ok((vec![], 0));
    }
    use crate::database::Value as SqlValue;
    const FROM: &str = "FROM DeviceAssignTbl a
         LEFT JOIN ColumnDataTbl n ON n.LabelID=a.RelatedLabelID AND n.RowID=a.RelatedRowID AND n.ColumnID=2
         WHERE a.MELSECDevice<>''";
    // instr treats %, _ and quotes literally. Bind the user input as data.
    const FILTER: &str = "AND (instr(lower(a.MELSECDevice),?1)>0 OR instr(lower(n.ColumnStrValue),?1)>0
        OR instr(lower(CAST(a.LabelID AS TEXT)),?1)>0 OR instr(lower(CAST(a.RelatedLabelID AS TEXT)),?1)>0
        OR instr(CAST(a.RowID AS TEXT),?1)>0 OR instr(CAST(a.RelatedRowID AS TEXT),?1)>0
        OR instr(CAST(a.UseBit AS TEXT),?1)>0 OR instr(lower(CAST(a.InitialValue AS TEXT)),?1)>0)";
    // SQLite's lower() folds only ASCII. Use it for ASCII filters, and fold
    // every other filter in Rust so that it matches like the other sections.
    let sql_filter = !filter.is_empty() && filter.is_ascii();
    let (predicate, mut params) = if sql_filter {
        (FILTER, vec![SqlValue::Text(filter.to_owned())])
    } else {
        ("", vec![])
    };
    const COLUMNS: &str = "SELECT CAST(a.LabelID AS TEXT), a.RowID, CAST(a.RelatedLabelID AS TEXT), a.RelatedRowID,
                a.MELSECDevice, a.UseBit, n.ColumnStrValue, CAST(a.InitialValue AS TEXT)";
    const ORDER: &str = "ORDER BY a.LabelID,a.RowID,a.RelatedLabelID,a.RelatedRowID";
    let to_json = |row: &[SqlValue]| json!({
        "table": row[0].text(), "row": row[1].integer(), "member_table": row[2].text(),
        "member_row": row[3].integer(), "device": row[4].text(), "use_bit": row[5].integer(),
        "name": row[6].text(), "initial": row[7].text(),
    });
    if !filter.is_empty() && !sql_filter {
        let filter = filter.to_lowercase();
        let matched: Vec<Value> = db.query(&format!("{COLUMNS} {FROM} {ORDER}"))?
            .iter()
            .filter(|row| assignment_matches(row, &filter))
            .map(|row| to_json(row))
            .collect();
        let total = matched.len();
        return Ok((matched.into_iter().skip(offset).take(page_size).collect(), total));
    }
    let total = db.query_params(&format!("SELECT COUNT(*) {FROM} {predicate}"), &params)?
        .first().and_then(|row| row[0].integer()).and_then(|n| usize::try_from(n).ok())
        .ok_or("ラベル割付の件数を読み取れません")?;
    if offset >= total {
        return Ok((vec![], total));
    }
    params.push(SqlValue::Integer(i64::try_from(page_size).map_err(|_| "表示件数が大きすぎます")?));
    params.push(SqlValue::Integer(i64::try_from(offset).map_err(|_| "表示位置が大きすぎます")?));
    let rows = db.query_params(&format!("{COLUMNS} {FROM} {predicate} {ORDER} LIMIT ? OFFSET ?"), &params)?;
    Ok((rows.iter().map(|row| to_json(row)).collect(), total))
}

/// Match the same columns as the SQL filter, with Unicode case folding.
fn assignment_matches(row: &[crate::database::Value], filter: &str) -> bool {
    let text = |index: usize| match (row[index].text(), row[index].integer()) {
        (Some(text), _) => text.to_lowercase(),
        (None, Some(number)) => number.to_string(),
        _ => String::new(),
    };
    (0..8).any(|index| text(index).contains(filter))
}

#[cfg(test)]
mod tests {
    use super::assignment_matches;
    use crate::database::Value;

    #[test]
    fn non_ascii_assignment_filter_folds_like_other_sections() {
        let row = [
            Value::Text("12".into()), Value::Integer(3), Value::Text("45".into()), Value::Integer(6),
            Value::Text("D100".into()), Value::Integer(0), Value::Text("ＡＢＣ運転État".into()), Value::Null,
        ];
        assert!(assignment_matches(&row, &"ＡＢＣ運転".to_lowercase()));
        assert!(assignment_matches(&row, &"ÉTAT".to_lowercase()));
        assert!(!assignment_matches(&row, &"停止".to_lowercase()));
    }
}
