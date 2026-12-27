//! The compiled rows of a POU in `StepInfo.db`, each with the body it comes from.
use crate::archive::Archive;
use crate::database::{Database, Value};
use crate::project::guid;
use std::collections::{HashMap, HashSet};

const NONE: &str = "{00000000-0000-0000-0000-000000000000}";

/// `Pos`, `BlockID` and `BodyID` of the rows, ordered by the given columns.
///
/// GX Works3 saves no `BodyID` when it converts without optimizing the number of steps
/// (samples/st-operation-order-none.gx3). The body is then the one that has the block; the third value is
/// `Null` where that is not a single body.
pub(crate) fn rows(archive: &Archive, step: &str, order: &str) -> Result<Vec<Vec<Value>>, String> {
    let db = Database::member(archive, step)?;
    if names_bodies(&db)? {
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

fn names_bodies(db: &Database) -> Result<bool, String> {
    Ok(!db.query("SELECT name FROM pragma_table_info('T_Block') WHERE name='BodyID'")?.is_empty())
}

pub(crate) fn has_body_ids(archive: &Archive, step: &str) -> Result<bool, String> {
    names_bodies(&Database::member(archive, step)?)
}

#[derive(Debug, PartialEq)]
pub(crate) enum Placeholder {
    /// The row has a block, or its body number is damaged.
    No,
    /// A library POU, if no body has this number.
    Body(u64),
    /// A library POU of a project whose rows have no body number.
    Unnumbered,
}

/// Whether the row stands for a library POU, which has no body.
pub(crate) fn placeholder(row: &[Value], has_body_ids: bool) -> Placeholder {
    match (row[1].text() == Some(NONE), has_body_ids, row[2].integer()) {
        (true, false, None) => Placeholder::Unnumbered,
        (true, true, Some(body)) if body != 0 => Placeholder::Body(body as u64),
        _ => Placeholder::No,
    }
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
                assert!(placeholder(&row, false) == Placeholder::Unnumbered || row[2].integer().is_some(), "{step} {:?}", row[1].text());
            }
        }
    }

    #[test]
    fn a_library_pou_is_marked_with_a_zero_block() {
        let row = |key: &str, body| [Value::Integer(0), Value::Text(key.into()), body];
        let other = "{00000000-0000-0000-0000-000000000001}";
        assert_eq!(placeholder(&row(NONE, Value::Null), false), Placeholder::Unnumbered);
        assert_eq!(placeholder(&row(NONE, Value::Integer(7)), true), Placeholder::Body(7));
        // A number that should be there but is damaged tells nothing about the POU.
        for body in [Value::Null, Value::Integer(0), Value::Text("7".into()), Value::Real(7.)] {
            assert_eq!(placeholder(&row(NONE, body), true), Placeholder::No);
        }
        assert_eq!(placeholder(&row(other, Value::Null), false), Placeholder::No);
        assert_eq!(placeholder(&row(other, Value::Integer(7)), true), Placeholder::No);
    }
}
