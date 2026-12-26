//! References that chain members and indexes, such as `STORE[i].ARR[j].3`.
//! The source is split from its right end, in step with the nesting of the saved MIL operand.
use super::*;
use crate::symbols::Declaration;

/// Types of one array element, or of a scalar member, by declared kind.
pub(super) fn value_matches(kind: i64, code: &str) -> bool {
    matches!(
        (kind, code),
        (1, "Abl")
            | (2, "A16" | "A16u")
            | (4, "A16" | "A16s")
            | (3, "A32" | "A32u")
            | (5, "A32" | "A32s")
            | (6, "Ar32")
            | (7, "Ar64")
    )
}

/// `A{a=X:i=[Y]}` as `(X, Y)`, and likewise `I{b=X:m=Y}` and `M{b=X:m=Y}`.
fn saved_pair<'s>(saved: &'s str, kind: &str, second: &str) -> Option<(&'s str, &'s str)> {
    let inner = saved.strip_prefix(kind)?.strip_prefix('{')?.strip_suffix('}')?;
    let mut depth = 0i32;
    let colon = inner.bytes().position(|byte| {
        match byte {
            b'{' | b'[' => depth += 1,
            b'}' | b']' => depth -= 1,
            _ => {}
        }
        byte == b':' && depth == 0
    })?;
    let (_, base) = inner[..colon].split_once('=')?;
    Some((base, inner[colon + 1..].strip_prefix(second)?))
}

/// The brackets written at the end of `raw`: its base and the text between them.
fn last_index(raw: &str) -> Option<(&str, &str)> {
    let inner = raw.strip_suffix(']')?;
    let mut depth = 1;
    let open = inner.bytes().rposition(|byte| {
        match byte {
            b']' => depth += 1,
            b'[' => depth -= 1,
            _ => {}
        }
        depth == 0
    })?;
    Some((&inner[..open], &inner[open + 1..]))
}

/// The indexes of one pair of brackets, `Row, Col + 1`, with the character offset of each.
fn written_indexes(text: &str) -> Vec<(usize, &str)> {
    let mut found = Vec::new();
    let (mut depth, mut start) = (0, 0);
    for (at, ch) in text.char_indices() {
        match ch {
            '[' | '(' => depth += 1,
            ']' | ')' => depth -= 1,
            ',' if depth == 0 => {
                found.push((text[..start].chars().count(), &text[start..at]));
                start = at + 1;
            }
            _ => {}
        }
    }
    found.push((text[..start].chars().count(), &text[start..]));
    found
}

/// The saved operands of the indexes of one pair of brackets, `l{id=...}:c{...}`.
fn saved_indexes(saved: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let (mut depth, mut start) = (0, 0);
    for (at, byte) in saved.bytes().enumerate() {
        match byte {
            b'{' => depth += 1,
            b'}' => depth -= 1,
            b':' if depth == 0 => {
                found.push(&saved[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    found.push(&saved[start..]);
    found
}

/// Every outermost written index, left to right, with the character offset where it starts.
pub(super) fn indexes(raw: &str) -> Vec<(usize, &str)> {
    if raw.starts_with(['\'', '"']) {
        return Vec::new();
    }
    let mut found = Vec::new();
    let (mut depth, mut open) = (0, 0);
    for (at, ch) in raw.char_indices() {
        if ch == '[' {
            depth += 1;
            if depth == 1 {
                open = at + 1;
            }
        } else if ch == ']' {
            depth -= 1;
            if depth == 0 {
                let before = raw[..open].chars().count();
                let indexes = written_indexes(&raw[open..at]).into_iter();
                found.extend(indexes.map(|(start, text)| (before + start, text)));
            }
        }
    }
    found
}

/// The declaration of the value a saved reference names: its label, or its last member.
fn named<'b>(saved: &str, symbols: &'b crate::symbols::Symbols) -> Option<&'b Declaration> {
    if let Some((base, _)) = saved_pair(saved, "A", "i=") {
        return named(base, symbols);
    }
    let name = saved_pair(saved, "I", "m=").map_or(saved, |(_, member)| member);
    let name = name.strip_prefix('p').unwrap_or(name);
    symbols.declaration(name.strip_prefix("l{id=")?.strip_suffix('}')?)
}

/// Whether the saved operand needs this module rather than the single-level bindings.
pub(super) fn is_chained(saved: &str) -> bool {
    ["A{a=", "I{b=", "M{b="]
        .iter()
        .any(|prefix| saved.strip_prefix(prefix).is_some_and(|base| {
            ["A{", "I{", "M{"].iter().any(|nested| base.starts_with(nested))
        }))
}

/// The saved types of a structure (or an array of them), a word array and a bit array.
pub(super) fn is_whole(code: &str) -> bool {
    matches!(code, "Ast" | "Awa" | "Aba")
}

/// Whether an ST body copies a whole structure or array. The engine then needs their declarations.
pub(crate) fn copies_whole(body: &serde_json::Value) -> bool {
    let codes = |item: &serde_json::Value| {
        item["operand_types"].as_array().is_some_and(|codes| codes.iter().filter_map(|code| code.as_str()).any(is_whole))
    };
    body["operators"]["assignments"].as_array().is_some_and(|items| items.iter().any(codes))
}

#[cfg(test)]
#[test]
fn copies_of_a_whole_structure_or_array_need_the_declarations() {
    let body = |code: &str| serde_json::json!({"operators":{"assignments":[
        {"operand_types":["A16","A16"]}, {"operand_types":[code,code]}]}});
    for (code, whole) in [("Ast", true), ("Awa", true), ("Aba", true), ("Abl", false), ("A32", false)] {
        assert_eq!(copies_whole(&body(code)), whole, "{code}");
    }
}

impl Span<'_> {
    /// The index written after a bracket or a comma at `start`, checked against its saved operand.
    pub(super) fn bind_index(
        start: usize,
        text: &str,
        saved: &str,
        (first, count): (i64, i64),
        bindings: &mut Bindings<'_>,
    ) -> Result<Value> {
        if let Some((operand, value)) = bindings.calculated.get(&start) {
            if operand != saved {
                return Err("ST calculated index differs from producing temporary".into());
            }
            return Ok(value.clone());
        }
        let inner = text.trim();
        let start = start + text.chars().take_while(|c| c.is_whitespace()).count();
        let span = Span::new(start, inner);
        if let Ok(n) = inner.parse::<i32>() {
            // GX Works3 saves a constant that does not fit INT as DINT.
            let size = if i16::try_from(n).is_ok() { "K_1" } else { "K_2" };
            if !i64::from(n)
                .checked_sub(first)
                .is_some_and(|i| (0..count).contains(&i))
                || (saved != format!("c{{s={size}:v={n}:si=s}}")
                    && saved != format!("c{{s={size}:v={n}:t={n}:si=s}}"))
            {
                return Err("ST constant index differs from saved MIL or bounds".into());
            }
            return Ok(node("number", span.start, span.end(), inner, vec![]));
        }
        // A label, a device, or an element or a member such as `ORDER[Pos]`, which is saved in the same place.
        let raw = match saved.strip_prefix("l{id=").and_then(|s| s.strip_suffix('}')) {
            Some(label) => label,
            None if ["A{", "I{", "d{"].iter().any(|kind| saved.starts_with(kind)) => saved,
            None => return Err("unsupported dynamic ST array index".into()),
        };
        let code = match bindings
            .symbols
            .and_then(|symbols| named(saved, symbols))
            .map(|label| label.type_id)
        {
            Some(2) => "A16u",
            Some(5) => "A32s",
            _ => "A16s",
        };
        Ok(span.address(raw, code, bindings)?.0)
    }

    pub(super) fn chained(
        &self,
        saved: &str,
        code: &str,
        bindings: &mut Bindings<'_>,
    ) -> Result<(Value, &'static str)> {
        let mismatch = || format!("ST {} とMIL {saved} ({code}) が不一致", self.raw);
        let value = if let Some((base, bit)) = saved_pair(saved, "M", "m=") {
            let (name, written) = self.raw.rsplit_once('.').ok_or_else(mismatch)?;
            let offset = u8::from_str_radix(written, 16).map_err(|_| mismatch())?;
            let (value, declared, indexed) = Span::new(self.start, name).walk(base, bindings)?;
            if code != "Abl"
                || offset >= 16
                || bit != format!("c{{s=Dots:v={offset}}}")
                || !matches!(declared.type_id, 2 | 4)
                || declared.array != indexed
            {
                return Err(mismatch());
            }
            node("member", self.start, self.end(), written, vec![value])
        } else {
            let (value, declared, indexed) = self.walk(saved, bindings)?;
            if declared.array != indexed || !value_matches(declared.type_id, code) {
                return Err(mismatch());
            }
            value
        };
        bindings
            .members
            .insert((self.start, self.end(), saved.to_owned()));
        Ok((value, "label"))
    }

    /// A whole array or structure, which may itself be an element: `Copy := STORE[i];`.
    pub(super) fn whole(&self, saved: &str, code: &str, bindings: &mut Bindings<'_>) -> Result<(Value, &'static str)> {
        let label = format!("l{{id={saved}}}");
        let nested = saved.contains('{');
        let (value, declared, indexed) = self.walk(if nested { saved } else { &label }, bindings)?;
        let array = declared.array && !indexed;
        if !match code {
            "Ast" => declared.type_id == 99,
            "Aba" => array && declared.type_id == 1,
            "Awa" => array && !matches!(declared.type_id, 1 | 99),
            _ => false,
        } {
            return Err(format!("ST {} とMIL {saved} ({code}) が不一致", self.raw));
        }
        if nested {
            bindings.members.insert((self.start, self.end(), saved.to_owned()));
        }
        Ok((value, "label"))
    }

    /// Either side of a MOV: a whole array or structure, or a scalar.
    pub(super) fn moved(&self, saved: &str, code: &str, bindings: &mut Bindings<'_>) -> Result<(Value, &'static str)> {
        if is_whole(code) {
            self.whole(saved, code, bindings)
        } else {
            self.source(saved, code, bindings)
        }
    }

    /// The source node, the declaration it ends at, and whether that array is already indexed.
    fn walk<'b>(
        &self,
        saved: &str,
        bindings: &mut Bindings<'b>,
    ) -> Result<(Value, &'b Declaration, bool)> {
        let symbols = bindings.symbols.ok_or("missing ST declarations")?;
        let mismatch = || format!("ST {} とMIL {saved} が不一致", self.raw);
        if let Some((base, index)) = saved_pair(saved, "A", "i=") {
            let index = index
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .ok_or_else(mismatch)?;
            let (name, text) = last_index(self.raw).ok_or_else(mismatch)?;
            let (value, declared, indexed) = Span::new(self.start, name).walk(base, bindings)?;
            let id = format!("_lid/{}/{}", declared.table, declared.row);
            let dims = symbols.array_dimensions(&id).ok_or("missing ST array bounds")?;
            let (written, saved) = (written_indexes(text), saved_indexes(index));
            if !declared.array || indexed || [written.len(), saved.len()] != [dims.len(); 2] {
                return Err(mismatch());
            }
            let open = self.start + name.chars().count() + 1;
            let mut nodes = vec![value];
            for (((start, text), saved), bounds) in written.into_iter().zip(saved).zip(dims) {
                nodes.push(Self::bind_index(open + start, text, saved, *bounds, bindings)?);
            }
            return Ok((
                node("index", self.start, self.end(), "", nodes),
                declared,
                true,
            ));
        }
        if let Some((base, member)) = saved_pair(saved, "I", "m=") {
            let (name, field) = self.raw.rsplit_once('.').ok_or_else(mismatch)?;
            let (value, owner, indexed) = Span::new(self.start, name).walk(base, bindings)?;
            let member = member
                .strip_prefix("pl{id=")
                .or_else(|| member.strip_prefix("l{id="))
                .and_then(|s| s.strip_suffix('}'))
                .and_then(|id| symbols.declaration(id))
                .ok_or("STメンバーの宣言がない")?;
            let mut named = bindings
                .names
                .get(&field.to_lowercase())
                .into_iter()
                .flatten()
                .copied()
                .filter(|row| row.table == member.table);
            if owner.array != indexed
                || owner.target_table.as_deref() != Some(&member.table)
                || !named.next().is_some_and(|row| std::ptr::eq(row, member))
                || named.next().is_some()
            {
                return Err(mismatch());
            }
            return Ok((
                node("member", self.start, self.end(), field, vec![value]),
                member,
                false,
            ));
        }
        let id = saved
            .strip_prefix("l{id=")
            .and_then(|s| s.strip_suffix('}'))
            .ok_or_else(mismatch)?;
        let declared = symbols.declaration(id).ok_or("STラベルの宣言がない")?;
        if !bindings.resolves(self.raw, declared) {
            return Err(mismatch());
        }
        bindings.labels.insert((self.start, self.end(), id.into()));
        Ok((
            node("name", self.start, self.end(), self.raw, vec![]),
            declared,
            false,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::{indexes, saved_indexes};

    #[test]
    fn the_indexes_of_a_multidimensional_array_are_split_at_their_own_commas() {
        let raw = "GRID[Row, MAX(a, b)].ARR[ORDER[1, 2],3]";
        let found = indexes(raw);
        assert_eq!(
            found.iter().map(|(_, text)| *text).collect::<Vec<_>>(),
            ["Row", " MAX(a, b)", "ORDER[1, 2]", "3"]
        );
        for (start, text) in found {
            assert!(raw[start..].starts_with(text));
        }
        let element = "A{a=l{id=_lid/1/1}:i=[l{id=_lid/1/2}:c{s=K_1:v=2:si=s}]}";
        let saved = format!("{element}:c{{s=K_1:v=3:t=3:si=s}}");
        assert_eq!(saved_indexes(&saved), [element, "c{s=K_1:v=3:t=3:si=s}"]);
    }
}
