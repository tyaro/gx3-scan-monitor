//! Inline actions have an ST source row and a separate direct converted MIL row.
use super::*;
use crate::database::{Database, Value as DbValue};
use crate::symbols::Declaration;
use crate::{project::InlineAction, Archive};

impl<'a> Bindings<'a> {
    pub(super) fn index(symbols: Option<&'a Symbols>) -> HashMap<String, Vec<&'a Declaration>> {
        let mut names = HashMap::<String, Vec<_>>::new();
        if let Some(symbols) = symbols {
            for (_, row) in symbols.declarations() {
                names.entry(row.name.to_lowercase()).or_default().push(row);
            }
        }
        names
    }
    pub(super) fn resolves(&self, name: &str, expected: &Declaration) -> bool {
        let Some(candidates) = self.names.get(&name.to_lowercase()) else {
            return false;
        };
        let mut local = candidates.iter().copied().filter(|r| r.table == self.table);
        if let Some(first) = local.next() {
            return local.next().is_none() && std::ptr::eq(first, expected);
        }
        let mut global = candidates
            .iter()
            .copied()
            .filter(|r| self.symbols.is_some_and(|s| s.global(&r.table)));
        global.next().is_some_and(|r| std::ptr::eq(r, expected)) && global.next().is_none()
    }
}

impl Span<'_> {
    pub(super) fn array_element(
        &self,
        saved: &str,
        code: &str,
        bindings: &mut Bindings<'_>,
    ) -> Result<(Value, &'static str)> {
        self.indexed_value(saved, code, bindings, None)
    }

    pub(super) fn indexed_value(
        &self,
        saved: &str,
        code: &str,
        bindings: &mut Bindings<'_>,
        calculated: Option<(&str, Value)>,
    ) -> Result<(Value, &'static str)> {
        let symbols = bindings.symbols.ok_or("missing array declarations")?;
        let (name, index) = self
            .raw
            .strip_suffix(']')
            .and_then(|s| s.split_once('['))
            .ok_or("expected ST array index")?;
        let (id, saved_index) = saved
            .strip_prefix("A{a=l{id=")
            .and_then(|s| s.strip_suffix("]}"))
            .and_then(|s| s.split_once("}:i=["))
            .ok_or("unsupported ST array addressing")?;
        let array = symbols
            .declaration(id)
            .ok_or("missing ST array declaration")?;
        let dims = symbols
            .array_dimensions(id)
            .ok_or("missing ST array bounds")?;
        let [(first, count)] = dims else {
            return Err("unsupported multidimensional ST array".into());
        };
        if !bindings.resolves(name, array)
            || !array.array
            || !matches!(
                (array.type_id, code),
                (1, "Abl")
                    | (2, "A16")
                    | (4, "A16" | "A16s")
                    | (5, "A32" | "A32s")
                    | (6, "Ar32")
                    | (9, "Ass")
            )
        {
            return Err(format!("ST array {} differs from {id} ({code})", self.raw));
        }
        let base_end = self.start + name.chars().count();
        if code == "Ass" {
            let capacity = symbols.scalar_string_capacity(id, array)
                .ok_or("ST STRING array element capacity missing")?;
            bindings.string_limits.insert(id.into(), capacity);
        }
        bindings.labels.insert((self.start, base_end, id.into()));
        bindings
            .shapes
            .insert(id.into(), json!([array.type_id, dims]));
        let base = node("name", self.start, base_end, name, vec![]);
        let inner = index.trim();
        let index_start = base_end + 1 + index.chars().take_while(|c| c.is_whitespace()).count();
        let index_span = Span::new(index_start, inner);
        let n = if let Some((operand, value)) = calculated {
            if operand != saved_index {
                return Err("ST calculated index differs from producing temporary".into());
            }
            value
        } else if let Ok(n) = inner.parse::<i16>() {
            if !i64::from(n)
                .checked_sub(*first)
                .is_some_and(|i| (0..*count).contains(&i))
                || (saved_index != format!("c{{s=K_1:v={n}:si=s}}")
                    && saved_index != format!("c{{s=K_1:v={n}:t={n}:si=s}}"))
            {
                return Err("ST constant index differs from saved MIL or bounds".into());
            }
            node("number", index_span.start, index_span.end(), inner, vec![])
        } else {
            let raw = saved_index
                .strip_prefix("l{id=")
                .and_then(|s| s.strip_suffix('}'))
                .ok_or("unsupported dynamic ST array index")?;
            index_span.address(raw, "A16s", bindings)?.0
        };
        Ok((
            node("index", self.start, self.end(), "", vec![base, n]),
            "label",
        ))
    }

    pub(super) fn word_bit(
        &self,
        saved: &str,
        code: &str,
        bindings: &mut Bindings<'_>,
    ) -> Result<(Value, &'static str)> {
        let (base, bit) = self.raw.rsplit_once('.').ok_or("missing ST word bit")?;
        let offset = u8::from_str_radix(bit, 16).map_err(|_| "invalid ST word bit")?;
        let expected = format!("}}:m=c{{s=Dots:v={offset}}}}}");
        let id = saved
            .strip_prefix("M{b=l{id=")
            .and_then(|v| v.strip_suffix(&expected))
            .ok_or("ST word bit differs from MIL")?;
        let decl = bindings
            .symbols
            .and_then(|s| s.declaration(id))
            .ok_or("unknown ST word bit base")?;
        if code != "Abl"
            || offset >= 16
            || !bindings.resolves(base, decl)
            || !decl.matches_code("A16")
        {
            return Err(format!("invalid ST word bit {} ({saved})", self.raw));
        }
        bindings
            .members
            .insert((self.start, self.end(), saved.into()));
        let base = node(
            "name",
            self.start,
            self.start + base.chars().count(),
            base,
            vec![],
        );
        Ok((
            node("member", self.start, self.end(), bit, vec![base]),
            "label",
        ))
    }

    pub(super) fn member(
        &self,
        saved: &str,
        code: &str,
        bindings: &mut Bindings<'_>,
    ) -> Result<(Value, &'static str)> {
        let symbols = bindings.symbols.ok_or("STメンバーの宣言表がない")?;
        let (base_name, field_name) = self.raw.split_once('.').ok_or("STメンバー名がない")?;
        let (base_id, field) = saved
            .strip_prefix("I{b=l{id=")
            .and_then(|s| s.split_once("}:m="))
            .ok_or("STメンバーのMIL形式が未対応")?;
        let field_id = field
            .strip_prefix("pl{id=")
            .or_else(|| field.strip_prefix("l{id="))
            .and_then(|s| s.strip_suffix("}}"))
            .ok_or("STメンバーのMIL宣言がない")?;
        let base = symbols
            .declaration(base_id)
            .ok_or("STメンバー基底の宣言がない")?;
        let field = symbols
            .declaration(field_id)
            .ok_or("STメンバーの宣言がない")?;
        let candidates = bindings.names.get(&field_name.to_lowercase());
        if !bindings.resolves(base_name, base)
            || base.array
            || base.target_table.as_deref() != Some(&field.table)
            || !field.matches_code(code)
            || !candidates.is_some_and(|c| {
                let mut m = c.iter().copied().filter(|r| r.table == field.table);
                m.next().is_some_and(|r| std::ptr::eq(r, field)) && m.next().is_none()
            })
        {
            return Err(format!(
                "STメンバー {} とMIL {saved} ({code}) が不一致",
                self.raw
            ));
        }
        bindings
            .members
            .insert((self.start, self.end(), saved.to_owned()));
        let base = node(
            "name",
            self.start,
            self.start + base_name.chars().count(),
            base_name,
            vec![],
        );
        Ok((
            node("member", self.start, self.end(), field_name, vec![base]),
            "label",
        ))
    }
}

fn saved_action(archive: &Archive, action: &InlineAction) -> Result<(String, String)> {
    let (prefix, _) = action
        .body_member
        .rsplit_once('_')
        .ok_or("inline ST body filename has no prefix")?;
    let expected = format!("{prefix}_MilDB.db");
    let mut matching = archive
        .names()
        .filter(|n| n.eq_ignore_ascii_case(&expected));
    let member = matching
        .next()
        .ok_or_else(|| format!("missing inline MIL {expected}"))?;
    if matching.next().is_some() {
        return Err(format!("ambiguous inline MIL {expected}"));
    }
    let id = DbValue::Text(action.row_id.clone());
    let source_rows = Database::member(archive, &action.body_member)?.query_params(
        "SELECT pos,data FROM StBlocks WHERE lower(id)=lower(?)",
        std::slice::from_ref(&id),
    )?;
    let [source] = source_rows.as_slice() else {
        return Err("ambiguous inline ST source".into());
    };
    let source_text = source[1].text().ok_or("invalid inline ST source")?;
    let raw = crate::converted_mil(archive, member, &action.row_id, source[0].clone())?;
    Ok((source_text.to_owned(), raw))
}

#[cfg(all(test, gx3sim_private_regressions))]
pub(crate) fn inline_worksheets(
    archive: &Archive,
    actions: &[InlineAction],
    symbols: &Symbols,
) -> Result<Vec<Value>> {
    inline_worksheets_scoped(archive, actions, symbols, None)
}

pub(crate) fn inline_worksheets_scoped(
    archive: &Archive,
    actions: &[InlineAction],
    symbols: &Symbols,
    owner_table: Option<&str>,
) -> Result<Vec<Value>> {
    let mut scope = owner_table.map(str::to_owned);
    let mut sources = Vec::with_capacity(actions.len());
    for action in actions {
        let (source, raw) =
            saved_action(archive, action).map_err(|e| format!("inline ST {}: {e}", action.name))?;
        if let Some(table) = symbols.program_scope(&mil_entries(&raw)?)? {
            if scope.as_ref().is_some_and(|prior| prior != &table) {
                return Err(
                    "conflicting local label tables in inline actions of one worksheet".into(),
                );
            }
            scope = Some(table);
        }
        sources.push((action, source, raw));
    }
    let table = scope.as_deref().unwrap_or_default();
    sources.into_iter().map(|(action, source, raw)| {
        let mut body = worksheet(&action.name, &source, &raw, table, Some(symbols))
            .map_err(|error| format!("inline ST {}: {error}", action.name))?;
        if body["operators"]["control"].is_null() {
            let instructions = body["operators"]["assignments"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|assignment| assignment["status"] == "transfer")
                .count();
            body["operators"]["control"] = json!({
                "status": "bound", "conditions": [], "transfers": [],
                "accumulator": {"status":"on","instructions":instructions,"end_instructions":0,"conditional":[]}
            });
        }
        if body["calls"]["calls"].as_array().is_none_or(Vec::is_empty) {
            body["calls"] = Value::Null;
        } else if let Some(flow) = call_temporary_flow(&body, &mil_entries(&raw)?) {
            body["calls"]["temporaries"] = flow;
        }
        Ok(body)
    }).collect()
}

// Pair the source spans from call binding with every direct MIL temporary use.
// More complex nested/address temporaries keep their existing operator evidence.
fn call_temporary_flow(body: &Value, mil: &[MilEntry]) -> Option<Value> {
    use std::collections::{BTreeMap, BTreeSet};
    let mut values = BTreeMap::new();
    let mut covered = BTreeSet::new();
    let mut record = |operand: &str,
                      writer: u64,
                      operation: &str,
                      start: u64,
                      end: u64,
                      readers: &[Value]| {
        let temporary = operand.strip_prefix("tl{id=_iid/")?.strip_suffix('}')?;
        if readers.is_empty() || values.contains_key(&writer) {
            return None;
        }
        covered.insert((writer, operand.to_owned()));
        for reader in readers {
            let at = reader[0].as_u64()?;
            if at <= writer || reader[2].as_u64()? > start || end > reader[3].as_u64()? {
                return None;
            }
            covered.insert((at, operand.to_owned()));
        }
        values.insert(writer,json!({"temporary":temporary,"writer_position":writer,
            "writer_operation":operation,"start":start,"end":end,"readers":readers,"relation":"nested"}));
        Some(())
    };
    for call in body["calls"]["calls"].as_array()? {
        for read in call["result_reads"].as_array()? {
            let start = call["start"].as_u64()?;
            record(
                read[1].as_str()?,
                read[0].as_u64()?,
                "MOV",
                start,
                start + call["callee"].as_str()?.chars().count() as u64,
                call["result_uses"].as_array()?,
            )?;
        }
        for arg in call["arguments"].as_array()? {
            let origin = arg["actual_source"].as_array()?;
            if let [position, operation, start, end] = origin.as_slice() {
                record(
                    arg["actual_operand"].as_str()?,
                    position.as_u64()?,
                    operation.as_str()?,
                    start.as_u64()?,
                    end.as_u64()?,
                    &[json!([
                        arg["move_position"],
                        "MOV",
                        arg["start"],
                        arg["end"]
                    ])],
                )?;
            }
        }
    }
    for entry in mil {
        if let MilEntry::Instruction {
            position, operands, ..
        } = entry
        {
            for operand in operands.iter().filter(|o| o.contains("tl{")) {
                if !covered.remove(&(*position as u64, operand.clone())) {
                    return None;
                }
            }
        }
    }
    if values.is_empty() || !covered.is_empty() {
        return None;
    }
    Some(json!({"status":"traced","reason":"","values":values.into_values().collect::<Vec<_>>()}))
}

#[cfg(all(test, gx3sim_private_regressions))]
mod tests {
    use super::*;

    #[cfg(gx3sim_private_regressions)]
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../private-regressions/gx3sim-reader/st/inline-1.rs"));
}
