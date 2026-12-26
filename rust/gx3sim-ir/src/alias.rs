//! Device assignments of labels and of the members of structures.
use std::{
    collections::BTreeMap,
    ops::Bound::{Included, Unbounded},
};

/// The label and the members of `A.B.C`, which circuits spell `I{b=I{b=l{id=A}:m=pl{id=B}}:m=pl{id=C}}`.
/// The base may be wrapped as `l{id=...}` once more. An element of an array is not a path.
pub fn label_path(raw: &str) -> Option<Vec<&str>> {
    let mut members = Vec::new();
    let mut rest = raw;
    loop {
        rest = rest.strip_prefix("l{id=").and_then(|id| id.strip_suffix('}')).unwrap_or(rest);
        let Some(inner) = rest.strip_prefix("I{b=") else {
            break;
        };
        let (base, member) = inner.strip_suffix('}')?.rsplit_once(":m=")?;
        members.push(member.strip_prefix('p').unwrap_or(member).strip_prefix("l{id=")?.strip_suffix('}')?);
        rest = base;
    }
    members.push(rest);
    members.reverse();
    members.iter().all(|id| is_label_id(id)).then_some(members)
}

/// The one spelling of a path that keys an assignment.
pub fn label_path_key(path: &[&str]) -> String {
    let Some((label, members)) = path.split_first() else {
        return String::new();
    };
    if members.is_empty() {
        return (*label).to_owned();
    }
    members.iter().fold(format!("l{{id={label}}}"), |base, member| format!("I{{b={base}:m=pl{{id={member}}}}}"))
}

fn is_label_id(id: &str) -> bool {
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    id.strip_prefix("_lid/").and_then(|id| id.split_once('/')).is_some_and(|(table, row)| digits(table) && digits(row))
}

/// What a label, or a member in any spelling, is assigned to.
pub fn assigned<'a, T>(assignments: &'a BTreeMap<String, T>, raw: &str) -> Option<&'a T> {
    let id = raw.strip_prefix("l{id=").and_then(|id| id.strip_suffix('}')).unwrap_or(raw);
    if let Some(found) = assignments.get(id) {
        return Some(found);
    }
    // Most projects assign no members, and most operands are none.
    if !id.starts_with("I{")
        || !assignments
            .range::<str, _>((Included("I{"), Unbounded))
            .next()
            .is_some_and(|(key, _)| key.starts_with("I{"))
    {
        return None;
    }
    assignments.get(&label_path_key(&label_path(id)?))
}

impl crate::TrialIr {
    /// The first device of a label or member. For one on a bit of a word, that is the word.
    pub fn assigned_device(&self, raw: &str) -> Option<(&str, u32)> {
        assigned(&self.label_device_aliases, raw)
            .map(|(area, address)| (area.as_str(), *address))
            .or_else(|| assigned(&self.label_bit_aliases, raw).map(|(area, word, _)| (area.as_str(), *word)))
    }
}

/// A bit of a word that a BOOL can be assigned to.
pub fn valid_bit_alias(area: &str, kind: Option<i64>, dims: &[(i64, i64)], bit: u8) -> bool {
    kind == Some(1) && dims.is_empty() && bit < 16 && matches!(area, "D" | "W" | "R" | "ZR" | "SW" | "SD")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_spelling_of_a_member_finds_its_assignment() {
        let key = "I{b=I{b=l{id=_lid/1/2}:m=pl{id=_lid/3/4}}:m=pl{id=_lid/5/6}}";
        let assignments = BTreeMap::from([(key.to_owned(), 7), ("_lid/9/1".to_owned(), 8)]);
        for raw in [
            key,
            "I{b=I{b=l{id=_lid/1/2}:m=l{id=_lid/3/4}}:m=l{id=_lid/5/6}}",
            "I{b=l{id=I{b=l{id=_lid/1/2}:m=l{id=_lid/3/4}}}:m=l{id=_lid/5/6}}",
            "l{id=I{b=I{b=l{id=_lid/1/2}:m=pl{id=_lid/3/4}}:m=pl{id=_lid/5/6}}}",
        ] {
            assert_eq!(assigned(&assignments, raw), Some(&7), "{raw}");
        }
        assert_eq!(assigned(&assignments, "l{id=_lid/9/1}"), Some(&8));
        for raw in [
            "I{b=l{id=_lid/1/2}:m=pl{id=_lid/3/4}}",
            "I{b=A{a=l{id=_lid/1/2}:i=[c{s=K_1:v=1:t=1:si=s}]}:m=pl{id=_lid/3/4}}",
            "I{b=l{id=_iid/1}:m=pl{id=_lid/3/4}}",
            "_lid/1/2",
        ] {
            assert_eq!(assigned(&assignments, raw), None, "{raw}");
        }
        assert_eq!(label_path_key(&label_path(key).unwrap()), key);
    }
}
