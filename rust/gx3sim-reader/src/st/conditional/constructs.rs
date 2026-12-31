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
            self.contact_condition(&expr, entries, bindings, "StWhileDo")?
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

    pub(super) fn repeat_loop(
        &mut self,
        text: &mut Source<'_>,
        entries: &mut Entries,
        bindings: &mut Bindings<'_>,
    ) -> Result<Value> {
        let start = text.keyword("REPEAT")?;
        marker(entries, "StRepeat")?;
        self.on = false;
        let (block, _) = self.block(text, entries, bindings)?;
        text.keyword("UNTIL")?;
        marker(entries, "StUntil")?;
        // After a block, such as `END_IF; UNTIL`, the condition starts with the SM400 contact.
        if !self.on && on_load(entries) {
            enabled(entries)?;
            self.on = true;
        }
        let expr = Expr::parse(text, 0)?;
        let (begin, finish) = expr.range();
        let direct = matches!(entries.peek(),Some(MilEntry::Instruction{kind,..}) if kind=="lct");
        let (value, writer, load, gate, kind) = if direct {
            self.contact_condition(&expr, entries, bindings, "StEndRepeat")?
        } else {
            let value = self.arithmetic.bind(&expr, entries, bindings, "temporary")?;
            let (load, gate) = self.condition_marker(entries, &value.operand, "StEndRepeat")?;
            (value.node, value.position, load, gate, "temporary")
        };
        text.keyword("END_REPEAT")?;
        let end = text.offset;
        text.punctuation(";")?;
        self.on = false;
        self.conditions.push(json!({"statement_start":start,"statement_end":end,"role":"repeat","start":begin,"end":finish,"status":"bound","reason":"","marker":gate,"load":load,"source_kind":kind,"writer":writer,"operand_type":"Abl"}));
        Ok(node("repeat", start, end, "", vec![block, value]))
    }

    /// The value, its writer, the contact, the marker and the kind. A single bit has no operator
    /// that writes a result.
    fn contact_condition(
        &mut self,
        expr: &Expr<'_>,
        entries: &mut Entries,
        bindings: &mut Bindings<'_>,
        marker_name: &str,
    ) -> Result<(Value, usize, usize, usize, &'static str)> {
        let (position, value, kind) = self.contacts(expr, entries, bindings)?;
        let writer = if matches!(expr, Expr::Leaf(_)) { 0 } else { position };
        Ok((value, writer, position, marker(entries, marker_name)?, kind))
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
                // The result of a function goes to a temporary of its own first.
                call @ Expr::Call(..) => {
                    let (begin, finish) = call.range();
                    let result = self.arithmetic.bind(&call, entries, bindings, "temporary")?;
                    let (init, ops, types) = super::super::call_frame::move_entry(entries)?;
                    if types != ["A16", "A16"] || ops[0] != result.operand || result.code != "A16" {
                        return Err("FOR initial MOV differs from the result of its call".into());
                    }
                    self.arithmetic.used(&result, init, "MOV", begin, finish);
                    let var_node = var.address(&ops[1], "A16", bindings)?.0;
                    (init, "MOV".to_owned(), types, result.node, "transfer", "temporary", ops[1].clone(), var_node)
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
        // An array element, a structure member or a device is copied to a temporary before every comparison.
        let mut held = None;
        let computed = if let Expr::Leaf(limit) = &limit {
            let index = self.arithmetic.calculated_indexes(limit, entries, bindings)?;
            held = self.copied(entries, |to| to.starts_with("tl{"))?;
            self.arithmetic.still_hold(&index)?;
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
            (Expr::Leaf(limit), None) => match held {
                Some((_, source, temporary)) if temporary == cmp[1] => limit.source(&source, "A16", bindings)?,
                Some(_) => return Err("FOR limit differs from the comparison".into()),
                None => limit.source(&cmp[1], "A16s", bindings)?,
            },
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
        let selector = Expr::parse(text, 0)?;
        text.keyword("OF")?;
        marker(entries, "StCase")?;
        let (begin, finish) = selector.range();
        let (copy, operation, types, value, status, kind, saved) = match selector {
            Expr::Leaf(selector) => {
                let index = self.arithmetic.calculated_indexes(&selector, entries, bindings)?;
                let (copy, mut ops, types) = super::super::call_frame::move_entry(entries)?;
                if types != ["A16", "A16"] {
                    return Err("ST CASE selector is not a word".into());
                }
                self.arithmetic.still_hold(&index)?;
                let (value, kind) = selector.source(&ops[0], "A16", bindings)?;
                (copy, "MOV".to_owned(), types, value, "transfer", kind, ops.swap_remove(1))
            }
            // The result of a function goes to a temporary of its own first.
            call @ Expr::Call(..) => {
                let result = self.arithmetic.bind(&call, entries, bindings, "temporary")?;
                let (copy, mut ops, types) = super::super::call_frame::move_entry(entries)?;
                if types != ["A16", "A16"] || ops[0] != result.operand || result.code != "A16" {
                    return Err("ST CASE selector differs from the result of its call".into());
                }
                self.arithmetic.used(&result, copy, "MOV", begin, finish);
                (copy, "MOV".to_owned(), types, result.node, "transfer", "temporary", ops.swap_remove(1))
            }
            expression => {
                let result = self.arithmetic.bind(&expression, entries, bindings, "assignment_target")?;
                if result.types != ["A16s"; 3] {
                    return Err("unsupported ST CASE selector expression".into());
                }
                (result.position, result.operation, result.types, result.node, "operator", "", result.operand)
            }
        };
        if saved != "tl{id=_iid/0}" {
            return Err("unexpected ST case selector save".into());
        }
        marker(entries, "StCaseOf")?;
        let mut parts = vec![value];
        let mut controls = Vec::new();
        text.spaces()?;
        while case_label(text) {
            let mut labels = vec![CaseLabel::parse(text)?];
            text.spaces()?;
            while text.rest.starts_with(',') {
                text.punctuation(",")?;
                labels.push(CaseLabel::parse(text)?);
                text.spaces()?;
            }
            let label_start = labels[0].range().0;
            let label_end = labels[labels.len() - 1].range().1;
            text.punctuation(":")?;
            marker(entries, "StCaseIf")?;
            enabled(entries)?;
            self.on = true;
            let direct =
                matches!(entries.peek(),Some(MilEntry::Instruction{kind,..}) if kind=="lct");
            let (matches, gate) = if direct {
                let mut matches = Vec::new();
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
                        || operands[0] != saved
                    {
                        return Err("CASE label differs from equality contact".into());
                    }
                    let CaseLabel { low, high: None } = label else {
                        return Err("ST CASE range differs from equality contact".into());
                    };
                    let (value, kind) = low.case_value(&operands[1], bindings)?;
                    matches.push(CaseMatch { value, kinds: vec![kind], position, load: position, writer: position });
                }
                (matches, marker(entries, "StCaseThen")?)
            } else {
                self.case_matches(&labels, &saved, entries, bindings)?
            };
            let (block, end) = self.block(text, entries, bindings)?;
            let constants = matches.iter().map(|m| m.value.clone()).collect();
            controls.extend(matches.into_iter().map(|m| (m, gate, direct)));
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
        self.transfers.push(json!({"statement_start":start,"statement_end":end,"role":"case_selector","start":begin,"end":finish,"status":status,"reason":"","position":copy,"operation":operation,"operand_types":types,"source_kind":kind}));
        for (label, gate, direct) in controls {
            let kind = if direct { "condition" } else { "temporary" };
            let (begin, finish) = (&label.value["start"], &label.value["end"]);
            let operation = match label.kinds.len() {
                1 if direct => "EQ",
                1 => "StEqOp",
                _ => "BitAndOp",
            };
            let kinds: Vec<_> = std::iter::once("case_selector").chain(label.kinds).collect();
            self.constructs.push(json!({"statement_start":start,"statement_end":end,"role":"case_label","start":begin,"end":finish,"status":"bound","reason":"","position":label.position,"operation":operation,"operand_kinds":kinds,"result":kind,"operand_types":["A16s","A16s","Abl"]}));
            self.conditions.push(json!({"statement_start":start,"statement_end":end,"role":"case_label","start":begin,"end":finish,"status":"bound","reason":"","marker":gate,"load":label.load,"source_kind":kind,"writer":label.writer,"operand_type":"Abl"}));
        }
        self.on = false;
        Ok(node("case", start, end, "", parts))
    }

    /// The comparisons of one branch, up to its `StCaseThen`. GX Works3 does not keep the written order of the
    /// labels (a range comes before a single value), so each comparison is matched to a label that is still free.
    /// The joined result has to cover every label.
    fn case_matches(
        &mut self,
        labels: &[CaseLabel<'_>],
        selector: &str,
        entries: &mut Entries,
        bindings: &mut Bindings<'_>,
    ) -> Result<(Vec<CaseMatch>, usize)> {
        let word = ["A16s", "A16s", "Abl"];
        let mut matches: Vec<Option<CaseMatch>> = labels.iter().map(|_| None).collect();
        // The labels that each temporary stands for, with the position that wrote it.
        let mut covers: std::collections::BTreeMap<String, (usize, Vec<usize>)> = Default::default();
        loop {
            let name = match entries.peek() {
                Some(MilEntry::Instruction { operation, .. }) => operation.clone(),
                _ => return Err("missing ST CASE comparison".into()),
            };
            let (position, temporary, covered) = match name.as_str() {
                "StEqOp" => {
                    let (position, mut ops) = operation(entries, "StEqOp", word)?;
                    if ops[0] != selector {
                        return Err("CASE comparison selector differs".into());
                    }
                    let mut found = None;
                    for (index, label) in labels.iter().enumerate() {
                        if let (None, CaseLabel { low, high: None }) = (&matches[index], label) {
                            if let Ok((value, kind)) = low.case_value(&ops[1], bindings) {
                                found = Some((index, value, vec![kind]));
                                break;
                            }
                        }
                    }
                    let (index, value, kinds) = found.ok_or("CASE label differs from its comparison")?;
                    matches[index] = Some(CaseMatch { value, kinds, position, load: 0, writer: 0 });
                    (position, ops.swap_remove(2), vec![index])
                }
                "StLeOp" => {
                    let (_, above) = operation(entries, "StLeOp", word)?;
                    let (_, below) = operation(entries, "StLeOp", word)?;
                    let (position, mut both) = operation(entries, "BitAndOp", ["Abl"; 3])?;
                    if above[1] != selector
                        || below[0] != selector
                        || above[2] == below[2]
                        || both[..2] != [above[2].as_str(), below[2].as_str()]
                        || !self.arithmetic.is_bool_temp(&above[2])
                        || !self.arithmetic.is_bool_temp(&below[2])
                    {
                        return Err("CASE range comparison differs".into());
                    }
                    covers.remove(&above[2]);
                    covers.remove(&below[2]);
                    let mut found = None;
                    for (index, label) in labels.iter().enumerate() {
                        if let (None, CaseLabel { low, high: Some(high) }) = (&matches[index], label) {
                            let low = low.case_value(&above[0], bindings);
                            let high = high.case_value(&below[1], bindings);
                            if let (Ok((low, low_kind)), Ok((high, high_kind))) = (low, high) {
                                let (start, end) = label.range();
                                let value = node("case_range", start, end, "..", vec![low, high]);
                                found = Some((index, value, vec![low_kind, high_kind]));
                                break;
                            }
                        }
                    }
                    let (index, value, kinds) = found.ok_or("CASE range differs from its comparison")?;
                    matches[index] = Some(CaseMatch { value, kinds, position, load: 0, writer: 0 });
                    (position, both.swap_remove(2), vec![index])
                }
                "BitOrOp" => {
                    let (position, mut either) = operation(entries, "BitOrOp", ["Abl"; 3])?;
                    let mut joined = Vec::new();
                    for side in &either[..2] {
                        joined.extend(covers.remove(side).ok_or("CASE comparisons are joined differently")?.1);
                    }
                    (position, either.swap_remove(2), joined)
                }
                _ => break,
            };
            if !self.arithmetic.is_bool_temp(&temporary) {
                return Err("invalid ST CASE temporary".into());
            }
            self.arithmetic.wrote(&temporary, position);
            covers.insert(temporary, (position, covered));
        }
        // Every label is in `covers` at most once, so the count tells that none is missing.
        let Some((result, (writer, _))) = covers.iter().find(|(_, (_, covered))| covered.len() == labels.len()) else {
            return Err("CASE comparisons do not cover every label".into());
        };
        let (load, gate) = self.condition_marker(entries, result, "StCaseThen")?;
        let matches = matches.into_iter().flatten().map(|found| CaseMatch { load, writer: *writer, ..found }).collect();
        Ok((matches, gate))
    }
}

/// One value of a `CASE` branch, or a range as in `FIRST..LAST`.
struct CaseLabel<'a> {
    low: Span<'a>,
    high: Option<Span<'a>>,
}

struct CaseMatch {
    value: Value,
    kinds: Vec<&'static str>,
    position: usize,
    load: usize,
    writer: usize,
}

impl<'a> CaseLabel<'a> {
    fn parse(text: &mut Source<'a>) -> Result<Self> {
        let low = Self::value(text)?;
        text.spaces()?;
        let high = if text.rest.starts_with("..") {
            text.skip(2);
            Some(Self::value(text)?)
        } else {
            None
        };
        Ok(Self { low, high })
    }
    fn value(text: &mut Source<'a>) -> Result<Span<'a>> {
        text.spaces()?;
        let length = case_value_length(text.rest);
        if length == 0 {
            return Err(format!("ST位置{}のCASEの値が未対応", text.offset));
        }
        let value = Span::new(text.offset, &text.rest[..length]);
        text.skip(length);
        Ok(value)
    }
    fn range(&self) -> (usize, usize) {
        (self.low.start, self.high.as_ref().unwrap_or(&self.low).end())
    }
}

impl Span<'_> {
    /// A number or a constant label.
    fn case_value(&self, saved: &str, bindings: &mut Bindings<'_>) -> Result<(Value, &'static str)> {
        if !saved.starts_with("c{") && !saved.starts_with("_lid/") {
            return Err("unsupported ST CASE value".into());
        }
        self.source(saved, "A16s", bindings)
    }
}

/// The length of a number or a name. `..` is not a part of it.
fn case_value_length(text: &str) -> usize {
    text.char_indices()
        .take_while(|&(index, ch)| {
            ch.is_alphanumeric()
                || !ch.is_ascii() && !ch.is_whitespace()
                || matches!(ch, '_' | '#')
                || ch == '-' && (index == 0 || text[..index].ends_with('#'))
        })
        .last()
        .map_or(0, |(index, ch)| index + ch.len_utf8())
}

/// A value of `CASE` starts here: nothing else is followed by `:` (without `=`), `,` or `..`, except a device
/// with a type, as in `D0:U := 5`.
pub(super) fn case_label(text: &Source<'_>) -> bool {
    let (name, after) = text.rest.split_at(case_value_length(text.rest));
    let rest = after.trim_start();
    if name.is_empty() {
        return false;
    }
    match rest.strip_prefix(':') {
        Some(rest) => !rest.starts_with('=') && !(is_device(name) && has_type(after)),
        None => rest.starts_with(',') || rest.starts_with(".."),
    }
}

/// `D0`, or `ZR0LZ0` and `D0Z1` with an index register.
fn is_device(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    let base = name
        .rsplit_once('Z')
        .filter(|(_, index)| !index.is_empty() && index.bytes().all(|digit| digit.is_ascii_digit()))
        .map(|(base, _)| base.strip_suffix('L').unwrap_or(base));
    crate::device::parse(&name).is_some() || base.is_some_and(|base| crate::device::parse(base).is_some())
}

/// `:U :=`
fn has_type(after: &str) -> bool {
    let Some(rest) = after.strip_prefix(':') else {
        return false;
    };
    let target = rest.trim_start_matches(|ch: char| ch.is_ascii_alphabetic());
    let suffix = rest[..rest.len() - target.len()].to_ascii_uppercase();
    matches!(suffix.as_str(), "U" | "D" | "UD" | "E" | "ED") && target.trim_start().starts_with(":=")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_case_value_is_told_from_a_statement() {
        let label = |rest| case_label(&Source { rest, offset: 0 });
        for text in ["1: X := 2;", "1:X := 2;", "-1 : ;", "INT#-5:", "3, 4:", "2..5:", "FIRST:X := 1;", "FIRST..LAST:", "最初 , 5:", "D_1:U := 1;", "FIRST1:U := 1;", "D1:X := 1;"] {
            assert!(label(text), "{text}");
        }
        for text in ["X := 2;", "X:=2;", "D0:U := 5;", "W1F:UD:=5;", "ZR0LZ0:D := 5;", "D0Z1:e := 1.5;", "D0 := 5;", "LIST[1] := 2;", "WORK.A := 2;", "TIMER1(IN := X);", "RETURN;", ";", ""] {
            assert!(!label(text), "{text}");
        }
    }

    #[test]
    fn a_range_is_read_as_two_values() {
        for (rest, low, high) in [("2..FIRST:", "2", Some("FIRST")), ("LAST .. -1,", "LAST", Some("-1")), ("7:", "7", None)] {
            let mut text = Source { rest, offset: 0 };
            let label = CaseLabel::parse(&mut text).unwrap();
            assert_eq!((label.low.raw, label.high.as_ref().map(|high| high.raw)), (low, high));
        }
    }
}
