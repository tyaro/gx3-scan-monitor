//! Read GX Works3 instruction declarations and MIL templates. The template
//! dialect is preserved as text for comparison with compiled project MIL.
use crate::database::{Database, Value as Sql};
use crate::Result;
use serde_json::{json, Map, Value};
use std::path::Path;

/// Find all shaped records of one exact library name, including CPU-specific
/// variants. CPU and language identifiers use the database's own numbering.
pub fn inspect(path: &Path, name: &str) -> Result<Value> {
    let title = path.display().to_string();
    let bytes = std::fs::read(path).map_err(|error| format!("{title}: {error}"))?;
    let db = Database::open(bytes, &title)?;
    let columns = db.query("PRAGMA table_info(MilCodeTable)")?;
    let has_rm2 = columns
        .iter()
        .any(|column| column[1].text() == Some("HeaderMilCode_RM2"));
    let lookup = |spelling: &str| {
        named_rows(
            &db,
            "InstructionTable",
            &[
                "Id",
                "InstructionName",
                "PouKindId",
                "ReturnValueTypeId",
                "OperandCount",
                "IsOverloadFlag",
                "IsUnconditionFunction",
                "IsOrFunction",
                "IsMacro",
                "IsPublic",
                "InstructionClassId",
                "DetailClassId",
                "CircuitSign",
                "IsENENO",
                "FlagForOptimizeLevel2",
            ],
            "WHERE InstructionName=? COLLATE NOCASE ORDER BY Id",
            &[Sql::Text(spelling.into())],
        )
    };
    let mut instructions = lookup(name)?;
    if instructions.is_empty() && name.contains('.') {
        instructions = lookup(&name.replace('.', "_"))?;
    }
    let mut template_fields = vec![
        "DataTypeId",
        "ReturnDataType",
        "HeaderMilCode",
        "RepeatMilCode",
        "FooterMilCode",
        "WordTemporaryCount",
        "BitTemporaryCount",
        "IsVariableArgument",
        "OptimizeCode",
    ];
    if has_rm2 {
        template_fields.extend([
            "HeaderMilCode_RM2",
            "RepeatMilCode_RM2",
            "FooterMilCode_RM2",
        ]);
    }
    let mut types = std::collections::BTreeMap::new();
    for row in db.query("SELECT Id,GenericDataTypeTable FROM GenericDataTypeTable ORDER BY Id")? {
        let id = row[0].integer().ok_or("型IDが整数ではありません")?;
        let label = row[1].text().ok_or("型名がTEXTではありません")?;
        types.insert(id, label.to_owned());
    }
    const FIELDS: &[&str] = &[
        "ArgumentNo",
        "LabelName",
        "ClassId",
        "DataTypeId",
        "IsArray",
        "StringLength",
        "StructureName",
        "InitialValue",
        "IsTemporaryVariablePermission",
        "IsInherited",
        "IsUseTempVarOutput",
        "ArrayInfo",
    ];
    for instruction in &mut instructions {
        let id = instruction["Id"]
            .as_i64()
            .ok_or("命令IDが整数ではありません")?;
        let params = [Sql::Integer(id)];
        let arguments = named_rows(
            &db,
            "ArgumentTable",
            FIELDS,
            "WHERE InstructionId=? ORDER BY ArgumentNo,Id",
            &params,
        )?;
        let templates = named_rows(
            &db,
            "MilCodeTable",
            &template_fields,
            "WHERE InstructionId=? ORDER BY DataTypeId,ReturnDataType,rowid",
            &params,
        )?;
        let ids = |sql| -> Result<Vec<i64>> {
            db.query_params(sql, &params)?
                .into_iter()
                .map(|r| {
                    r[0].integer()
                        .ok_or_else(|| "CPUまたは言語のIDが整数ではありません".into())
                })
                .collect()
        };
        let used_types = std::iter::once(&instruction["ReturnValueTypeId"])
            .chain(arguments.iter().map(|a| &a["DataTypeId"]))
            .chain(
                templates
                    .iter()
                    .flat_map(|t| [&t["DataTypeId"], &t["ReturnDataType"]]),
            );
        let type_names: std::collections::BTreeMap<_, _> = used_types
            .filter_map(|id| id.as_i64())
            .filter_map(|id| types.get(&id).map(|name| (id, name)))
            .collect();
        instruction.insert("Arguments".into(), json!(arguments));
        instruction.insert("MilTemplates".into(), json!(templates));
        instruction.insert(
            "CpuIds".into(),
            json!(ids(
                "SELECT DISTINCT CpuId FROM CpuTable WHERE InstructionId=? ORDER BY CpuId"
            )?),
        );
        instruction.insert("LanguageIds".into(), json!(ids(
            "SELECT DISTINCT LanguageId FROM ProgramKindTable WHERE InstructionId=? ORDER BY LanguageId"
        )?));
        instruction.insert("TypeNames".into(), json!(type_names));
    }
    Ok(json!({ "database": title, "name": name, "matches": instructions }))
}

fn named_rows(
    db: &Database,
    table: &str,
    columns: &[&str],
    select: &str,
    params: &[Sql],
) -> Result<Vec<Map<String, Value>>> {
    // SQL identifiers and predicates are supplied exclusively by this module.
    // The instruction name and IDs are bound parameters.
    let sql = format!("SELECT {} FROM {table} {select}", columns.join(","));
    db.query_params(&sql, params)?
        .into_iter()
        .map(|row| {
            columns
                .iter()
                .zip(row)
                .map(|(key, cell)| {
                    let value = match cell {
                        Sql::Null => Value::Null,
                        Sql::Integer(n) => json!(n),
                        Sql::Real(n) if n.is_finite() => json!(n),
                        Sql::Text(s) => Value::String(s),
                        _ => return Err(format!("{table}.{key} の値形式は未対応")),
                    };
                    Ok(((*key).into(), value))
                })
                .collect()
        })
        .collect()
}
