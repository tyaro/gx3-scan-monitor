//! Write local label tables and FB instance rows before any GX Works3 conversion.
use super::GeneratedPou;
use crate::{
    database::{Database, Value},
    plcopen::{Class, DeclType, Kind},
    Result,
};
use gx3sim_ir::plcopen::Type;
use std::collections::BTreeMap;

pub(super) fn scalar(ty: Type) -> i64 {
    match ty {
        Type::Bool => 1,
        Type::Word => 2,
        Type::Int => 4,
        Type::Dint => 5,
        Type::Real => 6,
    }
}

fn number(n: i64) -> Value {
    Value::Integer(n)
}
fn text(s: impl ToString) -> Value {
    Value::Text(s.to_string())
}

pub(super) fn write(
    target: Vec<u8>,
    seed: Vec<u8>,
    entries: &[GeneratedPou<'_>],
) -> Result<Vec<u8>> {
    let grow = entries
        .iter()
        .map(|entry| entry.source.pou.declarations.len() + 64)
        .sum::<usize>()
        * 2048;
    let db = Database::editable_skeleton(target, "LabelData.db", grow)?;
    let donor = Database::open(seed, "書式見本のLabelData.db")?;
    let fb_names = entries
        .iter()
        .filter(|entry| entry.source.pou.kind == Kind::Fb)
        .map(|entry| {
            (
                entry.source.pou.name.as_str(),
                (entry.source.name, entry.label),
            )
        })
        .collect::<BTreeMap<_, _>>();
    let mut instances = BTreeMap::new();
    for entry in entries {
        let pou = entry.source.pou;
        let original = text(entry.seed_label);
        let label = text(entry.label);
        let label_type = match pou.kind {
            Kind::Program => 5121,
            Kind::Fb => 5126,
            Kind::Function => 5125,
        };
        db.query_params(
            "INSERT INTO LabelTbl VALUES (?,?)",
            &[label.clone(), number(label_type)],
        )?;
        for (table, where_clause) in [
            ("RowTbl", " AND RowID<0"),
            ("ColumnDataTbl", " AND RowID<0"),
            ("ColumnPropertyTbl", ""),
        ] {
            let statement = format!("SELECT * FROM {table} WHERE LabelID=?{where_clause}");
            for mut row in donor.query_params(&statement, std::slice::from_ref(&original))? {
                if row.is_empty() {
                    return Err(format!("書式見本の {table} が不正です"));
                }
                row[0] = label.clone();
                let placeholders = vec!["?"; row.len()].join(",");
                db.query_params(
                    &format!("INSERT INTO {table} VALUES ({placeholders})"),
                    &row,
                )?;
            }
        }
        let mut row = 0;
        for decl in &pou.declarations {
            let (class, class_code) = match decl.class {
                Class::Input => ("VAR_INPUT", 7),
                Class::Output => ("VAR_OUTPUT", 9),
                Class::InOut => ("VAR_IN_OUT", 11),
                Class::Local => ("VAR", 4),
                Class::Result => continue,
                Class::Temp => {
                    return Err(format!(
                        "{}: VAR_TEMPは骨組み生成で未対応です",
                        entry.source.name
                    ))
                }
            };
            row += 1;
            let (type_name, code, variant) = match &decl.ty {
                DeclType::Scalar(ty) => ("", scalar(*ty), 1),
                DeclType::Array { element, lower, count } => {
                    db.query_params(
                        "INSERT INTO ArrayInfoTbl (LabelID,RowID,ArrayNo,StartNo,ArrayCount) VALUES (?,?,1,?,?)",
                        &[label.clone(), number(row), number(i64::from(*lower)), number(i64::from(*count))],
                    )?;
                    ("", scalar(*element), 1)
                }
                DeclType::Fb(fb) if pou.kind == Kind::Program && decl.class == Class::Local => {
                    let &(name, fb_label) = fb_names
                        .get(fb.as_str())
                        .ok_or_else(|| format!("{}: FB型がありません: {fb}", entry.source.name))?;
                    db.query_params(
                        "INSERT INTO RowRelationTbl VALUES (?,?,?,-1,-1)",
                        &[label.clone(), number(row), text(fb_label)],
                    )?;
                    for column in [5, 9, 14] {
                        write_column(&db, &label, row, column, "", 0)?;
                    }
                    instances.insert((entry.label, row), fb_label);
                    (name, 99, 3)
                }
                DeclType::Struct(_) => {
                    return Err(format!("{}: 構造体は骨組み生成で未対応です", entry.source.name))
                }
                DeclType::Fb(_) => {
                    return Err(format!(
                        "{}: プログラム内のローカルFB実体のみ対応しています",
                        entry.source.name
                    ))
                }
            };
            db.query_params(
                "INSERT INTO RowTbl VALUES (?,?,?,?,?,0,0)",
                &[
                    label.clone(),
                    number(row),
                    number(row),
                    number(variant),
                    text("0"),
                ],
            )?;
            // XML names resolve case-insensitively. Retain the spelling supplied in the XML.
            let name = entry
                .source
                .declaration_name(&decl.name)
                .unwrap_or(&decl.name);
            write_column(&db, &label, row, 1, class, class_code)?;
            write_column(&db, &label, row, 2, name, 0)?;
            write_column(&db, &label, row, 3, type_name, code)?;
        }
        if pou.kind == Kind::Function {
            let code = pou
                .declarations
                .iter()
                .find_map(|decl| match (decl.class, &decl.ty) {
                    (Class::Result, DeclType::Scalar(ty)) => Some(scalar(*ty)),
                    _ => None,
                })
                .unwrap_or(290);
            let name = db.query_params("UPDATE ColumnDataTbl SET ColumnStrValue=? WHERE LabelID=? AND RowID=-1 AND ColumnID=2 RETURNING RowID",
                &[text(entry.source.name), label.clone()])?;
            let ty = db.query_params("UPDATE ColumnDataTbl SET ColumnIntValue=? WHERE LabelID=? AND RowID=-1 AND ColumnID=3 RETURNING RowID",
                &[number(code), label])?;
            if name.len() != 1 || ty.len() != 1 {
                return Err("FUN戻り値の書式見本が不正です".into());
            }
        }
    }
    let max = db.query("SELECT COALESCE(MAX(InstanceID),0) FROM InstanceLayerTbl")?;
    let mut id = max[0][0].integer().ok_or("ローカル割付IDが不正です")?;
    for entry in entries {
        let label = text(entry.label);
        for row in select_rows(&db, &label)? {
            id = id
                .checked_add(1)
                .ok_or("ローカル割付IDの範囲を超えました")?;
            let root = id;
            db.query_params(
                "INSERT INTO InstanceLayerTbl VALUES (?,?,?,1,?,?,?,?,-1)",
                &[
                    number(root),
                    label.clone(),
                    number(row),
                    label.clone(),
                    number(row),
                    label.clone(),
                    number(row),
                ],
            )?;
            if let Some(fb_label) = instances.get(&(entry.label, row)) {
                let fb = text(fb_label);
                for child in select_rows(&db, &fb)? {
                    id = id
                        .checked_add(1)
                        .ok_or("ローカル割付IDの範囲を超えました")?;
                    db.query_params(
                        "INSERT INTO InstanceLayerTbl VALUES (?,?,?,2,?,?,?,?,?)",
                        &[
                            number(id),
                            label.clone(),
                            number(row),
                            label.clone(),
                            number(row),
                            fb.clone(),
                            number(child),
                            number(root),
                        ],
                    )?;
                }
            }
        }
    }
    db.edited_bytes()
}

fn select_rows(db: &Database, label: &Value) -> Result<Vec<i64>> {
    db.query_params(
        "SELECT RowID FROM RowTbl WHERE LabelID=? ORDER BY RowNo, RowID",
        std::slice::from_ref(label),
    )?
    .iter()
    .map(|row| {
        row[0]
            .integer()
            .ok_or("ローカルラベル行IDが不正です".into())
    })
    .collect()
}

fn write_column(
    db: &Database,
    label: &Value,
    row: i64,
    column: i64,
    value: &str,
    code: i64,
) -> Result<()> {
    db.query_params(
        "INSERT INTO ColumnDataTbl VALUES (?,?,?,?,?)",
        &[
            label.clone(),
            number(row),
            number(column),
            text(value),
            number(code),
        ],
    )?;
    Ok(())
}
