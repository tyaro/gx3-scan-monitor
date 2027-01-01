//! Positional external procedure calls with uniquely declared scalar ports.
use super::conditional::{enabled, Entries};
use super::expression::{Arithmetic, Expr};
use super::*;
mod project_fb;

pub(super) fn move_entry(entries: &mut Entries) -> Result<(usize, Vec<String>, Vec<String>)> {
    match entries.next() {
        Some(MilEntry::Instruction {
            position,
            kind,
            operation,
            logic_type,
            condition,
            operands,
            operand_types,
        }) if kind == "cl"
            && operation == "MOV"
            && logic_type.is_empty()
            && condition == "a"
            && operands.len() == 2
            && operand_types.len() == 2
            && operand_types[0] == operand_types[1] =>
        {
            Ok((position, operands, operand_types))
        }
        other => Err(format!("expected typed scalar ST MOV, found {other:?}")),
    }
}

pub(super) fn note(entries: &mut Entries, expected: &str) -> Result<usize> {
    match entries.next() {
        Some(MilEntry::Annotation {
            key,
            parameters,
            position,
        }) if key == expected && parameters.is_empty() => Ok(position),
        other => Err(format!("expected ST call annotation {expected}, found {other:?}")),
    }
}

fn expression_argument<'a>(
    text: &mut Source<'a>,
    entries: &mut Entries,
    bindings: &mut Bindings<'_>,
    arithmetic: &mut Arithmetic,
) -> Result<(Span<'a>, Option<super::expression::Output>)> {
    text.spaces()?;
    let start = text.offset;
    let source = text.rest;
    let expression = Expr::parse(text, 0)?;
    let mut index = super::expression::Calculated::default();
    if let Expr::Leaf(span) = &expression {
        index = arithmetic.calculated_indexes(span, entries, bindings)?;
    }
    arithmetic.still_hold(&index)?;
    let length = source
        .char_indices()
        .nth(expression.range().1 - start)
        .map_or(source.len(), |(i, _)| i);
    let computed = if matches!(expression, Expr::Leaf(_)) {
        None
    } else {
        Some(arithmetic.bind(&expression, entries, bindings, "temporary")?)
    };
    Ok((Span::new(start, &source[..length]), computed))
}

/// The argument whose calculated value the MOV at `at` passes, and the instruction that wrote the value.
/// A port that takes any word also takes a signed or an unsigned one.
fn computed_input(
    span: &Span<'_>,
    result: super::expression::Output,
    actual: &str,
    code: &str,
    at: usize,
    arithmetic: &mut Arithmetic,
) -> Result<(Value, Value)> {
    let typed = result.code == code
        || matches!(result.code.as_str(), "A16s" | "A16u") && code == "A16"
        || matches!(result.code.as_str(), "A32s" | "A32u") && code == "A32";
    if !typed || result.operand != actual {
        return Err("ST procedure input expression differs from its saved MOV".into());
    }
    arithmetic.used(&result, at, "MOV", span.start, span.end());
    let written = super::expression::written(&result.node);
    let source = json!([result.position, result.operation, written["start"], written["end"]]);
    Ok((result.node, source))
}

/// `OUT_T(EN, timer, setting);` and `OUT_C(EN, counter, setting);`: the timer or counter label is
/// an input, and there is no output. The coil of a label, `tHold.C`, and of a device, `TC100`, are bits.
fn timer_coil(
    callee: Span<'_>,
    text: &mut Source<'_>,
    entries: &mut Entries,
    bindings: &mut Bindings<'_>,
    arithmetic: &mut Arithmetic,
) -> Result<(Value, Value)> {
    let symbols = bindings.symbols.ok_or("missing ST call declarations")?;
    text.punctuation("(")?;
    let (enable, enable_result) = expression_argument(text, entries, bindings, arithmetic)?;
    text.punctuation(",")?;
    let timer = text.operand()?;
    text.punctuation(",")?;
    let (setting, setting_result) = expression_argument(text, entries, bindings, arithmetic)?;
    text.punctuation(")")?;
    let end = text.offset;
    let first = note(entries, "@FE/FUN_START")?;
    let moves = [move_entry(entries)?, move_entry(entries)?, move_entry(entries)?];
    let (position, pou) = external_call(entries, symbols)?;
    let last = note(entries, "@FE/FUN_END")?;
    let table = moves[0].1[1]
        .strip_prefix("_lid/")
        .and_then(|r| r.strip_suffix("/-2"))
        .ok_or("ST call has no EN")?
        .to_owned();
    let header = symbols
        .declaration(&format!("_lid/{table}/-1"))
        .ok_or("ST function table has no header")?;
    if !header.name.eq_ignore_ascii_case(callee.raw) {
        return Err("ST function header differs from source".into());
    }
    let mut args = vec![];
    let mut nodes = vec![node("name", callee.start, callee.end(), callee.raw, vec![])];
    // The library has a form with a 32-bit setting, for the long timers and counters.
    let double = moves[2].2[0] == "A32";
    let ports = [
        (enable, enable_result, -2, "Abl", 0),
        (timer, None, 1, if moves[1].2[0] == "Abl" { "Abl" } else { "Ast" }, 201),
        (setting, setting_result, 2, if double { "A32" } else { "A16" }, 212),
    ];
    for (i, ((span, computed, row, code, type_id), (at, ops, types))) in
        ports.into_iter().zip(moves).enumerate()
    {
        let formal = format!("_lid/{table}/{row}");
        let (formal_name, class) = if row == -2 {
            ("EN", "")
        } else {
            let f = symbols.declaration(&formal).ok_or("missing ST formal")?;
            if f.type_id != type_id || f.class != "VAR_INPUT" {
                return Err(format!("ST procedure formal class or type mismatch: {} {}", f.class, f.type_id));
            }
            (f.name.as_str(), f.class.as_str())
        };
        let actual = &ops[0];
        if ops[1] != formal || types[0] != code {
            return Err(format!("ST procedure port MOV mismatch: {}", span.raw));
        }
        let (value, source) = if let Some(result) = computed {
            computed_input(&span, result, actual, code, at, arithmetic)?
        } else if row == 1 && code == "Abl" {
            let refused = || format!("{} に書けるのはタイマ・カウンタだけ: {}", header.name, span.raw);
            let name = span.raw.to_ascii_uppercase();
            let value = if let Some((area, expected)) = super::timer_device(&name) {
                if !matches!(area, "TC" | "CC") || *actual != expected {
                    return Err(refused());
                }
                bindings.devices.insert((span.start, span.end(), expected));
                node("name", span.start, span.end(), span.raw, vec![])
            } else {
                // The members of a timer label are S, C and N. Only a plain label, not an element or a member.
                let owner = actual
                    .strip_prefix("I{b=l{id=")
                    .and_then(|path| path.strip_suffix("/2}}"))
                    .and_then(|path| path.split_once("}:m=pl{id="))
                    .and_then(|(owner, _)| symbols.declaration(owner));
                if !name.ends_with(".C") || !owner.is_some_and(|label| !label.array && matches!(label.type_id, 12..=17)) {
                    return Err(refused());
                }
                span.source(actual, code, bindings)?.0
            };
            (value, json!([]))
        } else if row == 1 {
            // Only a plain timer or counter label, not a device or an element.
            if !symbols.declaration(actual).is_some_and(|label| {
                !label.array && matches!(label.type_id, 12..=17) && bindings.resolves(span.raw, label)
            }) {
                return Err(format!("{} に書けるのはタイマ・カウンタのラベルだけ: {}", header.name, span.raw));
            }
            bindings.labels.insert((span.start, span.end(), actual.clone()));
            (node("name", span.start, span.end(), span.raw, vec![]), json!([]))
        } else {
            (span.source(actual, code, bindings)?.0, json!([]))
        };
        nodes.push(node("argument", span.start, span.end(), "", vec![value]));
        args.push(json!({"index":i,"kind":"argument","formal_name_written":"","start":span.start,"end":span.end(),"direction":"input","formal_row":row,"formal_name":formal_name,"formal_class":class,"move_position":at,"actual_operand":actual,"actual_source":source,"move_types":types}));
    }
    let binding = json!({"start":callee.start,"end":end,"callee":header.name,"status":"bound","reason":"","callee_table":table,"frame_start":first,"funcall_position":position,"frame_end":last,"arguments":args,"result_reads":[],"formal_rows":[-2,1,2],"result_uses":[],"result_types":[],"callee_pou":pou,"callee_origin":"external","eno_reads":[],"eno_types":[]});
    let call = node("call", callee.start, end, "", nodes);
    Ok((node("call_statement", callee.start, end, "", vec![call]), binding))
}

/// `EI(EN);` and `DI(EN);`: an instruction with its condition alone.
fn interrupts(
    callee: Span<'_>,
    text: &mut Source<'_>,
    entries: &mut Entries,
    bindings: &mut Bindings<'_>,
    arithmetic: &mut Arithmetic,
) -> Result<(Value, Value)> {
    let symbols = bindings.symbols.ok_or("missing ST call declarations")?;
    text.punctuation("(")?;
    let (enable, computed) = expression_argument(text, entries, bindings, arithmetic)?;
    text.punctuation(")")?;
    let end = text.offset;
    let first = note(entries, "@FE/FUN_START")?;
    let (at, ops, types) = move_entry(entries)?;
    let (position, pou) = external_call(entries, symbols)?;
    let last = note(entries, "@FE/FUN_END")?;
    let table = ops[1]
        .strip_prefix("_lid/")
        .and_then(|r| r.strip_suffix("/-2"))
        .ok_or("ST call has no EN")?;
    let header = symbols
        .declaration(&format!("_lid/{table}/-1"))
        .ok_or("ST function table has no header")?;
    if !header.name.eq_ignore_ascii_case(callee.raw) {
        return Err("ST function header differs from source".into());
    }
    let actual = &ops[0];
    if types[0] != "Abl" {
        return Err(format!("ST procedure port MOV mismatch: {}", enable.raw));
    }
    let (value, source) = if let Some(result) = computed {
        computed_input(&enable, result, actual, "Abl", at, arithmetic)?
    } else {
        (enable.source(actual, "Abl", bindings)?.0, json!([]))
    };
    let nodes = vec![
        node("name", callee.start, callee.end(), callee.raw, vec![]),
        node("argument", enable.start, enable.end(), "", vec![value]),
    ];
    let args = [json!({"index":0,"kind":"argument","formal_name_written":"","start":enable.start,"end":enable.end(),"direction":"input","formal_row":-2,"formal_name":"EN","formal_class":"","move_position":at,"actual_operand":actual,"actual_source":source,"move_types":types})];
    let binding = json!({"start":callee.start,"end":end,"callee":header.name,"status":"bound","reason":"","callee_table":table,"frame_start":first,"funcall_position":position,"frame_end":last,"arguments":args,"result_reads":[],"formal_rows":[-2],"result_uses":[],"result_types":[],"callee_pou":pou,"callee_origin":"external","eno_reads":[],"eno_types":[]});
    let call = node("call", callee.start, end, "", nodes);
    Ok((node("call_statement", callee.start, end, "", vec![call]), binding))
}

/// The FUNCALL of an instruction: its position and the ID of the function.
fn external_call(entries: &mut Entries, symbols: &Symbols) -> Result<(usize, String)> {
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
        return Err("missing ST FUNCALL".into());
    };
    let [pou] = operands.as_slice() else {
        return Err("invalid ST FUNCALL operands".into());
    };
    let pou = pou
        .strip_prefix("e{id=_pouid/")
        .and_then(|p| p.strip_suffix('}'))
        .filter(|p| p.parse::<u64>().is_ok())
        .ok_or("invalid ST function ID")?;
    if kind != "cl"
        || operation != "FUNCALL"
        || !logic_type.is_empty()
        || condition != "a"
        || operand_types != ["fun"]
        || symbols.pou(pou).is_some()
    {
        return Err("expected external ST FUNCALL".into());
    }
    Ok((position, pou.to_owned()))
}

pub(super) fn statement(
    callee: Span<'_>,
    text: &mut Source<'_>,
    entries: &mut Entries,
    bindings: &mut Bindings<'_>,
    arithmetic: &mut super::expression::Arithmetic,
) -> Result<(Value, Value)> {
    let symbols = bindings.symbols.ok_or("missing ST call declarations")?;
    if let Some(instance) = bindings.names.get(&callee.raw.to_lowercase()).into_iter().flatten().copied().find(|row| bindings.resolves(callee.raw, row)) {
        if instance.type_id == 99 && !instance.array {
            if let Some((id, pou)) = symbols.fb(&instance.type_name) {
                let table = pou.table.as_deref().ok_or("ST FB declaration table missing")?;
                let target = project_fb::Target { name: &pou.name, table, pou: Some(id) };
                return project_fb::bind(callee, instance, target, text, entries, bindings, arithmetic);
            }
            if let Some((table, _)) = symbols.library_fb(&instance.type_name) {
                let target = project_fb::Target { name: &instance.type_name, table, pou: None };
                return project_fb::bind(callee, instance, target, text, entries, bindings, arithmetic);
            }
        }
    }
    let signature = match callee.raw.to_ascii_uppercase().as_str() {
        "OUT_T" | "OUT_C" => return timer_coil(callee, text, entries, bindings, arithmetic),
        "EI" | "DI" => return interrupts(callee, text, entries, bindings, arithmetic),
        "PIDINIT" | "PIDCONT" | "PIDSTOP" | "PIDRUN" | "S_PIDINIT" | "S_PIDCONT" | "S_PIDSTOP" | "S_PIDRUN" => {
            (&["A16"][..], None)
        }
        "PIDPRMW" | "S_PIDPRMW" => (&["A16", "A16"][..], None),
        "PID" => (&["A16", "A16", "A16"][..], Some("A16")),
        "UDINT2DBL" => (&["A32"][..], Some("Ar64")),
        "DBL2FLT" => (&["Ar64"][..], Some("Ar32")),
        "INT2FLT" => (&["A16"][..], Some("Ar32")),
        "FLT2INT" => (&["Ar32"][..], Some("A16")),
        "EMOVP" => (&["Ar32"][..], Some("Ar32")),
        "BMOV" | "FMOV" => (&["A16", "A16"][..], Some("A16")),
        "PLS" | "SET" | "RST" => (&[][..], Some("Abl")),
        "DATERD" => (&[][..], Some("Awa")),
        _ => return Err(format!("未登録のST手続き {}", callee.raw)),
    };
    text.punctuation("(")?;
    let (enable, enable_result) = expression_argument(text, entries, bindings, arithmetic)?;
    let mut inputs = Vec::new();
    for code in signature.0 {
        text.punctuation(",")?;
        let (span, computed) = expression_argument(text, entries, bindings, arithmetic)?;
        inputs.push((span, *code, computed));
    }
    let output = match signature.1 {
        Some(code) => {
            text.punctuation(",")?;
            let output = text.operand()?;
            let index = arithmetic.calculated_indexes(&output, entries, bindings)?;
            Some((output, code, index))
        }
        None => None,
    };
    text.punctuation(")")?;
    let end = text.offset;
    let first = note(entries, "@FE/FUN_START")?;
    let mov_enable = move_entry(entries)?;
    let out_row = inputs.len() as i64 + 1;
    let inputs = (1..)
        .zip(inputs)
        .map(|(row, (span, code, computed))| {
            move_entry(entries).map(|mov| (span, mov, row, code, computed))
        })
        .collect::<Result<Vec<_>>>()?;
    let (position, pou) = external_call(entries, symbols)?;
    let output = match output {
        Some((output, code, index)) => {
            enabled(entries)?;
            arithmetic.still_hold(&index)?;
            Some((output, move_entry(entries)?, out_row, code, None))
        }
        None => None,
    };
    let last = note(entries, "@FE/FUN_END")?;
    let table = mov_enable.1[1]
        .strip_prefix("_lid/")
        .and_then(|r| r.strip_suffix("/-2"))
        .ok_or("ST call has no EN")?
        .to_owned();
    let header = symbols
        .declaration(&format!("_lid/{table}/-1"))
        .ok_or("ST function table has no header")?;
    if !header.name.eq_ignore_ascii_case(callee.raw) {
        return Err("ST function header differs from source".into());
    }
    let mut args = vec![];
    let mut nodes = vec![node("name", callee.start, callee.end(), callee.raw, vec![])];
    let mut formal_rows = Vec::new();
    for (i, (span, (at, ops, types), row, code, computed)) in
        std::iter::once((enable, mov_enable, -2, "Abl", enable_result))
            .chain(inputs)
            .chain(output)
            .enumerate()
    {
        let writes = row == out_row;
        formal_rows.push(row);
        let formal = format!("_lid/{table}/{row}");
        let (formal_name, class) = if row == -2 {
            ("EN", "")
        } else {
            let f = symbols.declaration(&formal).ok_or("missing ST formal")?;
            let typed = f.matches_code(code)
                || matches!(
                    (f.type_id, code),
                    (225, "A32")
                        | (216, "Ar64")
                        | (217, "Ar32")
                        | (220 | 221, "A16")
                        | (207 | 211, "Abl")
                        | (231, "Awa")
                );
            if !typed || f.class != if writes { "VAR_OUTPUT" } else { "VAR_INPUT" } {
                return Err("ST procedure formal class or type mismatch".into());
            }
            (f.name.as_str(), f.class.as_str())
        };
        let actual = &ops[usize::from(writes)];
        // RST of a number writes 0 to it.
        let code = match types[0].as_str() {
            number @ ("A16" | "A32") if writes && header.name.eq_ignore_ascii_case("RST") => number,
            _ => code,
        };
        if ops[usize::from(!writes)] != formal || types[0] != code {
            return Err("ST procedure port MOV mismatch".into());
        }
        let (value, source) = if let Some(result) = computed {
            computed_input(&span, result, actual, code, at, arithmetic)?
        } else if code == "Awa" {
            // DATERD writes seven words: only a whole one-dimensional
            // INT/WORD array label of at least seven elements is taken.
            let declaration = symbols
                .declaration(actual)
                .ok_or("ST procedure array actual is not a label")?;
            let elements = match symbols.array_dimensions(actual) {
                Some([(_first, count)]) => *count,
                _ => 0,
            };
            if !writes
                || !declaration.array
                || !matches!(declaration.type_id, 2 | 4)
                || elements < 7
                || !bindings.resolves(span.raw, declaration)
            {
                return Err(format!("ST procedure array shape or source mismatch: {}", span.raw));
            }
            bindings
                .labels
                .insert((span.start, span.end(), actual.clone()));
            (node("name", span.start, span.end(), span.raw, vec![]), json!([]))
        } else if writes {
            (span.address(actual, code, bindings)?.0, json!([]))
        } else {
            (span.source(actual, code, bindings)?.0, json!([]))
        };
        nodes.push(node("argument", span.start, span.end(), "", vec![value]));
        args.push(json!({"index":i,"kind":"argument","formal_name_written":"","start":span.start,"end":span.end(),"direction":if writes{"output"}else{"input"},"formal_row":row,"formal_name":formal_name,"formal_class":class,"move_position":at,"actual_operand":actual,"actual_source":source,"move_types":types}));
    }
    let binding = json!({"start":callee.start,"end":end,"callee":header.name,"status":"bound","reason":"","callee_table":table,"frame_start":first,"funcall_position":position,"frame_end":last,"arguments":args,"result_reads":[],"formal_rows":formal_rows,"result_uses":[],"result_types":[],"callee_pou":pou,"callee_origin":"external","eno_reads":[],"eno_types":[]});
    Ok((
        node(
            "call_statement",
            callee.start,
            end,
            "",
            vec![node("call", callee.start, end, "", nodes)],
        ),
        binding,
    ))
}
