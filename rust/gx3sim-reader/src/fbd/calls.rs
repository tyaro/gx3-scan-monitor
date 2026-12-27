//! Match the worksheet's scalar call wiring against the saved call frames.
use super::{direct, source, Result, VERSION};
use crate::{mil::MilEntry, symbols::Symbols};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(crate) struct Bindings {
    pub functions: Vec<Value>,
    pub fb_calls: Vec<Value>,
    pub table_names: BTreeMap<String, String>,
    pub fb_instances: BTreeMap<String, String>,
    pub trace_logic: Vec<gx3sim_ir::fbd::LogicBlockTrace>,
}

impl Bindings {
    pub fn row(&self) -> Value {
        let mut row =
            json!({"stop":null,"functions":self.functions,"fb_calls":self.fb_calls,"ld_forms":[]});
        if !self.trace_logic.is_empty() {
            row["trace_logic"] = json!(self.trace_logic);
        }
        row
    }
}

struct Cursor<'a>(&'a [MilEntry]);
impl<'a> Cursor<'a> {
    fn next(&mut self) -> Result<&'a MilEntry> {
        let (entry, tail) = self.0.split_first().ok_or("incomplete FBD MIL frame")?;
        self.0 = tail;
        Ok(entry)
    }
    fn instruction(
        &mut self,
        kind: &str,
        op: &str,
        logic: &str,
        types: &[&str],
    ) -> Result<(usize, &'a [String])> {
        match self.next()? {
            MilEntry::Instruction {
                position,
                kind: k,
                operation,
                logic_type,
                condition,
                operands,
                operand_types,
            } if k == kind
                && operation == op
                && logic_type == logic
                && condition == "a"
                && operand_types == types
                && operands.len() == types.len() =>
            {
                Ok((*position, operands))
            }
            entry => Err(format!(
                "expected FBD MIL {kind}/{op}/{types:?}, got {entry:?}"
            )),
        }
    }
    fn annotation(&mut self, label: &str) -> Result<&'a [(String, String)]> {
        match self.next()? {
            MilEntry::Annotation {
                key, parameters, ..
            } if key == label => Ok(parameters),
            entry => Err(format!("expected FBD MIL {label}, got {entry:?}")),
        }
    }
    fn always(&mut self) -> Result<()> {
        let (_, operands) = self.instruction("lct", "A", "l", &["Abl"])?;
        if !matches!(operands[0].as_str(), "SM400" | "d{s=SM:a=400:t=TRUE:vt=nn}") {
            return Err("FBD scalar frame requires an always-on load".into());
        }
        Ok(())
    }
    fn mov(&mut self) -> Result<(usize, &'a [String])> {
        self.instruction("cl", "MOV", "", &["A16", "A16"])
    }
    fn marker(&mut self, label: &str) -> Result<()> {
        if !self.annotation(label)?.is_empty() {
            return Err(format!("unexpected FBD MIL {label} parameters"));
        }
        Ok(())
    }
}

fn expression_match(
    source: &str,
    operand: &str,
    symbols: &Symbols,
    table: &str,
    is_input: bool,
) -> Result<()> {
    if let Ok((source, "A16")) = direct(source) {
        if direct(operand).is_ok_and(|(target, code)| target == source && code == "A16") {
            return Ok(());
        }
    }
    if is_input {
        if let Ok(value) = source.parse::<i16>() {
            if operand == format!("c{{s=K_1:v={value}:t={value}:si=s}}")
                || operand == format!("c{{s=K_1:v={value}:si=s}}")
            {
                return Ok(());
            }
        }
    }
    if !table.is_empty()
        && symbols.declaration(operand).is_some_and(|decl| {
            decl.table == table
                && decl.type_id == 4
                && !decl.array
                && decl.name.eq_ignore_ascii_case(source)
        })
    {
        return Ok(());
    }
    Err(format!(
        "FBD worksheet expression {source:?} differs from MIL operand {operand:?}"
    ))
}

fn label(raw: &str) -> Result<(&str, i64)> {
    let (table, row) = raw
        .strip_prefix("_lid/")
        .and_then(|s| s.split_once('/'))
        .ok_or_else(|| format!("invalid FBD MIL formal {raw:?}"))?;
    if table.parse::<u64>().is_err() {
        return Err(format!("invalid FBD MIL label table {table:?}"));
    }
    Ok((table, row.parse().map_err(|_| "invalid FBD MIL label row")?))
}

fn member<'a>(raw: &'a str, instance: &str) -> Result<&'a str> {
    let (base, formal) = raw
        .strip_prefix("I{b=l{id=")
        .and_then(|s| s.strip_suffix("}}"))
        .and_then(|s| s.split_once("}:m=l{id="))
        .ok_or_else(|| format!("unsupported FBD FB port operand {raw:?}"))?;
    if base != instance {
        return Err("FBD FB port uses a different instance".into());
    }
    Ok(formal)
}

fn fb_annotation(parameters: &[(String, String)]) -> Result<()> {
    let [(key, name)] = parameters else {
        return Err("unsupported FBD FB_START annotation".into());
    };
    if key != "NAME" || !name.starts_with("1:") || !name.ends_with(":l{id=#}") {
        return Err("unsupported FBD FB_START annotation".into());
    }
    Ok(())
}

fn check_port(
    symbols: &Symbols,
    raw: &str,
    table: &str,
    formal: &str,
    input: bool,
    builtin: bool,
) -> Result<i64> {
    let (actual_table, row) = label(raw)?;
    let expected_class = if input { "VAR_INPUT" } else { "VAR_OUTPUT" };
    let expected_type = if builtin { 210 } else { 4 };
    if actual_table == table
        && symbols.declaration(raw).is_some_and(|decl| {
            decl.name.eq_ignore_ascii_case(formal)
                && !decl.array
                && decl.type_id == expected_type
                && (decl.class == expected_class || builtin && !input && row == -1)
        })
    {
        return Ok(row);
    }
    Err(format!(
        "FBD formal port {formal:?} differs from MIL label {raw:?}"
    ))
}

pub(super) fn bind(
    diagram: &source::Diagram,
    saved: &[MilEntry],
    symbols: &Symbols,
    own_table: &str,
    root: bool,
    archive: &crate::Archive,
) -> Result<Bindings> {
    let mut blocks: Vec<_> = diagram.blocks.iter().collect();
    blocks.sort_by_key(|(_, block)| block.order);
    if blocks.len() > 1
        || !diagram.negated_inputs.is_empty()
        || diagram.variables.values().any(|v| v.in_out)
        // A variable wired straight to another one is a transfer outside the call frame.
        || diagram.variables.values().any(|v| {
            v.reference.as_ref().is_some_and(|link| diagram.variables.contains_key(&link.source))
        })
        || saved.iter().any(|e|matches!(e,MilEntry::Instruction{operation,operand_types,..} if operation=="MOV" && operand_types.as_slice()!=["A16","A16"]))
        || blocks.iter().any(|(_, b)| {
            b.outputs.len() != 1
                || b.name != "ADD" && symbols.function(&b.name).is_none() && b.instance.is_none()
        })
        || saved
            .iter()
            .any(|e| matches!(e,MilEntry::Annotation{key,..} if key=="@FE/BODYSTART"))
    {
        return super::wiring::bind(diagram, saved, symbols, own_table, root, archive);
    }
    let mut cursor = Cursor(saved);
    let mut bindings = Bindings::default();
    let mut connected = BTreeSet::new();
    for (&id, block) in blocks {
        let start = cursor.0;
        let builtin = block.instance.is_none()
            && block.name.eq_ignore_ascii_case("ADD")
            && symbols.function(&block.name).is_none();
        let mut input_sources = Vec::new();
        for (formal, connection) in &block.inputs {
            let connection = connection
                .as_ref()
                .ok_or("unconnected FBD scalar input port")?;
            let source = diagram
                .variables
                .get(&connection.source)
                .filter(|source| {
                    source.input && source.reference.is_none() && connection.formal.is_none()
                })
                .ok_or("unsupported FBD call input connection")?;
            connected.insert(connection.source);
            input_sources.push((
                formal.as_str(),
                source
                    .expression
                    .as_deref()
                    .ok_or("missing FBD expression")?,
            ));
        }
        let mut output_targets = Vec::new();
        for (&var_id, var) in &diagram.variables {
            let Some(link) = var
                .reference
                .as_ref()
                .filter(|link| link.source == id && !var.input)
            else {
                continue;
            };
            let formal = link
                .formal
                .as_deref()
                .filter(|formal| block.outputs.contains(*formal))
                .ok_or("unknown FBD call output port")?;
            connected.insert(var_id);
            output_targets.push((
                formal,
                var.expression.as_deref().ok_or("missing FBD expression")?,
            ));
        }
        if output_targets.len() != 1 || block.outputs.len() != 1 || input_sources.is_empty() {
            return Err(format!("unsupported scalar FBD call shape {}", block.name));
        }
        if builtin {
            cursor.always()?;
            let params = cursor.annotation("@BE/DEF_TEMP")?;
            let [(id_key, temp), (type_key, ty), (alloc_key, alloc)] = params else {
                return Err("unsupported FBD scalar temporary declaration".into());
            };
            if id_key != "ID"
                || temp.parse::<u32>().is_err()
                || type_key != "TYPE"
                || ty != "INT"
                || alloc_key != "ALLLOC"
                || alloc != "NO"
            {
                return Err("unsupported FBD scalar temporary declaration".into());
            }
            bind_function(
                &mut cursor,
                symbols,
                own_table,
                block,
                &input_sources,
                output_targets[0],
                Some(temp),
                &mut bindings,
            )?;
        } else if let Some(instance) = &block.instance {
            bind_fb(
                &mut cursor,
                symbols,
                archive,
                own_table,
                block,
                instance,
                &input_sources,
                output_targets[0],
                &mut bindings,
            )?;
        } else {
            bind_function(
                &mut cursor,
                symbols,
                own_table,
                block,
                &input_sources,
                output_targets[0],
                None,
                &mut bindings,
            )?;
        }
        if let Some(trace) = super::wiring::scalar_call_trace(
            id,
            diagram,
            &start[..start.len() - cursor.0.len()],
            &bindings,
            symbols,
            own_table,
        ) {
            bindings.trace_logic.push(trace);
        }
    }
    if connected.len() != diagram.variables.len() {
        return Err("unconnected FBD source variable".into());
    }
    if root {
        cursor.instruction("cl", "END", "", &[])?;
    }
    if !cursor.0.is_empty() {
        return Err(format!(
            "additional FBD MIL outside verified scalar frames: {:?}",
            cursor.0[0]
        ));
    }
    Ok(bindings)
}

pub(super) fn bind_st(
    statements: &[crate::st::CallSheetStatement<'_>],
    saved: &[MilEntry],
    symbols: &Symbols,
    own_table: &str,
    archive: &crate::Archive,
) -> Result<Bindings> {
    use crate::st::{CallArgument, CallSheetStatement};
    let mut cursor = Cursor(saved);
    let mut bindings = Bindings::default();
    for statement in statements {
        let CallSheetStatement::Call { name, args } = statement else {
            let CallSheetStatement::Move { target, source } = statement else {
                unreachable!()
            };
            if matches!(cursor.0.first(), Some(MilEntry::Instruction { operation, .. }) if operation == "A")
            {
                cursor.always()?;
            }
            let (_, operands) = cursor.mov()?;
            expression_match(source, &operands[0], symbols, own_table, true)?;
            expression_match(target, &operands[1], symbols, own_table, false)?;
            continue;
        };
        let mut names = symbols.declarations().filter(|(_, declaration)| {
            declaration.table == own_table && declaration.name.eq_ignore_ascii_case(name)
        });
        let local = names.next().map(|(_, decl)| decl);
        if names.next().is_some() {
            return Err(format!("ST呼出し名が重複 {name}"));
        }
        let (pou, instance) = if let Some(local) = local {
            if local.type_id != 99 || local.array {
                return Err(format!("STのFBインスタンス宣言が不正 {name}"));
            }
            (symbols.fb(&local.type_name), Some(local.name.as_str()))
        } else {
            (symbols.function(name), None)
        };
        let (_, pou) = pou.ok_or_else(|| format!("STのFB/FUN定義が不明 {name}"))?;
        let table = pou.table.as_deref().ok_or("ST呼出し先の宣言表が不明")?;
        let mut formals: Vec<_> = symbols
            .declarations()
            .filter(|(_, decl)| {
                decl.table == table
                    && decl.row > 0
                    && matches!(
                        decl.class.as_str(),
                        "VAR_INPUT" | "VAR_OUTPUT" | "VAR_IN_OUT"
                    )
            })
            .map(|(_, decl)| decl)
            .collect();
        formals.sort_by_key(|decl| decl.row);
        let mut inputs = Vec::new();
        let mut output = None;
        let mut used = BTreeSet::new();
        let named = args
            .iter()
            .all(|arg| matches!(arg, CallArgument::Named { .. }));
        let positional = instance.is_none()
            && args.len() == formals.len()
            && args
                .iter()
                .all(|arg| matches!(arg, CallArgument::Positional(_)));
        if !named && !positional {
            return Err(format!("ST呼出しの実引数形式が未対応 {name}"));
        }
        for (index, arg) in args.iter().enumerate() {
            let (formal, is_output, actual) = match arg {
                CallArgument::Named {
                    formal,
                    output,
                    value,
                } => {
                    let mut found = formals
                        .iter()
                        .filter(|decl| decl.name.eq_ignore_ascii_case(formal));
                    let decl = found
                        .next()
                        .filter(|_| found.next().is_none())
                        .ok_or_else(|| format!("STの仮引数が一意でない {formal}"))?;
                    (*decl, *output, *value)
                }
                CallArgument::Positional(value) => {
                    let decl = formals[index];
                    (decl, decl.class == "VAR_OUTPUT", *value)
                }
            };
            let class = if is_output { "VAR_OUTPUT" } else { "VAR_INPUT" };
            if formal.class != class
                || formal.type_id != 4
                || formal.array
                || !used.insert(formal.row)
            {
                return Err(format!(
                    "STの仮引数 {} の型または結線方向が不一致",
                    formal.name
                ));
            }
            let port = (formal.name.as_str(), actual);
            if is_output {
                if output.replace(port).is_some() {
                    return Err(format!("STの複数出力は未対応 {name}"));
                }
            } else {
                inputs.push(port);
            }
        }
        let output = output.ok_or_else(|| format!("STの出力結線がありません {name}"))?;
        if inputs.is_empty() {
            return Err(format!("STの入力結線がありません {name}"));
        }
        let block = source::Block {
            name: pou.name.clone(),
            instance: instance.map(str::to_owned),
            order: 0,
            inputs: BTreeMap::new(),
            outputs: BTreeSet::new(),
        };
        if let Some(instance) = instance {
            bind_fb(
                &mut cursor,
                symbols,
                archive,
                own_table,
                &block,
                instance,
                &inputs,
                output,
                &mut bindings,
            )?;
        } else {
            bind_function(
                &mut cursor,
                symbols,
                own_table,
                &block,
                &inputs,
                output,
                None,
                &mut bindings,
            )?;
        }
    }
    cursor.instruction("cl", "END", "", &[])?;
    if !cursor.0.is_empty() {
        return Err("STの文に対応しない呼出しMILがある".into());
    }
    Ok(bindings)
}

#[allow(clippy::too_many_arguments)]
fn bind_function(
    cursor: &mut Cursor<'_>,
    symbols: &Symbols,
    own_table: &str,
    block: &source::Block,
    inputs: &[(&str, &str)],
    output: (&str, &str),
    temporary: Option<&str>,
    bindings: &mut Bindings,
) -> Result<()> {
    cursor.always()?;
    cursor.marker("@FE/FUN_START")?;
    let mut writes = Vec::new();
    let mut sources = Vec::new();
    let mut table = "";
    let mut remaining: BTreeMap<_, _> = inputs.iter().copied().collect();
    for _ in inputs {
        let (position, operands) = cursor.mov()?;
        let (actual_table, _) = label(&operands[1])?;
        if table.is_empty() {
            table = actual_table;
        }
        let decl = symbols
            .declaration(&operands[1])
            .ok_or("missing FBD FUN formal declaration")?;
        let (formal, source) = remaining
            .remove_entry(decl.name.as_str())
            .ok_or("FBD FUN input wiring differs from MIL")?;
        let row = check_port(
            symbols,
            &operands[1],
            table,
            formal,
            true,
            temporary.is_some(),
        )?;
        expression_match(source, &operands[0], symbols, own_table, true)?;
        writes.push((row, "A16"));
        sources.push((row, operands[0].clone(), position));
    }
    let (position, callee) = cursor.instruction("cl", "FUNCALL", "", &["fun"])?;
    let pou = callee[0]
        .strip_prefix("e{id=_pouid/")
        .and_then(|s| s.strip_suffix('}'))
        .filter(|id| id.parse::<u64>().is_ok())
        .ok_or("invalid FBD FUNCALL POU")?;
    if temporary.is_none()
        && !symbols
            .function(&block.name)
            .is_some_and(|(id, definition)| id == pou && definition.table.as_deref() == Some(table))
    {
        return Err(format!(
            "FBD FUN {} target differs from project POU",
            block.name
        ));
    }
    if !symbols
        .declaration(&format!("_lid/{table}/-1"))
        .is_some_and(|decl| decl.name.eq_ignore_ascii_case(&block.name))
    {
        return Err("FBD FUN formal table name differs from worksheet".into());
    }
    cursor.always()?;
    let (output_position, operands) = cursor.mov()?;
    let result_row = check_port(
        symbols,
        &operands[0],
        table,
        output.0,
        false,
        temporary.is_some(),
    )?;
    let reads = [(result_row, "A16")];
    let targets = [(result_row, operands[1].clone(), output_position)];
    cursor.marker("@FE/FUN_END")?;
    let model = if let Some(temp) = temporary {
        let actual = format!("tl{{id=_iid/{temp}}}");
        if result_row != -1
            || writes != [(1, "A16"), (2, "A16")]
            || operands[1] != actual
            || symbols.pou(pou).is_some()
        {
            return Err("unsupported FBD scalar ADD frame".into());
        }
        cursor.always()?;
        let (_, operands) = cursor.mov()?;
        if operands[0] != actual {
            return Err("FBD scalar result transfer uses a different temporary".into());
        }
        expression_match(output.1, &operands[1], symbols, own_table, false)?;
        cursor.always()?;
        let params = cursor.annotation("@BE/FREE_TEMP")?;
        if !matches!(params, [(key, value)] if key == "ID" && value == temp) {
            return Err("FBD scalar temporary release differs from declaration".into());
        }
        json!({"name":"ADD","kind":"add","version":VERSION,"enable":false,"bound":false,
               "edge":null,"inputs":writes,"outputs":reads})
    } else {
        expression_match(output.1, &operands[1], symbols, own_table, false)?;
        Value::Null
    };
    writes.sort_unstable();
    bindings
        .table_names
        .insert(table.to_owned(), block.name.clone());
    bindings.functions.push(
        json!({"position":position,"pou_id":pou,"table":table,"writes":writes,
        "reads":reads,"sources":sources,"targets":targets,"stop":null,"model":model}),
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn bind_fb(
    cursor: &mut Cursor<'_>,
    symbols: &Symbols,
    archive: &crate::Archive,
    own_table: &str,
    block: &source::Block,
    instance: &str,
    inputs: &[(&str, &str)],
    output: (&str, &str),
    bindings: &mut Bindings,
) -> Result<()> {
    cursor.always()?;
    fb_annotation(cursor.annotation("@FE/FB_START")?)?;
    let moves = (0..inputs.len())
        .map(|_| cursor.mov())
        .collect::<Result<Vec<_>>>()?;
    let (position, operands) = cursor.instruction("cl", "FBCALL", "", &["fb"])?;
    let instance_ref = &operands[0];
    let decl = symbols
        .declaration(instance_ref)
        .ok_or("missing FBD FB instance declaration")?;
    let (pou_id, pou) = symbols.fb(&block.name).ok_or("missing FBD FB POU")?;
    let table = pou.table.as_deref().ok_or("missing FBD FB formal table")?;
    if own_table.is_empty()
        || decl.table != own_table
        || decl.type_id != 99
        || decl.array
        || !decl.name.eq_ignore_ascii_case(instance)
        || !decl.type_name.eq_ignore_ascii_case(&block.name)
        || decl.target_table.as_deref() != Some(table)
    {
        return Err(format!(
            "FBD FB instance {instance:?} does not match {instance_ref}"
        ));
    }
    let mut remaining: BTreeMap<_, _> = inputs.iter().copied().collect();
    for (_, operands) in moves {
        let formal = member(&operands[1], instance_ref)?;
        let decl = symbols
            .declaration(formal)
            .ok_or("missing FBD FB formal declaration")?;
        let (name, source) = remaining
            .remove_entry(decl.name.as_str())
            .ok_or("FBD FB input wiring differs from MIL")?;
        check_port(symbols, formal, table, name, true, false)?;
        expression_match(source, &operands[0], symbols, own_table, true)?;
    }
    cursor.always()?;
    let (_, operands) = cursor.mov()?;
    check_port(
        symbols,
        member(&operands[0], instance_ref)?,
        table,
        output.0,
        false,
        false,
    )?;
    expression_match(output.1, &operands[1], symbols, own_table, false)?;
    cursor.marker("@FE/FB_END")?;
    let kind = match symbols.pou_language(archive, pou_id)? {
        crate::project::Language::Fbd => "fbd",
        crate::project::Language::St => "st",
        crate::project::Language::Ld => "ld",
        _ => return Err("unsupported language for FBD FB call".into()),
    };
    bindings
        .fb_instances
        .insert(instance_ref.clone(), pou.name.clone());
    bindings.fb_calls.push(
        json!({"position":position,"instance":instance_ref,"kind":kind,
        "target":pou.name,"stop":null}),
    );
    Ok(())
}
