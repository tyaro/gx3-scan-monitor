//! The registered forms of an instruction or function, looked up by the name
//! that the GX Works3 libraries use. Registration does not mean that the
//! result has been compared with GX Works3 or with a PLC.
use std::collections::BTreeSet;

/// The operand types of each form LD can run, with the type codes of the
/// compiled project.
pub fn ld(name: &str) -> BTreeSet<String> {
    if name == "END" {
        // The reader takes it as the end of a program instead of running it.
        return [String::new()].into();
    }
    let contact = contact(name);
    crate::ld::registry()
        .keys()
        .filter(|key| is_form(key, name, contact.as_ref()))
        .filter_map(|key| key.rsplit('\t').next())
        .map(String::from)
        .collect()
}

fn is_form(key: &str, name: &str, contact: Option<&Contact>) -> bool {
    let fields: Vec<_> = key.split('\t').collect();
    let [kind, category, written, operation, logic, condition, types] = fields[..] else {
        return false;
    };
    match (kind, category) {
        ("branch", _) => operation == name,
        (_, "ct") => contact.map_or(written == name && operation == name, |contact| {
            [written, logic, condition] == [contact.0, contact.1, contact.2]
                && contact.3.is_none_or(|first| types.split(',').next() == Some(first))
        }),
        _ => instruction_name(written) == name,
    }
}

/// The input types of each form of a standard function FBD can run.
pub fn fbd_function(name: &str) -> BTreeSet<String> {
    blocks(name, true).collect()
}

/// The operand types of each form FBD can run of an instruction, which has
/// an output pin where a function returns a value. A block is saved under
/// the library name (`AND_NE`), and inside a function body it is an
/// operation that stands for the ladder name.
pub fn fbd_instruction(name: &str, library_name: &str) -> BTreeSet<String> {
    let bodies = crate::fbd::frame_registry()["forms"].as_object().into_iter().flatten();
    let bodies = bodies.filter_map(|(key, model)| {
        let written = model[0].as_str()?;
        (instruction_name(written) == name).then(|| key.rsplit('|').next().unwrap_or_default().to_owned())
    });
    blocks(library_name, false).chain(bodies).collect()
}

fn blocks(name: &str, returns: bool) -> impl Iterator<Item = String> + '_ {
    let models = crate::fbd::frame_registry()["models"].as_object().into_iter().flatten();
    models.filter_map(move |(key, _)| {
        let fields: Vec<_> = key.split('|').collect();
        let [block, inputs, _, _, output] = fields[..] else {
            return None;
        };
        (block == name && output.starts_with("-1:") == returns).then(|| inputs.to_owned())
    })
}

/// Whether the instruction runs on the steps and blocks of an SFC program.
pub fn sfc(name: &str) -> bool {
    matches!(name, "TRAN" | "BRSET" | "SET" | "RST" | "PAUSE" | "RSTART" | "MOV" | "BMOV")
}

/// The project writes a coil as `c` and adds the width to some names.
fn instruction_name(written: &str) -> &str {
    match written {
        "c" => "OUT",
        _ => written.split_once("__").map_or(written, |(name, _)| name),
    }
}

type Contact = (&'static str, &'static str, &'static str, Option<&'static str>);

/// The written form, the position, the edge and the first operand type that
/// a contact instruction such as `ANDD<=_U` or `LDPI` compiles to.
fn contact(name: &str) -> Option<Contact> {
    match name {
        "EGP" => return Some(("EG", "", "p", None)),
        "EGF" => return Some(("EG", "", "f", None)),
        "MEP" => return Some(("ME", "", "p", None)),
        "MEF" => return Some(("ME", "", "f", None)),
        "ANI" => return Some(("b", "a", "a", None)),
        _ => {}
    }
    let (logic, rest) = [("LD", "l"), ("AND", "a"), ("OR", "o")]
        .iter()
        .find_map(|(prefix, logic)| Some((*logic, name.strip_prefix(prefix)?)))?;
    match rest {
        "" => return Some(("a", logic, "a", None)),
        "I" => return Some(("b", logic, "a", None)),
        "P" => return Some(("a", logic, "p", None)),
        "F" => return Some(("a", logic, "f", None)),
        "PI" => return Some(("b", logic, "p", None)),
        "FI" => return Some(("b", logic, "f", None)),
        _ => {}
    }
    let (rest, unsigned) = rest.strip_suffix("_U").map_or((rest, false), |rest| (rest, true));
    let (width, operator) = rest.split_at(rest.find(['<', '=', '>'])?);
    let operator = ["<", "<=", "<>", "=", ">", ">="].into_iter().find(|known| *known == operator)?;
    let first = match (width, unsigned) {
        ("", false) => "A16s",
        ("", true) => "A16u",
        ("D", false) => "A32s",
        ("D", true) => "A32u",
        ("E", false) => "Ar32",
        ("ED", false) => "Ar64",
        ("$", false) => "Ass",
        ("DT", false) => "Adt",
        ("TM", false) => "Atm",
        _ => return None,
    };
    Some((operator, logic, "a", Some(first)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(types: &[&str]) -> BTreeSet<String> {
        types.iter().map(|types| (*types).to_owned()).collect()
    }

    #[test]
    fn instructions_are_found_by_their_exact_name() {
        assert_eq!(ld("D+_U"), set(&["A32u,A32u", "A32u,A32u,A32u"]));
        assert_eq!(ld("ANDD<=_U"), set(&["A32u,A32u"]));
        assert_eq!(ld("LDDT="), set(&["Adt,Adt,A16"]));
        for name in ["LDPI", "ANI", "ORFI", "MEP", "EGF", "INV", "ANB", "NOP", "OUT", "OUTH", "END"] {
            assert!(!ld(name).is_empty(), "{name}");
        }
        // DMAX shares its operation with MAX, which is a different instruction.
        assert_eq!(ld("DMAX"), set(&["A32s,A32sa,A16"]));
        assert_eq!(ld("MAX"), set(&["A16s,A16sa,A16"]));
        for name in ["AddOpe", "a", "c", "LDX", "LDD", "ANDE<_U", "OUT__16", "NOT_AN_INSTRUCTION"] {
            assert!(ld(name).is_empty(), "{name}");
        }
    }

    #[test]
    fn every_registered_ld_form_is_reached_by_a_name() {
        let mut names: BTreeSet<String> = crate::ld::registry()
            .keys()
            .map(|key| {
                let fields: Vec<_> = key.split('\t').collect();
                if fields[0] == "branch" { fields[3].into() } else { instruction_name(fields[2]).into() }
            })
            .collect();
        for logic in ["LD", "AND", "OR"] {
            for suffix in ["", "I", "P", "F", "PI", "FI"] {
                names.insert(format!("{logic}{suffix}"));
            }
            for operator in ["<", "<=", "<>", "=", ">", ">="] {
                for (width, sign) in [("", ""), ("", "_U"), ("D", ""), ("D", "_U"), ("E", ""), ("ED", ""), ("$", ""), ("DT", ""), ("TM", "")] {
                    names.insert(format!("{logic}{width}{operator}{sign}"));
                }
            }
        }
        names.extend(["ANI", "EGP", "EGF", "MEP", "MEF"].map(String::from));
        let missed: Vec<_> = crate::ld::registry()
            .keys()
            .filter(|key| !names.iter().any(|name| is_form(key, name, contact(name).as_ref())))
            .collect();
        assert!(missed.is_empty(), "{missed:?}");
    }

    #[test]
    fn blocks_are_found_by_their_name() {
        assert_eq!(fbd_function("INT_TO_REAL"), set(&["A16"]));
        assert_eq!(fbd_function("SUB_E"), set(&["A32,A32", "Ar32,Ar32"]));
        assert!(fbd_instruction("D+", "DPLUS").contains("A32s,A32s,A32s"));
        assert_eq!(fbd_instruction("AND<>", "AND_NE"), set(&["A16,A16"]));
        assert!(fbd_function("LEN").is_empty());
        // The function MAX does not register the instruction MAX.
        assert!(!fbd_function("MAX").is_empty());
        assert!(fbd_instruction("MAX", "MAX").is_empty());
    }
}
