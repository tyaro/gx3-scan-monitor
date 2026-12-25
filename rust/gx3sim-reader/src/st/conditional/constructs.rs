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
        }) if (kind.as_str(), condition.as_str()) == if expected.starts_with("Bit") { ("cl", "a") } else { ("m", "") }
            && operation == expected
            && logic_type.is_empty()
            && operands.len() == 3
            && operand_types == types =>
        {
            Ok((position, operands))
        }
        _ => Err(format!("expected ST construct operation {expected}")),
    }
}

/// A `FOR` read up to its increment.
struct ForHead<'a> {
    start: usize,
    by: usize,
    step: Span<'a>,
    step_operand: String,
    limit: Expr<'a>,
    control: String,
    var_node: Value,
    add: usize,
    first: Value,
    transfer: Value,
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
            let (position, node, _) = self.comparison_contact(&expr, entries, bindings, "l")?;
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
        let explicit_step = if text.word("BY") {
            Some((text.keyword("BY")?, text.operand()?))
        } else {
            None
        };
        let do_at = text.keyword("DO")?;
        let (init, init_op, init_types, initial, init_status, init_kind, control, var_node) =
            match first {
                Expr::Leaf(first) => {
                    let index = self.arithmetic.calculated_indexes(&first, entries, bindings)?;
                    let (init, ops, types) = super::super::call_frame::move_entry(entries)?;
                    if types != ["A16", "A16"] {
                        return Err("FOR initial MOV is not a word".into());
                    }
                    self.arithmetic.still_hold(&index)?;
                    let (initial, kind) = first.source(&ops[0], "A16", bindings)?;
                    let var_node = var.address(&ops[1], "A16", bindings)?.0;
                    (
                        init,
                        "MOV".to_owned(),
                        types,
                        initial,
                        "transfer",
                        kind,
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
                    if result.types != ["A16s"; 3] {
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
        let explicit_step = match explicit_step {
            Some((by, step)) if !inc[1].starts_with("c{") => {
                let transfer = json!({"statement_start":start,"role":"for_init","start":var.start,"end":initial["end"],"status":init_status,"reason":"","position":init,"operation":init_op,"operand_types":init_types,"source_kind":init_kind});
                let step_operand = inc[1].clone();
                let head = ForHead { start, by, step, step_operand, limit, control, var_node, add, first: initial, transfer };
                return self.for_by_value(head, text, entries, bindings);
            }
            step => step,
        };
        let (by, step_start, step_end, step_text, stride, stride_value) = match explicit_step {
            Some((by, step)) => (
                by,
                step.start,
                step.end(),
                "BY",
                step.constant(&inc[1], "A16s")?,
                step.raw.parse::<i16>(),
            ),
            None => {
                Span::new(do_at, "1").constant(&inc[1], "A16s")?;
                (
                    do_at,
                    do_at,
                    do_at + 2,
                    "",
                    node("implicit_step", do_at, do_at + 2, "1", vec![]),
                    Ok(1),
                )
            }
        };
        let compare_op = match stride_value {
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
            (_, Some(result)) if matches!(result.code.as_str(), "A16" | "A16s") && result.operand == cmp[1] => {
                self.arithmetic.used(&result, compare, compare_op, begin, finish);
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
                (step_start, step_end),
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
                node("for_step", by, step_end, step_text, vec![stride]),
                block,
            ],
        ))
    }

    /// `BY` with a label. The sign of the step is not known when the program is converted, so GX Works3
    /// compares the control variable both ways: `0 < step AND control <= limit OR 0 >= step AND control >= limit`.
    /// Array elements are first copied to temporaries, the limit before the step.
    fn for_by_value(
        &mut self,
        head: ForHead<'_>,
        text: &mut Source<'_>,
        entries: &mut Entries,
        bindings: &mut Bindings<'_>,
    ) -> Result<Value> {
        let ForHead { start, by, step, step_operand, limit, control, var_node, add, first, mut transfer } = head;
        marker(entries, "StForTo")?;
        let (begin, finish) = limit.range();
        // The temporary that holds the limit, with the operation that wrote it.
        let mut held = None;
        let mut last = None;
        match &limit {
            Expr::Leaf(limit) => {
                if let Some((position, source, temporary)) = self.copied(entries, |to| to != step_operand)? {
                    last = Some(limit.source(&source, "A16", bindings)?);
                    held = Some((temporary, position));
                }
            }
            Expr::Call(..) => return Err("unsupported FOR limit call with a BY label".into()),
            limit => {
                let result = self.arithmetic.bind(limit, entries, bindings, "temporary")?;
                if result.code != "A16s" {
                    return Err("FOR limit calculation differs".into());
                }
                last = Some((result.node, "temporary"));
                held = Some((result.operand, result.position));
            }
        }
        let copy = self.copied(entries, |to| to == step_operand)?;
        let (step_node, step_kind) = match &copy {
            Some((_, source, _)) => (step.source(source, "A16", bindings)?.0, "temporary"),
            None => step.source(&step_operand, "A16s", bindings)?,
        };
        let (up, up_at, to) = self.for_direction(entries, "StLtOp", "StLeOp", &control, &step_operand)?;
        let (down, down_at, down_to) = self.for_direction(entries, "StGeOp", "StGeOp", &control, &step_operand)?;
        if to != down_to
            || held.is_some_and(|(temporary, position)| temporary != to || !self.arithmetic.written_at(&temporary, position))
        {
            return Err("FOR limit differs from the comparisons".into());
        }
        let (last, limit_kind) = match (last, &limit) {
            (Some(last), _) => last,
            (None, Expr::Leaf(limit)) => limit.source(&to, "A16s", bindings)?,
            _ => return Err("missing FOR limit".into()),
        };
        let (joined, either) = operation(entries, "BitOrOp", ["Abl"; 3])?;
        if either[0] != up
            || either[1] != down
            || !self.arithmetic.written_at(&up, up_at)
            || !self.arithmetic.written_at(&down, down_at)
        {
            return Err("FOR limit comparisons are joined differently".into());
        }
        let (load, gate) = self.condition_marker(entries, &either[2], "StForDo")?;
        self.arithmetic.wrote(&either[2], joined);
        let (block, _) = self.block(text, entries, bindings)?;
        // The increment after the body reads the copy that was made before it.
        if copy.is_some_and(|(position, _, temporary)| !self.arithmetic.written_at(&temporary, position)) {
            return Err("FOR step was overwritten before use".into());
        }
        text.keyword("END_FOR")?;
        let end = text.offset;
        marker(entries, "StEndFor")?;
        text.punctuation(";")?;
        transfer["statement_end"] = json!(end);
        self.transfers.push(transfer);
        self.constructs.push(json!({"statement_start":start,"statement_end":end,"role":"for_step","start":step.start,"end":step.end(),"status":"bound","reason":"","position":add,"operation":"StAddOp","operand_kinds":["control_variable",step_kind],"result":"control_variable","operand_types":["A16s","A16s","A16s"]}));
        self.constructs.push(json!({"statement_start":start,"statement_end":end,"role":"for_limit","start":begin,"end":finish,"status":"bound","reason":"","position":joined,"operation":"BitOrOp","operand_kinds":["control_variable",limit_kind],"result":"temporary","operand_types":["A16s","A16s","Abl"]}));
        self.conditions.push(json!({"statement_start":start,"statement_end":end,"role":"for_limit","start":begin,"end":finish,"status":"bound","reason":"","marker":gate,"load":load,"source_kind":"temporary","writer":joined,"operand_type":"Abl"}));
        self.on = false;
        let by = node("for_step", by, step.end(), "BY", vec![step_node]);
        Ok(node("for", start, end, "", vec![var_node, first, last, by, block]))
    }

    /// A word copied to an accepted INT temporary, as (position, source, temporary).
    fn copied(
        &mut self,
        entries: &mut Entries,
        accepted: impl Fn(&str) -> bool,
    ) -> Result<Option<(usize, String, String)>> {
        match entries.peek() {
            Some(MilEntry::Instruction { operation, operands, .. })
                if operation == "MOV" && operands.last().is_some_and(|to| accepted(to)) => {}
            _ => return Ok(None),
        }
        let (position, mut operands, types) = super::super::call_frame::move_entry(entries)?;
        let temporary = operands.pop().unwrap_or_default();
        if types != ["A16", "A16"] || !self.arithmetic.holds(&temporary, "A16s") {
            return Err("FOR range is not copied to an INT temporary".into());
        }
        self.arithmetic.wrote(&temporary, position);
        Ok(Some((position, operands.pop().unwrap_or_default(), temporary)))
    }

    /// `0 < step AND control <= limit`, or the same for the other direction, as (temporary, position, limit).
    fn for_direction(
        &mut self,
        entries: &mut Entries,
        sign: &str,
        compare: &str,
        control: &str,
        step: &str,
    ) -> Result<(String, usize, String)> {
        let (signed_at, signed) = operation(entries, sign, ["A16s", "A16s", "Abl"])?;
        self.arithmetic.wrote(&signed[2], signed_at);
        let (compared_at, compared) = operation(entries, compare, ["A16s", "A16s", "Abl"])?;
        self.arithmetic.wrote(&compared[2], compared_at);
        let (position, both) = operation(entries, "BitAndOp", ["Abl"; 3])?;
        if signed[..2] != ["c{s=K_1:v=0:si=s}", step]
            || compared[0] != control
            || both[..2] != [signed[2].as_str(), compared[2].as_str()]
            || !self.arithmetic.written_at(&signed[2], signed_at)
            || ![&signed[2], &compared[2], &both[2]].into_iter().all(|temporary| self.arithmetic.is_bool_temp(temporary))
        {
            return Err("FOR limit comparison differs".into());
        }
        self.arithmetic.wrote(&both[2], position);
        Ok((both[2].clone(), position, compared[1].clone()))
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
            let mut labels = vec![text.operand()?];
            text.spaces()?;
            while text.rest.starts_with(',') {
                text.punctuation(",")?;
                labels.push(text.operand()?);
                text.spaces()?;
            }
            let label_start = labels[0].start;
            let label_end = labels.last().unwrap().end();
            text.punctuation(":")?;
            marker(entries, "StCaseIf")?;
            enabled(entries)?;
            self.on = true;
            let direct =
                matches!(entries.peek(),Some(MilEntry::Instruction{kind,..}) if kind=="lct");
            let mut constants = Vec::new();
            let mut matches = Vec::new();
            let gate = if direct {
                for (index, label) in labels.iter().enumerate() {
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
                        || logic_type != if index == 0 { "l" } else { "o" }
                        || condition != "a"
                        || operand_types != ["A16s", "A16s"]
                        || operands.len() != 2
                        || operands[0] != ops[1]
                    {
                        return Err("CASE label differs from equality contact".into());
                    }
                    constants.push(label.constant(&operands[1], "A16s")?);
                    matches.push((label.start, label.end(), position, position));
                }
                marker(entries, "StCaseThen")?
            } else {
                let [label] = labels.as_slice() else {
                    return Err("multiple ST CASE labels require equality contacts".into());
                };
                let (compare, cmp) = operation(entries, "StEqOp", ["A16s", "A16s", "Abl"])?;
                if cmp[0] != ops[1] {
                    return Err("CASE comparison selector differs".into());
                }
                let (load, gate) = self.condition_marker(entries, &cmp[2], "StCaseThen")?;
                constants.push(label.constant(&cmp[1], "A16s")?);
                matches.push((label.start, label.end(), compare, load));
                gate
            };
            let (block, end) = self.block(text, entries, bindings)?;
            controls.extend(
                matches
                    .into_iter()
                    .map(|(start, end, compare, load)| (start, end, compare, load, gate, direct)),
            );
            parts.push(node(
                "case_branch",
                label_start,
                end,
                "",
                vec![
                    node("case_labels", label_start, label_end, "", constants),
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
    n > 0 && text.rest[n..].trim_start().starts_with([':', ','])
}
