//! Device assignments of labels and of the members of structures.
use std::{
    collections::BTreeMap,
    ops::Bound::{Included, Unbounded},
};

/// A label or a member, and the constant element of it that the path goes through.
pub type PathStep<'a> = (&'a str, Option<i32>);

/// The label and the members of `A.B[1].C`, which circuits spell
/// `I{b=A{a=I{b=l{id=A}:m=pl{id=B}}:i=[c{s=K_1:v=1:t=1:si=s}]}:m=pl{id=C}}`.
/// The base may be wrapped as `l{id=...}` once more. The last one can be an element too.
pub fn label_path(raw: &str) -> Option<Vec<PathStep<'_>>> {
    let mut path = Vec::new();
    let mut rest = raw;
    loop {
        rest = unwrapped(rest);
        let mut element = None;
        if let Some(inner) = rest.strip_prefix("A{a=") {
            let (base, index) = inner.strip_suffix("]}")?.rsplit_once(":i=[")?;
            element = Some(constant_index(index)?);
            rest = unwrapped(base);
        }
        let Some(inner) = rest.strip_prefix("I{b=") else {
            path.push((rest, element));
            break;
        };
        let (base, member) = inner.strip_suffix('}')?.rsplit_once(":m=")?;
        let member = member.strip_prefix('p').unwrap_or(member).strip_prefix("l{id=")?.strip_suffix('}')?;
        path.push((member, element));
        rest = base;
    }
    path.reverse();
    path.iter().all(|(id, _)| is_label_id(id)).then_some(path)
}

fn unwrapped(raw: &str) -> &str {
    raw.strip_prefix("l{id=").and_then(|id| id.strip_suffix('}')).unwrap_or(raw)
}

/// `c{s=K_1:v=2:t=2:si=s}`. The size and the display text can differ from one place to another.
fn constant_index(index: &str) -> Option<i32> {
    let fields = index.strip_prefix("c{s=K_")?.strip_suffix(":si=s}")?;
    let (_, value) = fields.split_once(":v=")?;
    value.split_once(":t=").map_or(value, |(value, _)| value).parse().ok()
}

/// The one spelling of a path that keys an assignment.
pub fn label_path_key(path: &[PathStep]) -> String {
    let element = |base: String, element: Option<i32>| match element {
        Some(index) => format!("A{{a={base}:i=[c{{s=K_1:v={index}:t={index}:si=s}}]}}"),
        None => base,
    };
    match path {
        [] => String::new(),
        [(label, None)] => (*label).to_owned(),
        [(label, first), members @ ..] => members
            .iter()
            .fold(element(format!("l{{id={label}}}"), *first), |base, (member, at)| {
                element(format!("I{{b={base}:m=pl{{id={member}}}}}"), *at)
            }),
    }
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
    let any = |start: &str| {
        id.starts_with(start)
            && assignments.range::<str, _>((Included(start), Unbounded)).next().is_some_and(|(key, _)| key.starts_with(start))
    };
    if !any("I{") && !any("A{") {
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
            "I{b=A{a=l{id=_lid/1/2}:i=[c{s=K_1:v=1:t=1:si=s}:c{s=K_1:v=1:t=1:si=s}]}:m=pl{id=_lid/3/4}}",
            "I{b=A{a=l{id=_lid/1/2}:i=[l{id=_lid/7/8}]}:m=pl{id=_lid/3/4}}",
            "I{b=l{id=_iid/1}:m=pl{id=_lid/3/4}}",
            "_lid/1/2",
        ] {
            assert_eq!(assigned(&assignments, raw), None, "{raw}");
        }
        assert_eq!(label_path_key(&label_path(key).unwrap()), key);

        let key = "A{a=I{b=A{a=I{b=l{id=_lid/1/2}:m=pl{id=_lid/3/4}}:i=[c{s=K_1:v=-1:t=-1:si=s}]}:m=pl{id=_lid/5/6}}:i=[c{s=K_1:v=2:t=2:si=s}]}";
        let path = label_path(key).unwrap();
        assert_eq!(path, [("_lid/1/2", None), ("_lid/3/4", Some(-1)), ("_lid/5/6", Some(2))]);
        assert_eq!(label_path_key(&path), key);
        let assignments = BTreeMap::from([(key.to_owned(), 7)]);
        let other = "A{a=I{b=A{a=l{id=I{b=l{id=_lid/1/2}:m=l{id=_lid/3/4}}}:i=[c{s=K_2:v=-1:si=s}]}:m=l{id=_lid/5/6}}:i=[c{s=K_1:v=2:si=s}]}";
        assert_eq!(assigned(&assignments, other), Some(&7));
    }
}
