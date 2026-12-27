//! Read GX Works3 instruction declarations and MIL templates. The template
//! dialect is preserved as text for comparison with compiled project MIL.
use crate::database::{Database, Value as Sql};
use crate::Result;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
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

/// An instruction, function or FB that a CPU may use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The name in the ladder for an instruction (`D+_U`), otherwise the name.
    pub name: String,
    /// The names of its variants, which ST uses (`DPLUS_U`), each with the
    /// CPUs that have the variant.
    pub library_names: BTreeMap<String, BTreeSet<i64>>,
    pub fb: bool,
}

/// Every name of the library, merged over its variants, in order of name.
/// The standard library also has internal variants, which are left out.
pub fn entries(path: &Path, standard: bool) -> Result<Vec<Entry>> {
    let title = path.display().to_string();
    let bytes = std::fs::read(path).map_err(|error| format!("{title}: {error}"))?;
    let db = Database::open(bytes, &title)?;
    let shape = |what: &str| format!("{title}: {what}の形式は未対応です");
    let mut cpus = BTreeMap::<i64, Vec<i64>>::new();
    for row in db.query("SELECT InstructionId,CpuId FROM CpuTable")? {
        let (Some(id), Some(cpu)) = (row[0].integer(), row[1].integer()) else {
            return Err(shape("CPUの表"));
        };
        cpus.entry(id).or_default().push(cpu);
    }
    let mut entries = BTreeMap::<(bool, String), Entry>::new();
    for row in db.query(
        "SELECT i.Id,i.InstructionName,i.PouKindId,i.IsPublic,i.OperandCount,\
         m.HeaderMilCode,m.RepeatMilCode,m.FooterMilCode \
         FROM InstructionTable i LEFT JOIN MilCodeTable m ON m.InstructionId=i.Id ORDER BY i.Id,m.rowid",
    )? {
        let (Some(id), Some(library_name), Some(kind @ (1 | 2)), Some(public)) =
            (row[0].integer(), row[1].text(), row[2].integer(), row[3].integer())
        else {
            return Err(shape("命令の表"));
        };
        if standard && public == 0 {
            continue;
        }
        let fb = kind == 1;
        let name = if standard {
            library_name.to_owned()
        } else {
            let template = [7, 5, 6].iter().find_map(|&column| row[column].text().filter(|text| !text.is_empty()));
            let count = row[4].integer().unwrap_or_default().to_string();
            // `#D+_U3##@1##@2##@3` is D+_U with three operands.
            template
                .and_then(|text| text.strip_prefix('#')?.split('#').next())
                // SP.FSTATUS carries 7 although it declares 6 operands.
                .and_then(|text| text.strip_suffix(&count).or_else(|| text.strip_suffix(|digit: char| digit.is_ascii_digit())))
                .ok_or_else(|| format!("{title}: {library_name} の命令名を読めません"))?
                .to_owned()
        };
        let entry = entries.entry((fb, name.clone())).or_insert_with(|| Entry {
            name,
            library_names: BTreeMap::new(),
            fb,
        });
        let variant = entry.library_names.entry(library_name.to_owned()).or_default();
        variant.extend(cpus.get(&id).into_iter().flatten());
    }
    Ok(entries.into_values().collect())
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
