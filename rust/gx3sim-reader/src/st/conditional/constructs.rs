use super::*;

fn operation(
    entries: &mut Entries,
    expected: &str,
    types: [&str; 3],
) -> Result<(usize, Vec<String>)> {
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
            && operands.len() == 3
            && operand_types == types =>
        {
            Ok((position, operands))
        }
        _ => Err(format!("expected ST construct operation {expected}")),
    }
}

impl Statements {
    pub(super) fn while_loop(
        &mut self,
        text: &mut Source<'_>,
        entries: &mut Entries,
        bindings: &mut Bindings<'_>,
    ) -> Result<Value> {
        let start = text.keyword("WHILE")?;
        marker(entries, "StWhile")?;
        enabled(entries)?;
        self.on = true;
        let expr = Expr::parse(text, 0)?;
        let (begin, finish) = expr.range();
        let direct = matches!(entries.peek(),Some(MilEntry::Instruction{kind,..}) if kind=="lct");
        let (value, writer, load, gate, kind) = if direct {
            let (position, node) = self.comparison_contact(&expr, entries, bindings, true)?;
            (
                node,
                position,
                position,
                marker(entries, "StWhileDo")?,
                "condition",
            )
        } else {
            let value = self
                .arithmetic
                .bind(&expr, entries, bindings, "temporary")?;
            let (load, gate) = self.condition_marker(entries, &value.operand, "StWhileDo")?;
            (value.node, value.position, load, gate, "temporary")
        };
        text.keyword("DO")?;
        let (block, _) = self.block(text, entries, bindings)?;
        text.keyword("END_WHILE")?;
        let end = text.offset;
        marker(entries, "StEndWhile")?;
        text.punctuation(";")?;
        self.on = false;
        self.conditions.push(json!({"statement_start":start,"statement_end":end,"role":"while","start":begin,"end":finish,"status":"bound","reason":"","marker":gate,"load":load,"source_kind":kind,"writer":writer,"operand_type":"Abl"}));
        Ok(node("while", start, end, "", vec![value, block]))
    }

    fn condition_marker(
        &self,
        entries: &mut Entries,
        result: &str,
        marker_name: &str,
    ) -> Result<(usize, usize)> {
        let (load, operand) = load(entries)?;
        if result != operand || !self.arithmetic.is_bool_temp(result) {
            return Err("invalid ST construct condition temporary".into());
        }
        Ok((load, marker(entries, marker_name)?))
    }

    pub(super) fn word_for(
        &mut self,
        text: &mut Source<'_>,
        entries: &mut Entries,
        bindings: &mut Bindings<'_>,
    ) -> Result<Value> {
        let start = text.keyword("FOR")?;
        marker(entries, "StFor")?;
        let var = text.operand()?;
        text.punctuation(":=")?;
        let first = Expr::parse(text, 0)?;
        text.keyword("TO")?;
        let limit = Expr::parse(text, 0)?;
        let by = text.keyword("BY")?;
        let step = text.operand()?;
        text.keyword("DO")?;
        let (init, init_op, init_types, initial, init_status, init_kind, control, var_node) =
            match first {
                Expr::Leaf(first) => {
                    let (init, ops, types) = super::super::call_frame::move_entry(entries)?;
                    if types != ["A16", "A16"] {
                        return Err("FOR initial MOV is not a word".into());
                    }
                    let initial = first.constant(&ops[0], "A16")?;
                    let var_node = var.address(&ops[1], "A16", bindings)?.0;
                    (
                        init,
                        "MOV".to_owned(),
                        types,
                        initial,
                        "transfer",
                        "constant",
                        ops[1].clone(),
                        var_node,
                    )
                }
                expression => {
                    let result = self.arithmetic.bind(
                        &expression,
                        entries,
                        bindings,
                        "assignment_target",
                    )?;
                    if result.operation != "StSubOp" || result.types != ["A16s"; 3] {
                        return Err("unsupported FOR initial expression".into());
                    }
                    let var_node = var.address(&result.operand, "A16s", bindings)?.0;
                    (
                        result.position,
                        result.operation,
                        result.types,
                        result.node,
                        "operator",
                        "",
                        result.operand,
                        var_node,
                    )
                }
            };
        marker(entries, "StForBy")?;
        let (add, inc) = operation(entries, "StAddOp", ["A16s"; 3])?;
        if inc[0] != control || inc[2] != control {
            return Err("FOR increment control differs".into());
        }
        let stride = step.constant(&inc[1], "A16s")?;
        let compare_op = match step.raw.parse::<i16>() {
            Ok(value) if value > 0 => "StLeOp",
            Ok(value) if value < 0 => "StGeOp",
            _ => return Err("invalid ST FOR increment".into()),
        };
        marker(entries, "StForTo")?;
        let (begin, finish) = limit.range();
        let computed = if matches!(limit, Expr::Leaf(_)) {
            None
        } else {
            Some(
                self.arithmetic
                    .bind(&limit, entries, bindings, "temporary")?,
            )
        };
        let (compare, cmp) = operation(entries, compare_op, ["A16s", "A16s", "Abl"])?;
        if cmp[0] != control {
            return Err("FOR limit control differs".into());
        }
        let (last, limit_kind) = match (limit, computed) {
            (Expr::Leaf(limit), None) => limit.source(&cmp[1], "A16s", bindings)?,
            (_, Some(result)) if result.code == "A16s" && result.operand == cmp[1] => {
                (result.node, "temporary")
            }
            _ => return Err("FOR limit calculation differs".into()),
        };
        let (load, gate) = self.condition_marker(entries, &cmp[2], "StForDo")?;
        let (block, _) = self.block(text, entries, bindings)?;
        text.keyword("END_FOR")?;
        let end = text.offset;
        marker(entries, "StEndFor")?;
        text.punctuation(";")?;
        self.transfers.push(json!({"statement_start":start,"statement_end":end,"role":"for_init","start":var.start,"end":initial["end"],"status":init_status,"reason":"","position":init,"operation":init_op,"operand_types":init_types,"source_kind":init_kind}));
        for (role, range, pos, op, kind, result, types) in [
            (
                "for_step",
                (step.start, step.end()),
                add,
                "StAddOp",
                "constant",
                "control_variable",
                ["A16s"; 3],
            ),
            (
                "for_limit",
                (begin, finish),
                compare,
                compare_op,
                limit_kind,
                "temporary",
                ["A16s", "A16s", "Abl"],
            ),
        ] {
            self.constructs.push(json!({"statement_start":start,"statement_end":end,"role":role,"start":range.0,"end":range.1,"status":"bound","reason":"","position":pos,"operation":op,"operand_kinds":["control_variable",kind],"result":result,"operand_types":types}));
        }
        self.conditions.push(json!({"statement_start":start,"statement_end":end,"role":"for_limit","start":begin,"end":finish,"status":"bound","reason":"","marker":gate,"load":load,"source_kind":"temporary","writer":compare,"operand_type":"Abl"}));
        self.on = false;
        Ok(node(
            "for",
            start,
            end,
            "",
            vec![
                var_node,
                initial,
                last,
                node("for_step", by, step.end(), "BY", vec![stride]),
                block,
            ],
        ))
    }

    pub(super) fn word_case(
        &mut self,
        text: &mut Source<'_>,
        entries: &mut Entries,
        bindings: &mut Bindings<'_>,
    ) -> Result<Value> {
        let start = text.keyword("CASE")?;
        let selector = text.operand()?;
        text.keyword("OF")?;
        marker(entries, "StCase")?;
        let (copy, ops, types) = super::super::call_frame::move_entry(entries)?;
        if types != ["A16", "A16"] || ops[1] != "tl{id=_iid/0}" {
            return Err("unexpected ST case selector save".into());
        }
        let (value, kind) = selector.source(&ops[0], "A16", bindings)?;
        marker(entries, "StCaseOf")?;
        let mut parts = vec![value];
        let mut controls = Vec::new();
        text.spaces()?;
        while case_label(text) {
            let label = text.operand()?;
            text.punctuation(":")?;
            marker(entries, "StCaseIf")?;
            enabled(entries)?;
            self.on = true;
            let direct =
                matches!(entries.peek(),Some(MilEntry::Instruction{kind,..}) if kind=="lct");
            let (compare, constant, load, gate) = if direct {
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
                    unreachable!()
                };
                if kind != "lct"
                    || operation != "EQ"
                    || logic_type != "l"
                    || condition != "a"
                    || operand_types != ["A16s", "A16s"]
                    || operands.len() != 2
                    || operands[0] != ops[1]
                {
                    return Err("CASE label differs from equality contact".into());
                }
                (
                    position,
                    label.constant(&operands[1], "A16s")?,
                    position,
                    marker(entries, "StCaseThen")?,
                )
            } else {
                let (compare, cmp) = operation(entries, "StEqOp", ["A16s", "A16s", "Abl"])?;
                if cmp[0] != ops[1] {
                    return Err("CASE comparison selector differs".into());
                }
                let (load, gate) = self.condition_marker(entries, &cmp[2], "StCaseThen")?;
                (compare, label.constant(&cmp[1], "A16s")?, load, gate)
            };
            let (block, end) = self.block(text, entries, bindings)?;
            controls.push((label.start, label.end(), compare, load, gate, direct));
            parts.push(node(
                "case_branch",
                label.start,
                end,
                "",
                vec![
                    node("case_labels", label.start, label.end(), "", vec![constant]),
                    block,
                ],
            ));
        }
        if controls.is_empty() {
            return Err("unsupported ST CASE label list".into());
        }
        if text.word("ELSE") {
            let begin = text.keyword("ELSE")?;
            marker(entries, "StCaseElse")?;
            if on_load(entries) {
                enabled(entries)?;
            }
            self.on = true;
            let (block, end) = self.block(text, entries, bindings)?;
            parts.push(node("else_branch", begin, end, "", vec![block]));
        }
        text.keyword("END_CASE")?;
        let end = text.offset;
        marker(entries, "StEndCase")?;
        text.punctuation(";")?;
        self.transfers.push(json!({"statement_start":start,"statement_end":end,"role":"case_selector","start":selector.start,"end":selector.end(),"status":"transfer","reason":"","position":copy,"operation":"MOV","operand_types":types,"source_kind":kind}));
        for (begin, finish, compare, load, gate, direct) in controls {
            let kind = if direct { "condition" } else { "temporary" };
            let operation = if direct { "EQ" } else { "StEqOp" };
            self.constructs.push(json!({"statement_start":start,"statement_end":end,"role":"case_label","start":begin,"end":finish,"status":"bound","reason":"","position":compare,"operation":operation,"operand_kinds":["case_selector","constant"],"result":kind,"operand_types":["A16s","A16s","Abl"]}));
            self.conditions.push(json!({"statement_start":start,"statement_end":end,"role":"case_label","start":begin,"end":finish,"status":"bound","reason":"","marker":gate,"load":load,"source_kind":kind,"writer":compare,"operand_type":"Abl"}));
        }
        self.on = false;
        Ok(node("case", start, end, "", parts))
    }
}

pub(super) fn case_label(text: &Source<'_>) -> bool {
    let n = text.rest.bytes().take_while(u8::is_ascii_digit).count();
    n > 0 && text.rest[n..].trim_start().starts_with(':')
}
