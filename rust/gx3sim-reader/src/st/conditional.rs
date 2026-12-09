//! Source- and MIL-bound IF branches, including scalar transfers and REAL expressions.
mod constructs;
use super::expression::{Arithmetic, Expr};
use super::*;
use std::iter::Peekable;
use std::vec::IntoIter;

pub(super) type Entries = Peekable<IntoIter<MilEntry>>;

fn contains_parallel_contacts(expr: &Expr<'_>) -> bool {
    match expr {
        Expr::Paren(_, _, inner) => contains_parallel_contacts(inner),
        Expr::Op { op: "OR", .. } => true,
        Expr::Op { op: "AND" | "&", children, .. } => children.iter().any(contains_parallel_contacts),
        _ => false,
    }
}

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

fn load(entries: &mut Entries) -> Result<(usize, String)> {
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
    arithmetic: Arithmetic,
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
            if text.word("WHILE") {
                statements.push(self.while_loop(text, entries, bindings)?);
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
                let destination_index = self.arithmetic.calculated_index(&target, entries, bindings)?;
                let destination = |saved: &str, code: &str, bindings: &mut Bindings<'_>| {
                    if let Some(i) = destination_index.as_ref() {
                        if i.code != "A16s" { return Err("invalid calculated destination index type".into()); }
                        target.indexed_value(saved, code, bindings, Some((&i.operand, i.node.clone())))
                    } else { target.address(saved, code, bindings) }
                };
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
                            .calculated_index(&source, entries, bindings)?;
                        let (position, operands, types) = super::call_frame::move_entry(entries)?;
                        let (target, _) = destination(&operands[1], &types[1], bindings)?;
                        let (source, kind) = if let Some(i) = index {
                            if i.code != "A16s" {
                                return Err("invalid calculated index type".into());
                            }
                            source.indexed_value(
                                &operands[0],
                                &types[0],
                                bindings,
                                Some((&i.operand, i.node)),
                            )?
                        } else {
                            source.source(&operands[0], &types[0], bindings)?
                        };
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
                            let (target, _) = destination(&ops[1], &types[1], bindings)?;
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
                            let (target, _) = destination(&value.operand, &value.code, bindings)?;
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
                        let (_, value, _) = self.comparison_contact(&e, entries, bindings, "l")?;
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
                        let (target, _) = destination(&value.operand, &value.code, bindings)?;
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

    fn boolean_contacts(
        &mut self,
        expr: &Expr<'_>,
        entries: &mut Entries,
        bindings: &mut Bindings<'_>,
        logic: &str,
    ) -> Result<(Value, usize, &'static str)> {
        match expr {
            Expr::Leaf(_) | Expr::Op { op: "NOT", .. } => {
                let (leaf, inverse) = match expr {
                    Expr::Leaf(leaf) => (leaf, false),
                    Expr::Op { children, .. } => match children.as_slice() {
                        [Expr::Leaf(leaf)] => (leaf, true),
                        _ => return Err("unsupported inverted ST contact".into()),
                    },
                    _ => unreachable!(),
                };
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
                    return Err("missing BOOL contact".into());
                };
                if kind != "lct"
                    || operation != if inverse { "B" } else { "A" }
                    || logic_type != logic
                    || condition != "a"
                    || operand_types != ["Abl"]
                    || operands.len() != 1
                {
                    return Err("invalid BOOL contact".into());
                }
                let (value, kind) = leaf.source(&operands[0], "Abl", bindings)?;
                if inverse {
                    let (start, end) = expr.range();
                    self.arithmetic.operators.push(json!({"start":start,"end":end,"operator":"NOT","arity":1,"status":"bound","reason":"","position":position,"operation":"NOT_CONTACT","operand_kinds":[kind],"result":"condition","operand_types":["Abl","Abl"]}));
                    return Ok((node("unary", start, end, "NOT", vec![value]), position, "condition"));
                }
                Ok((value, position, kind))
            }
            Expr::Op {
                start,
                end,
                op,
                children,
            } if matches!(*op, "&" | "AND") => {
                let [left, right] = children.as_slice() else {
                    return Err("invalid ST conjunction".into());
                };
                let (a, _, lk) = self.boolean_contacts(left, entries, bindings, logic)?;
                let (b, position, rk) = self.boolean_contacts(right, entries, bindings, "a")?;
                self.arithmetic.operators.push(json!({"start":start,"end":end,"operator":op,"arity":2,"status":"bound","reason":"","position":position,"operation":"AND_CONTACTS","operand_kinds":[lk,rk],"result":"condition","operand_types":["Abl","Abl","Abl"]}));
                Ok((
                    node("binary", *start, *end, op, vec![a, b]),
                    position,
                    "condition",
                ))
            }
            _ => Err("unsupported ST BOOL contact expression".into()),
        }
    }

    fn comparison_contact(
        &mut self,
        expr: &Expr<'_>,
        entries: &mut Entries,
        bindings: &mut Bindings<'_>,
        logic: &str,
    ) -> Result<(usize, Value, &'static str)> {
        if let Expr::Paren(start, end, inner) = expr {
            let (position, value, kind) = self.comparison_contact(inner, entries, bindings, logic)?;
            return Ok((position, node("paren", *start, *end, "", vec![value]), kind));
        }
        if let Expr::Leaf(span) = expr {
            let Some(MilEntry::Instruction { position, kind, operation, logic_type, condition, operands, operand_types }) = entries.next() else {
                return Err("missing ST BOOL contact".into());
            };
            if kind != "lct" || operation != "A" || logic_type != logic || condition != "a" || operand_types != ["Abl"] || operands.len() != 1 {
                return Err("invalid ST BOOL contact".into());
            }
            let (value, kind) = span.source(&operands[0], "Abl", bindings)?;
            return Ok((position, value, kind));
        }
        if let Expr::Op { op: "NOT", .. } = expr {
            let (value, position, kind) = self.boolean_contacts(expr, entries, bindings, logic)?;
            return Ok((position, value, kind));
        }
        let Expr::Op {
            start,
            end,
            op,
            children,
        } = expr
        else {
            return Err("expected ST comparison contact".into());
        };
        let [left, right] = children.as_slice() else {
            return Err("expected binary ST condition".into());
        };
        let (position, operation, types, values, kinds) = if matches!(*op, "AND" | "&" | "OR") {
            let (join, operation) = if *op == "OR" { ("o", "OR_CONTACTS") } else { ("a", "AND_CONTACTS") };
            // GX Works3 can load a compound group before the single contact it joins.
            let contact_group = |expr: &Expr<'_>| {
                let mut inner = expr;
                while let Expr::Paren(_, _, child) = inner { inner = child; }
                match inner {
                    Expr::Op { op: "AND" | "&", .. } => Some("a"),
                    Expr::Op { op: "OR", .. } => Some("o"),
                    _ => None,
                }
            };
            let reverse = join == "a" && contains_parallel_contacts(right) && !contains_parallel_contacts(left)
                || join == "o" && contact_group(right) == Some("a") && contact_group(left).is_none();
            let (first, second) = if reverse { (right, left) } else { (left, right) };
            let mut right_branch = second;
            while let Expr::Paren(_, _, inner) = right_branch { right_branch = inner; }
            if let Expr::Op { op: group @ ("AND" | "&" | "OR"), .. } = right_branch {
                if (*group == "OR") != (*op == "OR") {
                    return Err(format!("mixed right ST contact group at {start} requires a MIL branch, found {:?}", entries.peek()));
                }
            }
            let (_, a, lk) = self.comparison_contact(first, entries, bindings, logic)?;
            let (pos, b, rk) = self.comparison_contact(second, entries, bindings, join)?;
            let (values, kinds) = if reverse { (vec![b, a], vec![rk, lk]) } else { (vec![a, b], vec![lk, rk]) };
            (
                pos,
                operation.into(),
                vec!["Abl".to_owned(); 3],
                values,
                kinds,
            )
        } else {
            let Some(MilEntry::Instruction {
                position,
                kind,
                operation,
                logic_type,
                condition,
                operands,
                mut operand_types,
            }) = entries.next()
            else {
                return Err("missing ST comparison contact".into());
            };
            let [a, b] = operand_types.as_slice() else {
                return Err("invalid ST comparison contact types".into());
            };
            if kind != "lct"
                || logic_type != logic
                || condition != "a"
                || a != b
                || operands.len() != 2
                || !matches!(
                    (*op, operation.as_str(), a.as_str()),
                    (">", "GT", "Ar32" | "Ar64" | "A16s" | "A32s")
                        | ("<=", "LE", "Ar32" | "A16s" | "A32s")
                        | ("<", "LT", "Ar32" | "A16s" | "A32s")
                        | (">=", "GE", "Ar32" | "A16s" | "A32s")
                        | ("=", "EQ", "A16s" | "Ar32" | "A32s")
                        | ("<>", "NE", "A16s" | "Ar32" | "A32s")
                )
            {
                return Err(format!("ST comparison {op} differs from MIL {operation}"));
            }
            let (Expr::Leaf(left), Expr::Leaf(right)) = (left, right) else {
                return Err("expected scalar comparison operands".into());
            };
            let (left, lk) = left.source(&operands[0], a, bindings)?;
            let (right, rk) = right.source(&operands[1], a, bindings)?;
            operand_types.push("Abl".into());
            (
                position,
                operation,
                operand_types,
                vec![left, right],
                vec![lk, rk],
            )
        };
        self.arithmetic.operators.push(json!({"start":start,"end":end,"operator":op,"arity":2,"status":"bound","reason":"","position":position,"operation":operation,"operand_kinds":kinds,"result":"condition","operand_types":types}));
        Ok((position, node("binary", *start, *end, op, values), "condition"))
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
            if on_load(entries) {
                if !literal_on {
                    enabled(entries)?;
                }
                self.on = true;
            }
            let direct = matches!(entries.peek(),Some(MilEntry::Instruction {kind,operation,..}) if kind=="lct" && matches!(operation.as_str(),"GT"|"LT"|"GE"|"LE"|"EQ"|"NE"|"A"|"B"));
            let contacts = condition.is_boolean_contact_tree()
                && matches!(entries.peek(),Some(MilEntry::Instruction {kind,operation,logic_type,..}) if kind=="lct" && matches!(operation.as_str(),"A"|"B") && logic_type=="l");
            if !self.on && !direct {
                return Err("ST IF condition has no enabled predecessor".into());
            }
            let (begin, finish) = condition.range();
            let (load, value, kind, writer) = match &condition {
                Expr::Leaf(span) => {
                    let (load, saved) = load(entries)?;
                    let (value, kind) = span.source(&saved, "Abl", bindings)?;
                    (load, value, kind, 0)
                }
                expr if contacts => {
                    let (value, position, kind) = self.boolean_contacts(expr, entries, bindings, "l")?;
                    self.on = true;
                    (position, value, kind, position)
                }
                expr if direct => {
                    let (pos, value, _) = self.comparison_contact(expr, entries, bindings, "l")?;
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
