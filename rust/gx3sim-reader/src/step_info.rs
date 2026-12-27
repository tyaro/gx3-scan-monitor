//! The compiled rows of a POU in `StepInfo.db`, each with the body it comes from.
use crate::archive::Archive;
use crate::database::{Database, Value};
use crate::project::guid;
use std::collections::{HashMap, HashSet};

const NONE: &str = "{00000000-0000-0000-0000-000000000000}";

/// `Pos`, `BlockID` and `BodyID` of the rows, ordered by the given columns.
///
/// GX Works3 saves no `BodyID` when it converts without optimizing the number of steps
/// (samples/st-optimize-none.gx3). The body is then the one that has the block; the third value is
/// `Null` where that is not a single body.
pub(crate) fn rows(archive: &Archive, step: &str, order: &str) -> Result<Vec<Vec<Value>>, String> {
    let db = Database::member(archive, step)?;
    if !db.query("SELECT name FROM pragma_table_info('T_Block') WHERE name='BodyID'")?.is_empty() {
        return db.query(&format!("SELECT Pos,BlockID,BodyID FROM T_Block ORDER BY {order}"));
    }
    let mut rows = db.query(&format!("SELECT Pos,BlockID,NULL FROM T_Block ORDER BY {order}"))?;
    let bodies = archive.block_bodies();
    for row in &mut rows {
        // The mark of a library POU is no block.
        let key = row[1].text().and_then(|key| guid(key).ok());
        if let Some(body) = key.and_then(|key| bodies.get(&key)) {
            row[2] = Value::Integer(*body as i64);
        }
    }
    Ok(rows)
}

/// Whether the row stands for a library POU, which has no body.
pub(crate) fn is_placeholder(row: &[Value]) -> bool {
    row[1].text() == Some(NONE)
}

/// The body of each block. A block is named in the source of its body. SFC steps and some FBD
/// networks are named only in the MIL, which counts where its own body has a source: one MIL can
/// hold the sheets of several bodies.
pub(crate) fn block_bodies(archive: &Archive) -> HashMap<String, u64> {
    let (mut sources, mut compiled) = (HashMap::new(), HashMap::new());
    let mut graphical = HashSet::new();
    for name in archive.names() {
        let leaf = name.rsplit(['/', '\\']).next().unwrap_or(name).to_ascii_lowercase();
        let Some((body, kind)) = leaf.split_once('_') else { continue };
        let Ok(body) = u64::from_str_radix(body, 16) else { continue };
        let (table, found) = match kind {
            "lddb.db" => ("LadderBlocks", &mut sources),
            "stdb.db" => ("StBlocks", &mut sources),
            "fbddb.db" => {
                graphical.insert(body);
                ("worksheet", &mut sources)
            }
            "sfcdb.db" => {
                graphical.insert(body);
                continue;
            }
            "mildb.db" => ("MIL", &mut compiled),
            _ => continue,
        };
        // A body that cannot be read, such as one with a password, leaves its blocks unknown.
        let rows = Database::member(archive, name).and_then(|db| db.query(&format!("SELECT id FROM {table}")));
        for row in rows.unwrap_or_default() {
            if let Some(key) = row[0].text().and_then(|key| guid(key).ok()) {
                found.entry(key).or_insert_with(HashSet::new).insert(body);
            }
        }
    }
    compiled.retain(|key, bodies: &mut HashSet<u64>| {
        bodies.retain(|body| graphical.contains(body));
        !sources.contains_key(key)
    });
    sources
        .into_iter()
        .chain(compiled)
        .filter(|(_, bodies)| bodies.len() == 1)
        .flat_map(|(key, bodies)| bodies.into_iter().map(move |body| (key.clone(), body)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(name: &str) -> Archive {
        Archive::open(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples").join(name)).unwrap()
    }

    fn steps(archive: &Archive) -> Vec<String> {
        archive.names().filter(|name| name.ends_with("_StepInfo.db")).map(str::to_owned).collect()
    }

    /// The rule must find the body GX Works3 names in the projects where it does name one.
    #[test]
    fn a_block_belongs_to_the_body_that_has_it() {
        let mut found = 0;
        for name in ["iec-tank-pump.gx3", "st-operation-order.gx3", "st-fb-index.gx3", "contact-coil.gx3"] {
            let archive = sample(name);
            for step in steps(&archive) {
                for row in rows(&archive, &step, "Pos").unwrap() {
                    let Some(key) = row[1].text().and_then(|key| guid(key).ok()) else { continue };
                    if let Some(body) = archive.block_bodies().get(&key) {
                        assert_eq!(row[2].integer(), Some(*body as i64), "{name} {step} {key}");
                        found += 1;
                    }
                }
            }
        }
        assert!(found > 40, "{found}");
    }

    #[test]
    fn a_project_converted_without_optimizing_has_no_body_ids() {
        let archive = sample("iec-tank-pump-none.gx3");
        let steps = steps(&archive);
        assert!(!steps.is_empty());
        for step in steps {
            let db = Database::member(&archive, &step).unwrap();
            assert!(db.query("SELECT BodyID FROM T_Block").is_err(), "{step}");
            for row in rows(&archive, &step, "Pos").unwrap() {
                assert!(is_placeholder(&row) || row[2].integer().is_some(), "{step} {:?}", row[1].text());
            }
        }
    }

    #[test]
    fn a_library_pou_is_marked_with_a_zero_block() {
        let row = |key: &str| [Value::Integer(0), Value::Text(key.into()), Value::Null];
        assert!(is_placeholder(&row("{00000000-0000-0000-0000-000000000000}")));
        assert!(!is_placeholder(&row("{00000000-0000-0000-0000-000000000001}")));
    }
}
