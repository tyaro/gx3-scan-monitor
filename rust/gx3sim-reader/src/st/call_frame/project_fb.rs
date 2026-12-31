//! Match named ST FB ports to the moves surrounding the saved FBCALL.
use super::super::conditional::load;
use super::*;
use crate::symbols::Declaration;
use std::collections::BTreeMap;

type Move = (usize, Vec<String>, Vec<String>);

/// The FB that an instance names. A library FB has no body in the project, so no POU ID.
pub(super) struct Target<'a> {
    pub name: &'a str,
    pub table: &'a str,
    pub pou: Option<&'a str>,
}

/// Whether the call names its ports, `Inst(In := 1, Out => D0)`. Without names, it gives every port in the declared order.
fn named(text: &Source<'_>) -> Result<bool> {
    let mut ahead = Source { rest: text.rest, offset: text.offset };
    ahead.spaces()?;
    if ahead.rest.starts_with(')') {
        return Ok(true);
    }
    if ahead.operand().is_err() {
        return Ok(false);
    }
    ahead.spaces()?;
    Ok(ahead.rest.starts_with(":=") || ahead.rest.starts_with("=>"))
}

fn transfers(entries: &mut Entries, member: &str, output: bool) -> Result<BTreeMap<i64, Move>> {
    let mut moves = BTreeMap::new();
    while matches!(entries.peek(), Some(MilEntry::Instruction { operation, .. }) if operation == "MOV")
    {
        let mov = move_entry(entries)?;
        let row = mov.1[usize::from(!output)]
            .strip_prefix(member)
            .and_then(|row| row.strip_suffix("}}"))
            .and_then(|row| row.parse().ok())
            .ok_or("ST FB port move has a different owner or declaration table")?;
        if moves.insert(row, mov).is_some() {
            return Err("duplicate ST FB port move".into());
        }
    }
    Ok(moves)
}

fn out(entries: &mut Entries) -> Result<(usize, String)> {
    match entries.next() {
        Some(MilEntry::Instruction { position, kind, operation, logic_type, condition, operands, operand_types })
            if kind == "cl" && operation == "OUT" && logic_type.is_empty() && condition == "a" && operand_types == ["Abl"] =>
        {
            let [operand] = <[String; 1]>::try_from(operands).map_err(|_| "ST FB EN/ENO store differs")?;
            Ok((position, operand))
        }
        other => Err(format!("expected ST FB EN/ENO store, found {other:?}")),
    }
}

/// The declaration rows of EN and ENO, which have no class.
const EN: i64 = -2;
const ENO: i64 = -3;

pub(super) fn bind(
    callee: Span<'_>,
    instance: &Declaration,
    target: Target<'_>,
    text: &mut Source<'_>,
    entries: &mut Entries,
    bindings: &mut Bindings<'_>,
    arithmetic: &mut Arithmetic,
) -> Result<(Value, Value)> {
    let instance_id = format!("_lid/{}/{}", instance.table, instance.row);
    let Target { name: fb_name, table, pou } = target;
    let symbols = bindings.symbols.ok_or("ST FB symbols missing")?;
    text.punctuation("(")?;
    let mut declared: Vec<_> = symbols.declarations().map(|(_, row)| row).filter(|row| row.table == table).collect();
    let mut in_order = None;
    if !named(text)? {
        declared.retain(|row| {
            matches!(row.class.as_str(), "VAR_INPUT" | "VAR_IN_OUT" | "VAR_OUTPUT" | "VAR_OUTPUT_RETAIN")
        });
        declared.sort_by_key(|row| row.row);
        in_order = Some(declared.iter());
    }
    let mut ports = Vec::new();
    let mut calculated = Vec::new();
    loop {
        text.spaces()?;
        if text.rest.starts_with(')') {
            break;
        }
        if !ports.is_empty() {
            text.punctuation(",")?;
        }
        let (written, formal, output) = if let Some(rows) = &mut in_order {
            let formal = *rows.next().ok_or_else(|| format!("too many ST FB arguments: {}", fb_name))?;
            ("", formal, formal.class.starts_with("VAR_OUTPUT"))
        } else {
            let name = text.operand()?.raw;
            text.spaces()?;
            let output = text.rest.starts_with("=>");
            text.punctuation(if output { "=>" } else { ":=" })?;
            let formal = *declared.iter().find(|row| row.name.eq_ignore_ascii_case(name))
                .ok_or_else(|| format!("unknown ST FB port {}.{name}", fb_name))?;
            (name, formal, output)
        };
        let (span, computed) = if output {
            // The saved index of an output is calculated here, before the call.
            text.spaces()?;
            let target = text.operand()?;
            calculated.push(arithmetic.calculated_indexes(&target, entries, bindings)?);
            (target, None)
        } else {
            expression_argument(text, entries, bindings, arithmetic)?
        };
        ports.push((written, formal, output, span, computed));
    }
    if in_order.is_some_and(|mut rows| rows.next().is_some()) {
        return Err(format!("too few ST FB arguments: {}", fb_name));
    }
    text.punctuation(")")?;
    for indexes in &calculated {
        arithmetic.still_hold(indexes)?;
    }
    let end = text.offset;
    let first = match entries.next() {
        Some(MilEntry::Annotation {
            key,
            parameters,
            position,
        }) if key == "@FE/FB_START"
            && (parameters.is_empty()
                || matches!(parameters.as_slice(), [(name, value)] if name == "NAME" && value.ends_with(":l{id=#}"))) =>
        {
            position
        }
        other => return Err(format!("expected ST FB start, found {other:?}")),
    };
    let member = format!("I{{b=l{{id={instance_id}}}:m=l{{id=_lid/{table}/");
    let port = |row: i64| format!("{member}{row}}}}}");
    let bit = || vec!["Abl".to_owned(); 2];
    // `Inst(EN := x)` loads x into EN and ENO, and the moves of the inputs stay under that contact.
    let enable = match entries.peek() {
        Some(MilEntry::Instruction { operation, .. }) if operation == "A" && pou.is_none() && fb_name.ends_with("_E") => {
            let source = load(entries)?.1;
            let (position, stored) = out(entries)?;
            if stored != port(EN) || out(entries)?.1 != port(ENO) {
                return Err("ST FB EN/ENO stores differ".into());
            }
            Some((position, vec![source, stored], bit()))
        }
        _ => None,
    };
    let enabled_call = enable.is_some();
    let mut inputs = transfers(entries, &member, false)?;
    if let Some(moved) = enable {
        inputs.insert(EN, moved);
    }
    let position = match entries.next() {
        Some(MilEntry::Instruction {
            position,
            kind,
            operation,
            logic_type,
            condition,
            operands,
            operand_types,
        }) if kind == "cl"
            && operation == "FBCALL"
            && logic_type.is_empty()
            && condition == "a"
            && operands == [instance_id.as_str()]
            && operand_types == ["fb"] =>
        {
            position
        }
        other => {
            return Err(format!(
                "expected ST FBCALL for {instance_id}, found {other:?}"
            ))
        }
    };
    let ended = |entries: &mut Entries| matches!(entries.peek(), Some(MilEntry::Annotation { key, .. }) if key == "@FE/FB_END");
    let mut eno = None;
    if !ended(entries) {
        if enabled_call {
            let mut contact = load(entries)?.1;
            if contact == port(ENO) {
                let (position, target) = out(entries)?;
                eno = Some((position, vec![contact, target], bit()));
                contact = if ended(entries) { port(EN) } else { load(entries)?.1 };
            }
            if contact != port(EN) {
                return Err("ST FB outputs are not under EN".into());
            }
        } else {
            enabled(entries)?;
        }
    }
    let mut outputs = transfers(entries, &member, true)?;
    if let Some(moved) = eno {
        if outputs.insert(ENO, moved).is_some() {
            return Err("duplicate ST FB port move".into());
        }
    }
    let last = note(entries, "@FE/FB_END")?;
    let mut args = vec![];
    let mut rows = vec![];
    let mut nodes = vec![node("name", callee.start, callee.end(), callee.raw, vec![])];
    for (index, (written, formal, output, span, computed)) in ports.into_iter().enumerate() {
        let inout = formal.class == "VAR_IN_OUT";
        let direction = if output { "VAR_OUTPUT" } else { "VAR_INPUT" };
        let retained = output && formal.class == "VAR_OUTPUT_RETAIN";
        let enabling = enabled_call
            && formal.class.is_empty()
            && matches!((formal.row, formal.name.as_str(), output), (EN, "EN", false) | (ENO, "ENO", true));
        if !(inout && !output || retained || enabling || formal.class == direction) {
            return Err(format!("ST FB port direction mismatch: {}", formal.name));
        }
        let (at, ops, types) = if output { &mut outputs } else { &mut inputs }
            .remove(&formal.row)
            .ok_or_else(|| format!("ST FB port move missing: {}", formal.name))?;
        let code = &types[0];
        let actual = &ops[usize::from(output)];
        let post = if inout {
            let (position, copy, copy_types) = outputs
                .remove(&formal.row)
                .ok_or("ST FB IN_OUT writeback missing")?;
            if copy != [ops[1].as_str(), actual.as_str()] || copy_types != types {
                return Err("ST FB IN_OUT writeback differs from its input".into());
            }
            Some(position)
        } else {
            None
        };
        let mut source = json!([]);
        let mut capacity = None;
        let value = if matches!(code.as_str(), "Awa" | "Aba") {
            let declaration = symbols
                .declaration(actual)
                .ok_or("ST FB array actual is not a label")?;
            let formal_id = format!("_lid/{table}/{}", formal.row);
            if !formal.array
                || !declaration.array
                || declaration.type_id != formal.type_id
                || (code == "Aba") != (formal.type_id == 1)
                || symbols.array_dimensions(actual).is_none()
                || symbols.array_dimensions(actual) != symbols.array_dimensions(&formal_id)
                || computed.is_some()
                || !bindings.resolves(span.raw, declaration)
            {
                return Err(format!(
                    "ST FB array shape or source mismatch: {}",
                    formal.name
                ));
            }
            if formal.type_id == 9 {
                capacity = symbols.scalar_string_capacity(&formal_id, formal);
                if capacity.is_none() || capacity != symbols.scalar_string_capacity(actual, declaration) {
                    return Err("ST FB STRING array element capacities differ".into());
                }
            }
            bindings
                .labels
                .insert((span.start, span.end(), actual.clone()));
            node("name", span.start, span.end(), span.raw, vec![])
        } else if code == "Ast" {
            // The engine compares the structure and the bounds of both sides.
            if formal.type_id != 99 || computed.is_some() {
                return Err(format!("ST FB structure source mismatch: {}", formal.name));
            }
            span.whole(actual, code, bindings)?.0
        } else {
            if !(formal.matches_code(code) || pou.is_none() && formal.type_id == 220 && code == "A16") {
                return Err(format!("ST FB port type mismatch: {} ({code})", formal.name));
            }
            if code == "Ass" {
                let formal_id = format!("_lid/{table}/{}", formal.row);
                capacity = Some(
                    if output {
                        // An element of an array holds what its array declares.
                        let label = actual
                            .strip_prefix("A{a=l{id=")
                            .and_then(|element| element.split_once('}'))
                            .map_or(actual.as_str(), |(array, _)| array);
                        let declaration = symbols
                            .declaration(label)
                            .ok_or("ST FB STRING output is not a label")?;
                        symbols.scalar_string_capacity(label, declaration)
                    } else {
                        symbols.scalar_string_capacity(&formal_id, formal)
                    }
                    .ok_or("ST FB STRING capacity missing")?,
                );
            }
            if let Some(result) = computed {
                // Integer operators name the sign of their result, which a MOV of a word does not.
                let same_type = &result.code == code
                    || matches!(
                        (result.code.as_str(), code.as_str()),
                        ("A16s" | "A16u", "A16") | ("A32s" | "A32u", "A32")
                    );
                if inout || !same_type || &result.operand != actual {
                    return Err("ST FB input expression differs from its saved MOV".into());
                }
                arithmetic.used(&result, at, "MOV", span.start, span.end());
                let written = crate::st::expression::written(&result.node);
                source = json!([result.position, result.operation, written["start"], written["end"]]);
                result.node
            } else if output || inout {
                span.address(actual, code, bindings)?.0
            } else {
                span.source(actual, code, bindings)?.0
            }
        };
        rows.push(formal.row);
        let kind = match (pou, output) {
            (Some(_), _) => "argument",
            (None, false) => "input_argument",
            (None, true) => "output_argument",
        };
        let value_name = if pou.is_some() { "" } else { written };
        nodes.push(node(kind, span.start, span.end(), value_name, vec![value]));
        args.push(json!({"index":index,"kind":kind,"formal_name_written":written,
            "start":span.start,"end":span.end(),"direction":if output { "output" } else if inout { "inout" } else { "input" },
            "formal_row":formal.row,"formal_name":formal.name,"formal_class":formal.class,"move_position":at,
            "post_move_position":post,"string_capacity":capacity,"actual_operand":actual,"actual_source":source,"move_types":types}));
    }
    if !inputs.is_empty() || !outputs.is_empty() {
        return Err("unmatched saved ST FB port moves".into());
    }
    if pou.is_none() {
        bindings.labels.insert((callee.start, callee.end(), instance_id.clone()));
    }
    let binding = json!({"start":callee.start,"end":end,"callee":callee.raw,"status":"bound","reason":"",
        "fb_instance":instance_id,"fb_type":fb_name,"callee_table":table,"frame_start":first,"funcall_position":position,
        "frame_end":last,"arguments":args,"result_reads":[],"formal_rows":rows,"result_uses":[],"result_types":[],
        "callee_pou":pou.unwrap_or_default(),"callee_origin":if pou.is_some() { "project_fb" } else { "native_fb" },"eno_reads":[],"eno_types":[]});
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
