//! Source- and MIL-bound IF branches, including scalar transfers and REAL expressions.
mod constructs;
use super::expression::{Arithmetic, Expr};
use super::*;
use std::iter::Peekable;
use std::vec::IntoIter;

pub(super) type Entries = Peekable<IntoIter<MilEntry>>;

fn contact_expression(expr: &Expr<'_>) -> bool {
    match expr {
        Expr::Paren(_, _, inner) => contact_expression(inner),
        Expr::Op { op: "&" | "AND" | "OR" | "<>" | "=" | ">" | "<" | ">=" | "<=" | "NOT", .. } => true,
        _ => false,
    }
}

impl Source<'_> {
    pub(super) fn word(&self, keyword: &str) -> bool {
        self.rest
            .get(..keyword.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(keyword))
            && !self.rest[keyword.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '_')
    }

    fn keyword(&mut self, keyword: &str) -> Result<usize> {
        self.spaces()?;
        if !self.word(keyword) {
            return Err(format!("ST位置{}で {keyword} を確認できない", self.offset));
        }
        let start = self.offset;
        self.skip(keyword.len());
        Ok(start)
    }
}

pub(super) fn marker(entries: &mut Entries, expected: &str) -> Result<usize> {
    match entries.next() {
        Some(MilEntry::Instruction {
            position,
            kind,
            operation,
            logic_type,
            condition,
            operands,
            operand_types,
        }) if kind == "m"
            && operation == expected
            && logic_type.is_empty()
            && condition.is_empty()
            && operands.is_empty()
            && operand_types.is_empty() =>
        {
            Ok(position)
        }
        _ => Err(format!("ST制御命令 {expected} のMIL不一致")),
    }
}

pub(super) fn load(entries: &mut Entries) -> Result<(usize, String)> {
    match entries.next() {
        Some(MilEntry::Instruction {
            position,
            kind,
            operation,
            logic_type,
            condition,
            operands,
            operand_types,
        }) if kind == "lct"
            && operation == "A"
            && logic_type == "l"
            && condition == "a"
            && operands.len() == 1
            && operand_types == ["Abl"] =>
        {
            Ok((position, operands.into_iter().next().unwrap()))
        }
        _ => Err("ST条件のBOOL接点がMILと不一致".into()),
    }
}

pub(super) fn enabled(entries: &mut Entries) -> Result<()> {
    match load(entries)?.1.as_str() {
        "SM400" => Ok(()),
        _ => Err("ST分岐の常時ON接点がMILと不一致".into()),
    }
}

pub(super) fn on_load(entries: &mut Entries) -> bool {
    matches!(entries.peek(),Some(MilEntry::Instruction { operation,operands,..}) if operation=="A" && operands==&["SM400"])
}

#[derive(Default)]
pub(super) struct Statements {
    pub(super) arithmetic: Arithmetic,
    pub assignments: Vec<Value>,
    pub constructs: Vec<Value>,
    pub transfers: Vec<Value>,
    pub conditions: Vec<Value>,
    pub calls: Vec<Value>,
    on: bool,
}

impl Statements {
    pub fn parse(
        &mut self,
        text: &mut Source<'_>,
        entries: &mut Entries,
        bindings: &mut Bindings<'_>,
    ) -> Result<Vec<Value>> {
        self.arithmetic.definitions(entries)?;
        let statements = self.sequence(text, entries, bindings)?;
        if !text.rest.is_empty() {
            return Err(format!("ST位置{}の制御文が不一致", text.offset));
        }
        self.arithmetic.finish(entries)?;
        self.calls.append(&mut self.arithmetic.calls);
        self.calls
            .sort_by_key(|c| (c["start"].as_u64(), std::cmp::Reverse(c["end"].as_u64())));
        Ok(statements)
    }

    pub fn operators(&mut self) -> Vec<Value> {
        std::mem::take(&mut self.arithmetic.operators)
    }

    fn sequence(
        &mut self,
        text: &mut Source<'_>,
        entries: &mut Entries,
        bindings: &mut Bindings<'_>,
    ) -> Result<Vec<Value>> {
        let mut statements = Vec::new();
        loop {
            text.spaces()?;
            if text.rest.is_empty()
                || [
                    "ELSIF",
                    "ELSE",
                    "END_IF",
                    "END_FOR",
                    "END_CASE",
                    "END_WHILE",
                    "UNTIL",
                ]
                .iter()
                .any(|k| text.word(k))
                || constructs::case_label(text)
            {
                break;
            }
            if text.rest.starts_with(';') {
                let start = text.offset;
                text.skip(1);
                statements.push(node("empty", start, text.offset, "", vec![]));
                continue;
            }
            // One marker. The SM400 contact comes before it only after a block, as in `END_IF; EXIT;`.
            let jumps = [("EXIT", "StExit", "exit"), ("RETURN", "StReturn", "return")];
            if let Some((keyword, saved, kind)) = jumps.into_iter().find(|(keyword, ..)| text.word(keyword)) {
                let start = text.keyword(keyword)?;
                let end = text.offset;
                if on_load(entries) {
                    enabled(entries)?;
                    self.on = true;
                }
                marker(entries, saved)?;
                text.punctuation(";")?;
                statements.push(node(kind, start, end, "", vec![]));
                continue;
            }
            if text.word("WHILE") {
                statements.push(self.while_loop(text, entries, bindings)?);
                continue;
            }
            if text.word("REPEAT") {
                statements.push(self.repeat_loop(text, entries, bindings)?);
                continue;
            }
            if text.word("IF") {
                statements.push(self.branch(text, entries, bindings)?);
                continue;
            }
            let condition_load = on_load(entries);
            if condition_load {
                enabled(entries)?;
                self.on = true
            }
            if !self.on {
                return Err(format!("ST位置{}の実行条件が未確定", text.offset));
            }
            if text.word("FOR") {
                statements.push(self.word_for(text, entries, bindings)?);
                continue;
            }
            if text.word("CASE") {
                statements.push(self.word_case(text, entries, bindings)?);
                continue;
            }
            let target = text.operand()?;
            text.spaces()?;
            if text.rest.starts_with('(') {
                let (statement, call) = super::call_frame::statement(
                    target,
                    text,
                    entries,
                    bindings,
                    &mut self.arithmetic,
                )?;
                self.calls.push(call);
                statements.push(statement);
                self.on = true;
            } else {
                let begin = target.start;
                text.punctuation(":=")?;
                let expression = Expr::parse(text, 0)?;
                let end = expression.range().1;
                let destination_index = self.arithmetic.calculated_indexes(&target, entries, bindings)?;
                let (value, target, status, position, operation, types, kind) = match expression {
                    Expr::Leaf(source)
                        if source.raw.eq_ignore_ascii_case(target.raw)
                            && !matches!(entries.peek(),Some(MilEntry::Instruction{operation,..}) if operation=="MOV") =>
                    {
                        let matches = bindings
                            .names
                            .get(&source.raw.to_lowercase())
                            .ok_or("elided ST move has no declaration")?;
                        let decl = matches
                            .iter()
                            .find(|d| bindings.resolves(source.raw, d))
                            .ok_or("elided ST move is ambiguous")?;
                        let id = format!("_lid/{}/{}", decl.table, decl.row);
                        let code = ["Abl", "A16", "A32", "Ar32", "Ar64"]
                            .into_iter()
                            .find(|code| decl.matches_code(code))
                            .ok_or("elided ST move is not scalar")?;
                        let target = target.address(&id, code, bindings)?.0;
                        let source = source.address(&id, code, bindings)?.0;
                        (source, target, "elided", 0, String::new(), vec![], "")
                    }
                    Expr::Leaf(source) => {
                        let index = self
                            .arithmetic
                            .calculated_indexes(&source, entries, bindings)?;
                        let (position, operands, types) = super::call_frame::move_entry(entries)?;
                        let (target, _) = if super::path::is_whole(&types[1]) {
                            target.whole(&operands[1], &types[1], bindings)?
                        } else {
                            target.address(&operands[1], &types[1], bindings)?
                        };
                        self.arithmetic.still_hold(&index)?;
                        let (source, kind) = source.moved(&operands[0], &types[0], bindings)?;
                        (
                            source,
                            target,
                            "transfer",
                            position,
                            "MOV".into(),
                            types,
                            kind,
                        )
                    }
                    e @ Expr::Call(_, _, _) => {
                        let value =
                            self.arithmetic
                                .bind(&e, entries, bindings, "assignment_target")?;
                        if self.arithmetic.is_temporary(&value.operand) {
                            let (at, ops, types) = super::call_frame::move_entry(entries)?;
                            if ops[0] != value.operand || types[0] != value.code {
                                return Err("ST call result MOV differs".into());
                            }
                            let (target, _) = target.address(&ops[1], &types[1], bindings)?;
                            self.arithmetic.used(&value, at, "MOV", begin, end);
                            (
                                value.node,
                                target,
                                "transfer",
                                at,
                                "MOV".into(),
                                types,
                                "temporary",
                            )
                        } else {
                            let (target, _) = target.address(&value.operand, &value.code, bindings)?;
                            (
                                value.node,
                                target,
                                "transfer",
                                value.position,
                                value.operation,
                                value.types,
                                "call_result",
                            )
                        }
                    }
                    e if contact_expression(&e)
                        && matches!(entries.peek(),Some(MilEntry::Instruction{kind,..}) if kind=="lct") =>
                    {
                        let (_, value, _) = self.contacts(&e, entries, bindings)?;
                        let Some(MilEntry::Instruction {
                            position,
                            kind,
                            operation,
                            logic_type,
                            condition,
                            operands,
                            operand_types,
                        }) = entries.next()
                        else {
                            return Err("missing BOOL OUT".into());
                        };
                        if kind != "cl"
                            || operation != "OUT"
                            || !logic_type.is_empty()
                            || condition != "a"
                            || operands.len() != 1
                            || operand_types != ["Abl"]
                        {
                            return Err("invalid BOOL OUT".into());
                        }
                        let (target, _) = target.address(&operands[0], "Abl", bindings)?;
                        (
                            value,
                            target,
                            "coil",
                            position,
                            operation,
                            operand_types,
                            "condition",
                        )
                    }
                    e => {
                        let value =
                            self.arithmetic
                                .bind(&e, entries, bindings, "assignment_target")?;
                        let (target, _) = target.address(&value.operand, &value.code, bindings)?;
                        (
                            value.node,
                            target,
                            "fused",
                            value.position,
                            value.operation,
                            value.types,
                            "",
                        )
                    }
                };
                self.arithmetic.still_hold(&destination_index)?;
                statements.push(node("assign", begin, end, ":=", vec![target, value]));
                self.assignments.push(json!({"start":begin,"end":end,"status":status,"reason":"","position":position,"operation":operation,"operand_types":types,"source_kind":kind,"condition_load":condition_load}));
            }
            text.punctuation(";")?;
        }
        Ok(statements)
    }

    fn block(
        &mut self,
        text: &mut Source<'_>,
        entries: &mut Entries,
        bindings: &mut Bindings<'_>,
    ) -> Result<(Value, usize)> {
        text.spaces()?;
        let start = text.offset;
        let statements = self.sequence(text, entries, bindings)?;
        let end = statements
            .last()
            .and_then(|s| s["end"].as_u64())
            .ok_or("empty ST branch")? as usize;
        Ok((node("block", start, end, "", statements), end))
    }

    fn branch(
        &mut self,
        text: &mut Source<'_>,
        entries: &mut Entries,
        bindings: &mut Bindings<'_>,
    ) -> Result<Value> {
        let start = text.offset;
        let mut branches = Vec::new();
        let mut conditions = Vec::new();
        while text.word("IF") || text.word("ELSIF") {
            let first = branches.is_empty();
            let branch_start = text.keyword(if first { "IF" } else { "ELSIF" })?;
            marker(entries, if first { "StIf" } else { "StElsIf" })?;
            let condition = Expr::parse(text, 0)?;
            let literal_on =
                matches!(&condition, Expr::Leaf(span) if span.raw.eq_ignore_ascii_case("TRUE"));
            // `IF SM400 THEN` has one SM400 contact, which is the condition itself.
            let mut only_contact = None;
            if on_load(entries) {
                if !literal_on {
                    let contact = load(entries)?;
                    if matches!(entries.peek(), Some(MilEntry::Instruction { operation, .. }) if operation == "StThen") {
                        only_contact = Some(contact);
                    }
                }
                self.on = true;
            }
            let direct = matches!(entries.peek(),Some(MilEntry::Instruction {kind,operation,..}) if kind=="lct" && matches!(operation.as_str(),"GT"|"LT"|"GE"|"LE"|"EQ"|"NE"|"A"|"B"));
            if !self.on && !direct {
                return Err("ST IF condition has no enabled predecessor".into());
            }
            let (begin, finish) = condition.range();
            let (load, value, kind, writer) = match &condition {
                Expr::Leaf(span) => {
                    let index = self.arithmetic.calculated_indexes(span, entries, bindings)?;
                    self.arithmetic.still_hold(&index)?;
                    let (load, saved) = match only_contact {
                        Some(contact) => contact,
                        None => load(entries)?,
                    };
                    let (value, kind) = span.source(&saved, "Abl", bindings)?;
                    (load, value, kind, 0)
                }
                expr if direct => {
                    let (pos, value, _) = self.contacts(expr, entries, bindings)?;
                    self.on = true;
                    (pos, value, "condition", pos)
                }
                expr => {
                    let output = self.arithmetic.bind(expr, entries, bindings, "temporary")?;
                    let (load, saved) = load(entries)?;
                    if output.code != "Abl" || output.operand != saved {
                        return Err("ST条件の結果と接点が不一致".into());
                    }
                    self.arithmetic.used(&output, load, "A", begin, finish);
                    (load, output.node, "temporary", output.position)
                }
            };
            text.keyword("THEN")?;
            let then = marker(entries, "StThen")?;
            let (yes, end) = self.block(text, entries, bindings)?;
            branches.push(node(
                if first { "if_branch" } else { "elsif_branch" },
                branch_start,
                end,
                "",
                vec![value, yes],
            ));
            conditions.push(json!({"statement_start":start,"role":"if","start":begin,"end":finish,"status":"bound","reason":"","marker":then,"load":load,"source_kind":kind,"writer":writer,"operand_type":"Abl"}));
            self.on = false;
        }
        if text.word("ELSE") {
            let begin = text.keyword("ELSE")?;
            marker(entries, "StElse")?;
            if on_load(entries) {
                enabled(entries)?;
            }
            self.on = true;
            let (no, end) = self.block(text, entries, bindings)?;
            branches.push(node("else_branch", begin, end, "", vec![no]));
        }
        text.keyword("END_IF")?;
        let end = text.offset;
        marker(entries, "StEndIf")?;
        text.punctuation(";")?;
        for condition in &mut conditions {
            condition["statement_end"] = json!(end);
        }
        self.conditions.extend(conditions);
        self.on = false;
        Ok(node("if", start, end, "", branches))
    }
}

#[cfg(all(test, gx3sim_private_regressions))]
mod tests {
    use crate::{mil::mil_entries, project, saved_mil, st, st_source, symbols::Symbols, Archive};
    #[cfg(gx3sim_private_regressions)]
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../private-regressions/gx3sim-reader/st/conditional-1.rs"));
}

#[cfg(all(test, gx3sim_private_regressions))]
include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../private-regressions/gx3sim-reader/st/conditional-2.rs"));
