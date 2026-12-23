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
        self.resolve_global(name).map(|(operand, code, _)| (operand, code))
    }

    /// Resolve a global label for an external device (SLMP label access). A label without
    /// "Access from External Device" is answered as if it did not exist, as a CPU does.
    pub fn resolve_external(&self, name: &str) -> Result<(String, &'static str), String> {
        // How a CPU answers `GRID[1,2]` has not been seen.
        if name.contains(',') {
            return Err(format!("多次元配列のラベルの外部機器からのアクセスは未対応です {name}"));
        }
        match self.resolve_global(name)? {
            (operand, code, true) => Ok((operand, code)),
            _ => Err(format!("外部機器からのアクセスが許可されていないラベルです {name}")),
        }
    }

    /// Every scalar cell an external device can name: `(name, operand, type code)` for each
    /// global label with "Access from External Device", its structure members, and each
    /// element of a one-dimensional array, including a scalar array member of a structure
    /// array element (`STORE[1].ARR[2]`). Other structure-member arrays and non-scalar leaves
    /// (strings and the like) are left out. Each name goes through [`Self::resolve_external`],
    /// so the operand is spelled exactly as for a single name.
    pub fn external_leaves(&self) -> Vec<(String, String, &'static str)> {
        let mut leaves = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for (key, declaration) in self
            .0
            .declarations()
            .filter(|(_, d)| d.row > 0 && d.external && self.0.global(&d.table))
        {
            if !seen.insert(declaration.name.to_ascii_uppercase()) {
                continue;
            }
            let names = if declaration.array {
                match self.0.array_dimensions(key) {
                    Some([(first, count)]) => (0..*count)
                        .map(|offset| format!("{}[{}]", declaration.name, first + offset))
                        .collect(),
                    _ => continue,
                }
            } else {
                vec![declaration.name.clone()]
            };
            for name in names {
                self.collect_leaves(name, declaration, 0, &mut leaves);
            }
        }
        leaves
    }

    fn collect_leaves(
        &self,
        name: String,
        declaration: &crate::symbols::Declaration,
        depth: usize,
        leaves: &mut Vec<(String, String, &'static str)>,
    ) {
        let members = declaration.target_table.as_deref().filter(|_| declaration.type_id == 99);
        if let Some(table) = members {
            if depth >= 16 {
                return;
            }
            for (key, member) in self.0.declarations().filter(|(_, m)| {
                m.row > 0 && m.table == table && self.0.structure(&m.table)
            }) {
                let name = format!("{name}.{}", member.name);
                if !member.array {
                    self.collect_leaves(name, member, depth + 1, leaves);
                } else if let Some([(first, count)]) = self.0.array_dimensions(key) {
                    // Each element of a member array; resolve_external refuses the shapes
                    // the circuit cannot address (see resolve_global).
                    for offset in 0..*count {
                        self.collect_leaves(format!("{name}[{}]", first + offset), member, depth + 1, leaves);
                    }
                }
            }
        } else if let Ok((operand, code)) = self.resolve_external(&name) {
            leaves.push((name, operand, code));
        }
    }

    /// `A.B`, `A[1].B`, `A[1]`, `A[1,2]` or `A[1].B[2]`: a global label, then structure members. Array
    /// indexes are constants within the declared range. The flag is the global label's
    /// "Access from External Device".
    fn resolve_global(&self, name: &str) -> Result<(String, &'static str, bool), String> {
        let mut operand = String::new();
        let mut target_table = None;
        let mut leaf = None;
        let mut external = false;
        for part in name.split('.') {
            let (label, indexes) = split_indexes(part)
                .ok_or_else(|| format!("試走入力のラベルの添字を読めません {name} ({part})"))?;
            let mut matches = self.0.declarations().filter(|(_, d)| {
                d.row > 0
                    && d.name.eq_ignore_ascii_case(label)
                    && if operand.is_empty() {
                        self.0.global(&d.table)
                    } else {
                        target_table == Some(d.table.as_str()) && self.0.structure(&d.table)
                    }
            });
            let Some((key, declaration)) = matches.next() else {
                return Err(format!("試走入力のラベルを特定できません {name} ({part})"));
            };
            if matches.next().is_some() {
                return Err(format!("試走入力のラベルが複数あります {name} ({part})"));
            }
            if operand.is_empty() {
                external = declaration.external;
            }
            match (&indexes, declaration.array) {
                (None, false) => {}
                (Some(indexes), true) => {
                    // A member array only as the scalar array member of a structure array
                    // element, as in STORE[1].ARR[2].
                    if !operand.is_empty()
                        && (!operand.starts_with("A{a=l{id=") || declaration.type_id == 99)
                    {
                        return Err(format!("構造体メンバーの配列は未対応です {name} ({part})"));
                    }
                    let dims = self.0.array_dimensions(key).unwrap_or_default();
                    if indexes.len() != dims.len() || (dims.len() > 1 && !operand.is_empty()) {
                        return Err(format!("試走入力のラベルの添字の数が違います {name} ({part})"));
                    }
                    let in_range = dims.iter().zip(indexes)
                        .all(|((first, count), index)| (0..*count).contains(&(i64::from(*index) - first)));
                    if !in_range {
                        return Err(format!("試走入力のラベルの添字が範囲外です {name} ({part})"));
                    }
                }
                (None, true) => {
                    return Err(format!("試走入力のラベルが配列です。添字を付けてください {name} ({part})"))
                }
                (Some(_), false) => {
                    return Err(format!("試走入力のラベルは配列ではありません {name} ({part})"))
                }
            }
            // GX Works3 saves STORE[1].ARR[2] as the member access wrapped in an array access.
            let access = if operand.is_empty() {
                format!("l{{id={key}}}")
            } else {
                let base = if operand.starts_with("I{") || operand.starts_with("A{") {
                    operand
                } else {
                    format!("l{{id={operand}}}")
                };
                format!("I{{b={base}:m=pl{{id={key}}}}}")
            };
            operand = match indexes {
                Some(indexes) => {
                    let saved = indexes.iter().map(|index| format!("c{{s=K_1:v={index}:t={index}:si=s}}"));
                    format!("A{{a={access}:i=[{}]}}", saved.collect::<Vec<_>>().join(":"))
                }
                None => access
                    .strip_prefix("l{id=")
                    .and_then(|c| c.strip_suffix('}'))
                    .unwrap_or(&access)
                    .to_owned(),
            };
            target_table = declaration
                .target_table
                .as_deref()
                .filter(|_| declaration.type_id == 99);
            leaf = Some(declaration.type_id);
        }
        Ok((operand, scalar_type(name, leaf)?, external))
    }
}

/// `NAME`, `NAME[index]` or `NAME[index,index]` with decimal, possibly negative, indexes.
fn split_indexes(part: &str) -> Option<(&str, Option<Vec<i16>>)> {
    let Some(open) = part.find('[') else {
        return (!part.is_empty() && !part.contains(']')).then_some((part, None));
    };
    let indexes = part[open + 1..].strip_suffix(']')?;
    (open > 0).then_some(())?;
    let indexes = indexes.split(',').map(|index| index.trim().parse().ok()).collect::<Option<_>>()?;
    Some((&part[..open], Some(indexes)))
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

#[cfg(test)]
mod sample_tests {
    use super::*;

    fn sample() -> InputLabels {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/structure-array-members.gx3");
        InputLabels::open(&path).unwrap()
    }

    #[test]
    fn structure_array_members_resolve_to_the_spelling_the_circuit_uses() {
        let labels = sample();
        // GX Works3 saves MOV K123 STORE[1].ID with exactly this operand.
        assert_eq!(
            labels.resolve("STORE[1].ID").unwrap(),
            (
                "I{b=A{a=l{id=_lid/669554587792821562/1}:i=[c{s=K_1:v=1:t=1:si=s}]}:m=pl{id=_lid/13266899546921168153/1}}".into(),
                "A16s"
            )
        );
        assert_eq!(labels.resolve("store[0].count").unwrap().1, "A32s");
        assert_eq!(labels.resolve("STORE[2].FLAG").unwrap().1, "Abl");
        assert_eq!(labels.resolve("WVAL").unwrap(), ("_lid/669554587792821562/2".into(), "A16s"));
        for rejected in ["STORE[3].ID", "STORE[-1].ID", "STORE.ID", "STORE", "STORE[1]", "WVAL[0]", "STORE[x].ID", "STORE[1].NONE"] {
            assert!(labels.resolve(rejected).is_err(), "{rejected}");
        }
    }

    #[test]
    fn scalar_labels_assigned_to_data_registers_alias_those_devices() {
        // label-device-alias.gx3: global INT labels ALIASR -> D210, ALIASW -> D200.
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/label-device-alias.gx3");
        let archive = Archive::open(&path).unwrap();
        let labels = InputLabels::from_archive(&archive).unwrap();
        let aliases = crate::settings::labels(&archive).unwrap().aliases;
        for (name, address) in [("ALIASR", 210), ("ALIASW", 200)] {
            let (operand, code) = labels.resolve(name).unwrap();
            assert_eq!(code, "A16s", "{name}");
            assert_eq!(aliases.get(&operand), Some(&("D".to_owned(), address)), "{name}");
        }
    }

    #[test]
    fn external_access_follows_the_global_label_check_box() {
        let labels = sample();
        assert_eq!(labels.resolve("HIDDEN").unwrap().1, "A16s");
        assert!(labels.resolve_external("HIDDEN").is_err());
        assert_eq!(labels.resolve_external("RVAL").unwrap().1, "Ar32");
        assert_eq!(labels.resolve_external("STORE[2].ID").unwrap(), labels.resolve("STORE[2].ID").unwrap());
    }

    #[test]
    fn external_leaves_list_every_cell_a_device_can_name() {
        let labels = sample();
        let leaves = labels.external_leaves();
        let mut names: Vec<_> = leaves.iter().map(|(name, _, _)| name.to_ascii_uppercase()).collect();
        names.sort();
        let mut expected = vec!["RVAL".to_owned(), "WVAL".to_owned()];
        for index in 0..3 {
            for member in ["COUNT", "FLAG", "ID"] {
                expected.push(format!("STORE[{index}].{member}"));
            }
        }
        expected.sort();
        assert_eq!(names, expected);
        for (name, operand, code) in &leaves {
            assert_eq!(labels.resolve_external(name).unwrap(), (operand.clone(), *code), "{name}");
        }
    }

    // struct-member-arrays.gx3: structure-array-members.gx3 plus CarrierData.ARR (INT, 0..3).
    const MEMBER_ARRAYS: &str = "../../samples/struct-member-arrays.gx3";
    const STORE: &str = "_lid/669554587792821562/1";
    const ARR: &str = "_lid/13266899546921168153/4";

    fn member_array_element(outer: &str, inner: &str) -> String {
        format!("A{{a=I{{b=A{{a=l{{id={STORE}}}:i=[{outer}]}}:m=pl{{id={ARR}}}}}:i=[{inner}]}}")
    }

    fn constant(index: i16) -> String {
        format!("c{{s=K_1:v={index}:t={index}:si=s}}")
    }

    #[test]
    fn structure_member_array_elements_resolve_to_the_spelling_the_circuit_uses() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(MEMBER_ARRAYS);
        let labels = InputLabels::open(&path).unwrap();
        // GX Works3 saves MOV K41 STORE[1].ARR[2] with exactly this operand.
        let expected = (member_array_element(&constant(1), &constant(2)), "A16s");
        assert_eq!(labels.resolve("STORE[1].ARR[2]").unwrap(), expected);
        assert_eq!(labels.resolve("store[1].arr[2]").unwrap(), expected);
        assert_eq!(labels.resolve_external("Store[1].Arr[2]").unwrap(), expected);
        assert_eq!(labels.resolve("STORE[1].ID").unwrap().1, "A16s");
        for rejected in [
            "STORE[0].ARR[4]",
            "STORE[0].ARR[-1]",
            "STORE[3].ARR[0]",
            "STORE[0].ARR",
            "STORE[0].ID[0]",
            "STORE[0].ARR[0].ID",
        ] {
            assert!(labels.resolve(rejected).is_err(), "{rejected}");
        }

        let leaves = labels.external_leaves();
        let mut names: Vec<_> = leaves.iter().map(|(name, _, _)| name.to_ascii_uppercase()).collect();
        names.sort();
        let mut expected = vec!["RVAL".to_owned(), "WVAL".to_owned()];
        for index in 0..3 {
            for member in ["COUNT", "FLAG", "ID"] {
                expected.push(format!("STORE[{index}].{member}"));
            }
            expected.extend((0..4).map(|element| format!("STORE[{index}].ARR[{element}]")));
        }
        expected.sort();
        assert_eq!(names, expected);
        for (name, operand, code) in &leaves {
            assert_eq!(labels.resolve_external(name).unwrap(), (operand.clone(), *code), "{name}");
        }
    }

    #[test]
    fn structure_member_arrays_load_with_their_shape_and_saved_operands() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(MEMBER_ARRAYS);
        let (_, ir) = crate::convert(&path, &crate::Options::default()).unwrap();
        assert_eq!(ir.labels.declarations.get(ARR), Some(&(Some(4), vec![(0, 4)])));
        assert_eq!(ir.labels.declarations.get(STORE), Some(&(Some(99), vec![(0, 3)])));
        let operands: std::collections::HashSet<_> = ir
            .rows
            .iter()
            .flat_map(|row| &row.instructions)
            .flat_map(|step| &step.operands)
            .map(|operand| operand.operand.as_str())
            .collect();
        let (z0, z1) = ("d{s=Z:a=0:vt=nn}", "d{s=Z:a=1:vt=nn}");
        for operand in [
            member_array_element(&constant(1), &constant(2)),
            member_array_element(z0, &constant(1)),
            member_array_element(&constant(0), z1),
        ] {
            assert!(operands.contains(operand.as_str()), "{operand}");
        }
    }
}
