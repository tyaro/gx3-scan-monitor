//! Resolve offline trial inputs against saved label declarations.
use crate::{archive::Archive, symbols::Symbols};
use std::path::Path;

pub struct InputLabels(Symbols);

impl InputLabels {
    pub fn open(path: &Path) -> Result<Self, String> {
        Self::from_archive(&Archive::open(path)?)
    }

    pub fn from_archive(archive: &Archive) -> Result<Self, String> {
        Ok(Self(Symbols::open(archive)?))
    }

    pub fn resolve(&self, name: &str) -> Result<(String, &'static str), String> {
        if let Some((_, id)) = name
            .split_once('/')
            .filter(|(prefix, _)| prefix.eq_ignore_ascii_case("_lid"))
        {
            let key = format!("_lid/{id}");
            let declaration = self
                .0
                .declaration(&key)
                .filter(|d| {
                    self.0.program_local(&d.table) && d.row > 0 && d.class == "VAR" && !d.array
                })
                .ok_or_else(|| format!("試走入力のプログラムローカルVARを特定できません {name}"))?;
            return Ok((key, scalar_type(name, Some(declaration.type_id))?));
        }
        let mut operand = String::new();
        let mut target_table = None;
        let mut leaf = None;
        for part in name.split('.') {
            let mut matches = self.0.declarations().filter(|(_, d)| {
                d.row > 0
                    && d.name.eq_ignore_ascii_case(part)
                    && if operand.is_empty() {
                        self.0.global(&d.table)
                    } else {
                        target_table == Some(d.table.as_str()) && self.0.structure(&d.table)
                    }
            });
            let Some((key, declaration)) = matches.next() else {
                return Err(format!("試走入力のラベルを特定できません {name} ({part})"));
            };
            if matches.next().is_some() || declaration.array {
                return Err(format!(
                    "試走入力のラベルが複数または配列です {name} ({part})"
                ));
            }
            operand = if operand.is_empty() {
                key.to_owned()
            } else {
                let base = if operand.starts_with("I{") {
                    operand
                } else {
                    format!("l{{id={operand}}}")
                };
                format!("I{{b={base}:m=pl{{id={key}}}}}")
            };
            target_table = declaration
                .target_table
                .as_deref()
                .filter(|_| declaration.type_id == 99);
            leaf = Some(declaration.type_id);
        }
        Ok((operand, scalar_type(name, leaf)?))
    }
}

fn scalar_type(name: &str, type_id: Option<i64>) -> Result<&'static str, String> {
    match type_id {
        Some(1) => Ok("Abl"),
        Some(2) => Ok("A16"),
        Some(3) => Ok("A32"),
        Some(4) => Ok("A16s"),
        Some(5) => Ok("A32s"),
        Some(6) => Ok("Ar32"),
        Some(7) => Ok("Ar64"),
        _ => Err(format!("試走入力のラベルはスカラー型ではありません {name}")),
    }
}

#[cfg(all(test, gx3sim_private_regressions))]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[cfg(gx3sim_private_regressions)]
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../private-regressions/gx3sim-reader/input_labels-1.rs"));
}
