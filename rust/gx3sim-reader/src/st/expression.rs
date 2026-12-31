//! Bind a source expression to its typed MIL operations in postorder.
use super::conditional::Entries;
use super::*;
use crate::symbols::Declaration;
use std::collections::BTreeMap;

/// The declared type of a temporary with the result of an operation: WORD and DWORD ones do not
/// tell that it is unsigned.
pub(super) fn declared_type(code: &str) -> &str {
    match code {
        "A16u" => "A16",
        "A32u" => "A32",
        code => code,
    }
}

#[derive(Clone)]
pub(super) enum Expr<'a> {
    Leaf(Span<'a>),
    Call(Span<'a>, usize, Vec<Expr<'a>>),
    Op {
        start: usize,
        end: usize,
        op: &'static str,
        children: Vec<Expr<'a>>,
    },
    Paren(usize, usize, Box<Expr<'a>>),
    /// An argument that names its formal, `In := 1` or, for an output, `Out => D0`. Only a call has these.
    Named { formal: Span<'a>, output: bool, value: Box<Expr<'a>> },
}

impl<'a> Expr<'a> {
    pub(super) fn leaf(&self) -> Option<&Span<'a>> {
        match self {
            Self::Leaf(span) => Some(span),
            Self::Paren(_, _, inner) => inner.leaf(),
            _ => None,
        }
    }

    pub(super) fn wrap_leaf(&self, value: Value) -> Value {
        match self {
            Self::Paren(start, end, inner) => {
                node("paren", *start, *end, "", vec![inner.wrap_leaf(value)])
            }
            _ => value,
        }
    }

    pub(super) fn range(&self) -> (usize, usize) {
        match self {
            Self::Leaf(s) => (s.start, s.end()),
            Self::Call(name, end, _) => (name.start, *end),
            Self::Op { start, end, .. } | Self::Paren(start, end, _) => (*start, *end),
            Self::Named { value, .. } => value.range(),
        }
    }
    /// The expression with every `NOT (a AND b)` and `NOT (a OR b)` opened, if it has one that can be.
    ///
    /// GX Works3 may save `NOT (a >= 6 AND a < 8 OR b)` as `(a < 6 OR a >= 8) AND NOT b`, and may as well save it as
    /// it is written: both are in converted projects, so only the saved MIL can tell which one it is.
    pub(super) fn opened(&self) -> Option<Self> {
        match self {
            Self::Paren(start, end, inner) => Some(Self::Paren(*start, *end, Box::new(inner.opened()?))),
            Self::Op { op: "NOT", start, end, children } => {
                let [negated] = children.as_slice() else { return None };
                let opened = if negated.joins() { negated.negated() } else { None };
                match opened {
                    // The operator stands for the whole negation.
                    Some(inner) => Some(inner.over(*start, *end)),
                    None => Some(Self::Op { op: "NOT", start: *start, end: *end, children: vec![negated.opened()?] }),
                }
            }
            Self::Op { op, start, end, children } => {
                let opened: Vec<_> = children.iter().map(Self::opened).collect();
                if opened.iter().all(Option::is_none) {
                    return None;
                }
                let children = opened.into_iter().zip(children).map(|(new, old)| new.unwrap_or_else(|| old.clone())).collect();
                Some(Self::Op { op, start: *start, end: *end, children })
            }
            Self::Leaf(_) | Self::Call(..) | Self::Named { .. } => None,
        }
    }

    /// `NOT (a = CALL(b))` as the `a <> CALL(b)` that GX Works3 saves for it (samples/st-function-forms.gx3). The MIL
    /// starts with the call, so it does not tell at once which one it is.
    fn inverted_with_call(&self) -> Option<Self> {
        let Self::Op { op: "NOT", start, end, children } = self else { return None };
        let [Self::Paren(_, _, inner)] = children.as_slice() else { return None };
        let Self::Op { op, children, .. } = inner.as_ref() else { return None };
        let other = opposite(op).filter(|_| matches!(*op, "=" | "<>"))?;
        children
            .iter()
            .any(|child| matches!(child, Self::Call(..)))
            .then(|| Self::Op { op: other, start: *start, end: *end, children: children.clone() })
    }

    /// Whether this is an AND or OR, in parentheses or not.
    fn joins(&self) -> bool {
        match self {
            Self::Paren(_, _, inner) => inner.joins(),
            Self::Op { op, .. } => matches!(*op, "AND" | "&" | "OR"),
            _ => false,
        }
    }

    fn over(self, start: usize, end: usize) -> Self {
        match self {
            Self::Paren(_, _, inner) => inner.over(start, end),
            Self::Op { op, children, .. } => Self::Op { start, end, op, children },
            other => other,
        }
    }

    /// The opposite, without a NOT around an AND, an OR or a comparison.
    fn negated(&self) -> Option<Self> {
        let (start, end) = self.range();
        let (op, children) = match self {
            Self::Paren(_, _, inner) => return Some(Self::Paren(start, end, Box::new(inner.negated()?))),
            Self::Leaf(_) => ("NOT", vec![self.clone()]),
            Self::Op { op: "NOT", children, .. } => return children.first().cloned(),
            Self::Op { op, children, .. } => match *op {
                "AND" | "&" => ("OR", children.iter().map(Self::negated).collect::<Option<_>>()?),
                "OR" => ("AND", children.iter().map(Self::negated).collect::<Option<_>>()?),
                op => (opposite(op)?, children.clone()),
            },
            // Not seen in a saved project.
            Self::Call(..) | Self::Named { .. } => return None,
        };
        Some(Self::Op { start, end, op, children })
    }

    fn argument(text: &mut Source<'a>) -> Result<Self> {
        text.spaces()?;
        let mut ahead = Source { rest: text.rest, offset: text.offset };
        if let Ok(formal) = ahead.operand() {
            ahead.spaces()?;
            let output = ahead.rest.starts_with("=>");
            if output || ahead.rest.starts_with(":=") {
                ahead.skip(2);
                *text = ahead;
                return Ok(Self::Named { formal, output, value: Box::new(Self::parse(text, 0)?) });
            }
        }
        Self::parse(text, 0)
    }

    pub(super) fn parse(text: &mut Source<'a>, minimum: u8) -> Result<Self> {
        text.spaces()?;
        let start = text.offset;
        let mut left = if text.rest.starts_with('(') {
            text.skip(1);
            let value = Self::parse(text, 0)?;
            text.punctuation(")")?;
            Self::Paren(start, text.offset, Box::new(value))
        } else if text.word("NOT") {
            text.skip("NOT".len());
            let value = Self::parse(text, 8)?;
            Self::Op {
                start,
                end: value.range().1,
                op: "NOT",
                children: vec![value],
            }
        } else if text.rest.starts_with('-')
            && !text.rest.as_bytes().get(1).is_some_and(u8::is_ascii_digit)
            && text.negative_in_parentheses().is_none()
        {
            text.skip(1);
            let value = Self::parse(text, 7)?;
            Self::Op {
                start,
                end: value.range().1,
                op: "negate",
                children: vec![value],
            }
        } else {
            let span = text.operand()?;
            text.spaces()?;
            if text.rest.starts_with('(') {
                text.skip(1);
                let mut args = Vec::new();
                loop {
                    args.push(Self::argument(text)?);
                    text.spaces()?;
                    if !text.rest.starts_with(',') {
                        break;
                    }
                    text.skip(1);
                }
                text.punctuation(")")?;
                Self::Call(span, text.offset, args)
            } else {
                Self::Leaf(span)
            }
        };
        loop {
            text.spaces()?;
            let Some((op, precedence)) = [
                ("OR", 0),
                ("XOR", 1),
                ("AND", 2),
                ("MOD", 6),
                ("&", 2),
                ("<>", 3),
                ("<=", 4),
                (">=", 4),
                ("=", 3),
                ("<", 4),
                (">", 4),
                ("+", 5),
                ("-", 5),
                ("**", 7),
                ("*", 6),
                ("/", 6),
            ]
            .into_iter()
            .find(|(op, _)| {
                if matches!(*op, "OR" | "XOR" | "AND" | "MOD") {
                    text.word(op)
                } else {
                    text.rest.starts_with(op)
                }
            })
            .filter(|(_, precedence)| *precedence >= minimum) else {
                break;
            };
            text.skip(op.len());
            let right = Self::parse(
                text,
                if op == "**" {
                    precedence
                } else {
                    precedence + 1
                },
            )?;
            left = Self::Op {
                start,
                end: right.range().1,
                op,
                children: vec![left, right],
            };
        }
        Ok(left)
    }
}

fn opposite(comparison: &str) -> Option<&'static str> {
    Some(match comparison {
        "=" => "<>",
        "<>" => "=",
        "<" => ">=",
        ">=" => "<",
        ">" => "<=",
        "<=" => ">",
        _ => return None,
    })
}

/// The formal of each argument of a project function that has outputs or is called with the names of its formals.
/// For the others, the saved moves tell the formals.
fn ports<'s>(callee: &str, args: &[Expr<'_>], symbols: &'s Symbols) -> Result<Option<Vec<&'s Declaration>>> {
    let named = args.iter().filter(|arg| matches!(arg, Expr::Named { .. })).count();
    let table = symbols.function(callee).and_then(|(_, pou)| pou.table.as_deref());
    let Some(table) = table else {
        return if named == 0 { Ok(None) } else { Err(format!("ST function {callee} is not in the project and has named arguments")) };
    };
    let mut formals: Vec<_> = symbols
        .declarations()
        .map(|(_, formal)| formal)
        .filter(|formal| formal.table == table && matches!(formal.class.as_str(), "VAR_INPUT" | "VAR_OUTPUT"))
        .collect();
    if named == 0 && formals.iter().all(|formal| formal.class == "VAR_INPUT") {
        return Ok(None);
    }
    formals.sort_by_key(|formal| formal.row);
    if named == 0 && formals.len() == args.len() {
        return Ok(Some(formals));
    }
    if named != args.len() {
        return Err(format!("ST function {callee} has {} arguments, {} written", formals.len(), args.len()));
    }
    let mut ports: Vec<&Declaration> = Vec::with_capacity(args.len());
    for arg in args {
        let Expr::Named { formal: written, output, .. } = arg else { unreachable!() };
        let port = formals
            .iter()
            .find(|formal| formal.name.eq_ignore_ascii_case(written.raw))
            .filter(|formal| (formal.class == "VAR_OUTPUT") == *output)
            .ok_or_else(|| format!("unknown ST function formal {callee}.{}", written.raw))?;
        if ports.iter().any(|other| other.row == port.row) {
            return Err(format!("ST function formal {callee}.{} is written twice", written.raw));
        }
        ports.push(port);
    }
    Ok(Some(ports))
}

/// `NOT (a <> b)` as the `a = b` GX Works3 saves for it (COMPARE of samples/iec-word.gx3), and the other way
/// round. Any other comparison, and one with an operation of its own inside, stays as it is written.
fn inverted<'e, 'a>(
    op: &str,
    children: &'e [Expr<'a>],
    entry: &MilEntry,
) -> Option<(&'static str, &'e [Expr<'a>])> {
    let ("NOT", [Expr::Paren(_, _, inner)]) = (op, children) else {
        return None;
    };
    let Expr::Op { op, children, .. } = inner.as_ref() else {
        return None;
    };
    let other = opposite(op).filter(|_| matches!(*op, "=" | "<>"))?;
    let saved = matches!(entry, MilEntry::Instruction { operation, .. } if mnemonic(other) == Some(operation.as_str()));
    (saved && children.iter().all(|child| child.leaf().is_some())).then_some((other, children))
}

/// The call GX Works3 puts around an INT among DINT operands, `nA` of `dB + nA` as `INT_TO_DINT(nA)`, if the MIL goes
/// on with it. The conversion gives a warning.
fn converted<'a>(span: &Span<'a>, entries: &mut Entries, bindings: &mut Bindings<'_>) -> Option<Expr<'a>> {
    const NAME: &str = "INT_TO_DINT";
    if !matches!(entries.peek(), Some(MilEntry::Annotation { key, .. }) if key == "@FE/FUN_START") {
        return None;
    }
    let mut ahead = entries.clone();
    super::call_frame::note(&mut ahead, "@FE/FUN_START").ok()?;
    let (_, operands, types) = super::call_frame::move_entry(&mut ahead).ok()?;
    let table = operands[1].strip_prefix("_lid/")?.split_once('/')?.0;
    let function = bindings.symbols?.declaration(&format!("_lid/{table}/-1"))?;
    if function.name != NAME || types[0] != "A16" {
        return None;
    }
    let recorded = bindings.recorded();
    let found = span.source(&operands[0], "A16", bindings).is_ok();
    bindings.take_back(recorded);
    let callee = Span { raw: NAME, start: span.start };
    found.then(|| Expr::Call(callee, span.end(), vec![Expr::Leaf(span.clone())]))
}

/// The MIL operation an ST operator is compiled to.
pub(super) fn mnemonic(op: &str) -> Option<&'static str> {
    Some(match op {
        "+" => "StAddOp",
        "-" => "StSubOp",
        "**" => "StPowerOp",
        "*" => "StMulOp",
        "/" => "StDivOp",
        "MOD" => "StModOp",
        "=" => "StEqOp",
        "<>" => "StNeOp",
        "<" => "StLtOp",
        "<=" => "StLeOp",
        ">" => "StGtOp",
        ">=" => "StGeOp",
        "AND" | "&" => "BitAndOp",
        "OR" => "BitOrOp",
        "XOR" => "BitXorOp",
        "NOT" | "negate" => "StNotOp",
        _ => return None,
    })
}

/// Whether the next MIL entry can be the first one calculated for this expression.
pub(super) fn starts_with(expr: &Expr<'_>, entry: &MilEntry, bindings: &mut Bindings<'_>) -> bool {
    if bindings.negations == Negations::Each && expr.opened().is_some_and(|opened| starts_with(&opened, entry, bindings)) {
        return true;
    }
    match expr {
        Expr::Paren(_, _, inner) | Expr::Named { value: inner, .. } => starts_with(inner, entry, bindings),
        Expr::Leaf(span) => super::path::indexes(span.raw).into_iter().any(|(start, index)| {
            let mut source = Source { rest: index, offset: span.start + start };
            Expr::parse(&mut source, 0).is_ok_and(|index| starts_with(&index, entry, bindings))
        }),
        Expr::Call(_, _, args) => {
            matches!(entry, MilEntry::Annotation { key, .. } if key == "@FE/FUN_START")
                || args.iter().any(|arg| starts_with(arg, entry, bindings))
        }
        Expr::Op { op, children, .. } => {
            if children.iter().any(|child| starts_with(child, entry, bindings)) {
                return true;
            }
            let MilEntry::Instruction { operation, operands, operand_types, .. } = entry else {
                return false;
            };
            if mnemonic(op) != Some(operation.as_str()) || operands.len() <= children.len() {
                return false;
            }
            // Reading a negative literal records it as folded; only the binding itself may do that.
            let folded = bindings.folded.len();
            let matches = children.iter().zip(operands).zip(operand_types).all(|((child, operand), ty)| {
                child.leaf().is_some_and(|leaf| leaf.source(operand, ty, bindings).is_ok())
            }) || super::chain::terms(expr).is_some_and(|terms| {
                operands.iter().zip(operand_types).take(2).all(|(operand, ty)| {
                    terms.iter().any(|term| {
                        term.leaf().is_some_and(|leaf| leaf.source(operand, ty, bindings).is_ok())
                    })
                })
            });
            bindings.folded.truncate(folded);
            matches
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct Arithmetic {
    types: BTreeMap<String, String>,
    writers: BTreeMap<String, usize>,
    pub operators: Vec<Value>,
    pub calls: Vec<Value>,
}

/// `OUT target` of a BOOL port.
fn coil(entries: &mut Entries) -> Result<(usize, String)> {
    match entries.next() {
        Some(MilEntry::Instruction { position, kind, operation, logic_type, condition, operands, operand_types })
            if kind == "cl" && operation == "OUT" && logic_type.is_empty() && condition == "a" && operand_types == ["Abl"] =>
        {
            let [operand] = <[String; 1]>::try_from(operands).map_err(|_| "invalid ST BOOL port")?;
            Ok((position, operand))
        }
        other => Err(format!("expected ST BOOL port, found {other:?}")),
    }
}

/// Temporaries holding calculated indexes and the positions that wrote them.
#[derive(Default)]
pub(super) struct Calculated(Vec<(String, usize)>);

pub(super) struct Output {
    pub node: Value,
    pub call: Option<usize>,
    pub operand: String,
    pub code: String,
    pub position: usize,
    pub operation: String,
    pub types: Vec<String>,
}

/// The part of a calculated argument at which its value is written: without the parentheses around it, and for
/// a function call the name of the function.
pub(super) fn written(mut node: &Value) -> &Value {
    while node["kind"] == "paren" {
        node = &node["children"][0];
    }
    if node["kind"] == "call" { &node["children"][0] } else { node }
}

impl Arithmetic {
    pub fn is_bool_temp(&self, t: &str) -> bool {
        self.types.get(t).is_some_and(|v| v == "Abl")
    }
    pub fn definitions(&mut self, entries: &mut Entries) -> Result<()> {
        while matches!(entries.peek(),Some(MilEntry::Annotation{key,..}) if key=="@BE/DEF_TEMP") {
            let Some(MilEntry::Annotation { parameters, .. }) = entries.next() else {
                unreachable!()
            };
            let [(id, n), (ty, t), (allocate, no)] = parameters.as_slice() else {
                return Err("invalid ST temporary declaration".into());
            };
            let code = match t.as_str() {
                "BOOL" => "Abl",
                "REAL" => "Ar32",
                "LREAL" => "Ar64",
                "WORD" => "A16",
                "DWORD" => "A32",
                "INT" => "A16s",
                "DINT" => "A32s",
                "TIME" => "A32",
                "STRING" => "Ass",
                _ => return Err(format!("unsupported ST temporary type: {t}")),
            };
            if id != "ID"
                || ty != "TYPE"
                || allocate != "ALLLOC"
                || !matches!(no.as_str(), "NO" | "YES")
                || n.parse::<u32>().is_err()
                || self
                    .types
                    .insert(format!("tl{{id=_iid/{n}}}"), code.into())
                    .is_some()
            {
                return Err("invalid or duplicate ST temporary".into());
            }
        }
        Ok(())
    }
    pub fn finish(&mut self, entries: &mut Entries) -> Result<()> {
        while matches!(entries.peek(),Some(MilEntry::Annotation{key,..}) if key=="@BE/FREE_TEMP") {
            let Some(MilEntry::Annotation { parameters, .. }) = entries.next() else {
                unreachable!()
            };
            let [(key, id)] = parameters.as_slice() else {
                return Err("invalid ST temporary release".into());
            };
            if key != "ID" || self.types.remove(&format!("tl{{id=_iid/{id}}}")).is_none() {
                return Err("unknown ST temporary release".into());
            }
        }
        if self.types.is_empty() {
            Ok(())
        } else {
            Err("unreleased ST temporary".into())
        }
    }

    pub fn used(&mut self, v: &Output, at: usize, op: &str, start: usize, end: usize) {
        if let Some(i) = v.call {
            self.calls[i]["result_uses"] = json!([[at, op, start, end]]);
        }
    }
    fn bind_call(
        &mut self,
        callee: &Span<'_>,
        end: usize,
        result_kind: &str,
        args: &[Expr<'_>],
        entries: &mut Entries,
        bindings: &mut Bindings<'_>,
    ) -> Result<Output> {
        use super::call_frame::{move_entry, note};
        let symbols = bindings.symbols.ok_or("missing ST function declarations")?;
        let ports = ports(callee.raw, args, symbols)?;
        let names: Vec<_> = args
            .iter()
            .map(|arg| if let Expr::Named { formal, .. } = arg { formal.raw } else { "" })
            .collect();
        let written_as = |i: usize, output: bool| match (names[i], output) {
            ("", _) => "argument",
            (_, false) => "input_argument",
            (_, true) => "output_argument",
        };
        let args: Vec<_> = args
            .iter()
            .map(|arg| if let Expr::Named { value, .. } = arg { value.as_ref() } else { arg })
            .collect();
        let mut inputs = Vec::new();
        for &arg in &args {
            inputs.push(if let Expr::Leaf(span) = arg {
                (None, self.calculated_indexes(span, entries, bindings)?)
            } else {
                (Some(self.bind(arg, entries, bindings, "temporary")?), Calculated::default())
            });
        }
        let first = note(entries, "@FE/FUN_START")?;
        let mut nodes = vec![Value::Null; args.len() + 1];
        nodes[0] = node("name", callee.start, callee.end(), callee.raw, vec![]);
        let mut arguments = vec![Value::Null; args.len()];
        let mut rows = vec![0; args.len()];
        let mut table: Option<&str> = None;
        let mut enabled_procedure = false;
        // `Result := SIN_E(En, Eno, x)`: EN and ENO are coils, and the result is read only while EN is ON.
        let mut enabled_value = None;
        if callee.raw.to_ascii_uppercase().ends_with("_E")
            && matches!(entries.peek(), Some(MilEntry::Instruction { kind, .. }) if kind == "lct")
        {
            let [Expr::Leaf(en), Expr::Leaf(eno), ..] = args.as_slice() else {
                return Err("unsupported ST EN/ENO argument".into());
            };
            let (at, saved) = super::conditional::load(entries)?;
            let formal = coil(entries)?.1;
            let frame = formal
                .strip_prefix("_lid/")
                .and_then(|id| id.strip_suffix("/-2"))
                .ok_or("ST function has no EN")?
                .to_owned();
            let declared = |row: i64, name: &str| {
                symbols.declaration(&format!("_lid/{frame}/{row}")).is_some_and(|port| port.name == name && port.type_id == 1)
            };
            if coil(entries)?.1 != format!("_lid/{frame}/-3") || !declared(-2, "EN") || !declared(-3, "ENO") {
                return Err("ST function EN/ENO differ from declaration".into());
            }
            nodes[1] = node("argument", en.start, en.end(), "", vec![en.source(&saved, "Abl", bindings)?.0]);
            rows[0] = -2;
            arguments[0] = json!({"index":0,"kind":"argument","formal_name_written":"","start":en.start,"end":en.end(),"direction":"input","formal_row":-2,"formal_name":"EN","formal_class":"","gates_result":true,"move_position":at,"actual_operand":saved,"actual_source":[],"move_types":["Abl","Abl"]});
            enabled_value = Some((frame, eno));
        }
        let offset = if enabled_value.is_some() { 2 } else { 0 };
        let mut outputs = Vec::new();
        for (i, (&arg, (input, index))) in args.iter().zip(inputs).enumerate().skip(offset) {
            if let Some(port) = ports.as_ref().map(|ports| ports[i]).filter(|port| port.class == "VAR_OUTPUT") {
                let Expr::Leaf(actual) = arg else {
                    return Err("ST output must be writable".into());
                };
                outputs.push((i, port, actual, index));
                continue;
            }
            if let Some(table) = table.filter(|_| enabled_procedure) {
                let decl = symbols
                    .declaration(&format!("_lid/{table}/{i}"))
                    .ok_or("missing ST procedure argument declaration")?;
                if decl.class == "VAR_OUTPUT" {
                    let Expr::Leaf(actual) = arg else {
                        return Err("ST output must be writable".into());
                    };
                    outputs.push((i, decl, actual, index));
                    continue;
                }
            }
            let (at, ops, types) = move_entry(entries)?;
            let formal = symbols
                .declaration(&ops[1])
                .ok_or("unknown ST expression call formal")?;
            if i == 0 && formal.row == -2 {
                enabled_procedure = true;
            }
            let valid_input = match (enabled_procedure, i) {
                (true, 0) => {
                    formal.row == -2
                        && formal.name == "EN"
                        && formal.type_id == 1
                        && formal.class.is_empty()
                        && types[0] == "Abl"
                }
                (true, _) => {
                    formal.row == i as i64
                        && formal.class == "VAR_INPUT"
                        && (formal.matches_code(&types[0])
                            || callee.raw.eq_ignore_ascii_case("ADRSET") && formal.type_id == 207 && types[0] == "A16"
                            || formal.type_id == 220 && (types[0] == "A16"
                                || callee.raw.eq_ignore_ascii_case("BMOV") && formal.row == 1 && types[0] == "Asd"))
                }
                (false, _) => {
                    formal.row == ports.as_ref().map_or((i - offset) as i64 + 1, |ports| ports[i].row)
                        && formal.class == "VAR_INPUT"
                        && enabled_value.as_ref().is_none_or(|(frame, _)| *frame == formal.table)
                }
            };
            if !valid_input
                || table
                    .replace(formal.table.as_str())
                    .is_some_and(|t| t != formal.table)
            {
                return Err("unsupported or inconsistent ST function input order".into());
            }
            let (start, end) = arg.range();
            self.still_hold(&index)?;
            let (value, source) = match (arg, input) {
                (Expr::Leaf(s), None) if !enabled_procedure && (formal.array || formal.type_id == 99) => {
                    (s.moved(&ops[0], &types[0], bindings)?.0, json!([]))
                }
                (Expr::Leaf(s), None) => (s.source(&ops[0], &types[0], bindings)?.0, json!([])),
                (_, Some(v))
                    if v.operand == ops[0]
                        && (v.code == types[0]
                            || matches!(v.code.as_str(), "A16s" | "A16u") && types[0] == "A16"
                            || matches!(v.code.as_str(), "A32s" | "A32u") && types[0] == "A32")
                        && self.writers.get(&v.operand) == Some(&v.position) =>
                {
                    let (writer_start, writer_end) = if let Expr::Call(name, _, _) = arg {
                        (name.start, name.end())
                    } else {
                        let node = written(&v.node);
                        (node["start"].as_u64().unwrap() as usize, node["end"].as_u64().unwrap() as usize)
                    };
                    self.used(&v, at, "MOV", start, end);
                    let source = json!([v.position, v.operation, writer_start, writer_end]);
                    (v.node, source)
                }
                _ => return Err("ST function argument differs from producing temporary".into()),
            };
            nodes[i + 1] = node(written_as(i, false), start, end, names[i], vec![value]);
            rows[i] = formal.row;
            arguments[i] = json!({"index":i,"kind":written_as(i, false),"formal_name_written":names[i],"start":start,"end":end,"direction":"input","formal_row":formal.row,"formal_name":formal.name,"formal_class":formal.class,"move_position":at,"actual_operand":ops[0],"actual_source":source,"move_types":types});
            let label = ops[0].strip_prefix("A{a=l{id=").and_then(|rest| rest.split_once('}')).map_or(ops[0].as_str(), |(id, _)| id);
            if symbols.declaration(label).is_some_and(|label| label.type_id == 4) {
                arguments[i]["signed"] = json!(true);
            }
        }
        let table = table.ok_or("ST expression function has no formal table")?;
        let header = symbols
            .declaration(&format!("_lid/{table}/-1"))
            .ok_or("missing ST function header")?;
        if !header.name.eq_ignore_ascii_case(callee.raw) {
            return Err(format!(
                "ST function name {} differs from {}",
                callee.raw, header.name
            ));
        }
        let Some(MilEntry::Instruction {
            position: at,
            kind,
            operation,
            condition,
            logic_type,
            operands,
            operand_types,
        }) = entries.next()
        else {
            return Err("missing expression FUNCALL".into());
        };
        let [id] = operands.as_slice() else {
            return Err("invalid expression FUNCALL".into());
        };
        let pou = id
            .strip_prefix("e{id=_pouid/")
            .and_then(|i| i.strip_suffix('}'))
            .filter(|n| n.parse::<u64>().is_ok())
            .ok_or("invalid ST procedure id")?;
        if kind != "cl"
            || operation != "FUNCALL"
            || condition != "a"
            || !logic_type.is_empty()
            || operand_types != ["fun"]
        {
            return Err("invalid ST FUNCALL".into());
        }
        let origin = if let Some(p) = symbols.pou(pou) {
            if p.kind != crate::symbols::PouKind::Function || p.table.as_deref() != Some(table) {
                return Err("ST project function formal table differs".into());
            }
            "project"
        } else {
            "external"
        };
        if let Some((frame, eno)) = &enabled_value {
            let (_, read) = super::conditional::load(entries)?;
            let (at, saved) = coil(entries)?;
            let (_, enable) = super::conditional::load(entries)?;
            if read != format!("_lid/{frame}/-3") || enable != format!("_lid/{frame}/-2") {
                return Err("ST function EN/ENO differ from declaration".into());
            }
            let (value, _) = eno.address(&saved, "Abl", bindings)?;
            nodes[2] = node("argument", eno.start, eno.end(), "", vec![value]);
            rows[1] = -3;
            arguments[1] = json!({"index":1,"kind":"argument","formal_name_written":"","start":eno.start,"end":eno.end(),"direction":"output","formal_row":-3,"formal_name":"ENO","formal_class":"","move_position":at,"actual_operand":saved,"actual_source":[],"move_types":["Abl","Abl"]});
        } else {
            super::conditional::enabled(entries)?;
        }
        for (i, formal, span, index) in outputs {
            self.still_hold(&index)?;
            let (at, ops, types) = move_entry(entries)?;
            let socket_done = formal.type_id == 246 && types.as_slice() == ["Aba", "Aba"]
                && matches!(header.name.as_str(), "GP_CONOPEN" | "GP_CONCLOSE" | "GP_SOCSND" | "GP_SOCRCV");
            let adrset_result = header.name == "ADRSET" && formal.type_id == 223 && types.as_slice() == ["A32", "A32"];
            if ops[0] != format!("_lid/{table}/{}", formal.row)
                || !(formal.matches_code(&types[0]) || (formal.type_id == 220 && types[0] == "A16") || socket_done || adrset_result)
            {
                return Err("ST procedure output MOV differs from formal".into());
            }
            let (start, end) = (span.start, span.end());
            let (value, _) = span.address(&ops[1], if socket_done { "Abl" } else { &types[1] }, bindings)?;
            nodes[i + 1] = node(written_as(i, true), start, end, names[i], vec![value]);
            rows[i] = formal.row;
            arguments[i] = json!({"index":i,"kind":written_as(i, true),"formal_name_written":names[i],"start":start,"end":end,"direction":"output","formal_row":formal.row,"formal_name":formal.name,"formal_class":formal.class,"move_position":at,"actual_operand":ops[1],"actual_source":[],"move_types":types});
        }
        let (position, ops, types) = move_entry(entries)?;
        let result_row = if enabled_procedure {
            let eno = symbols
                .declaration(&format!("_lid/{table}/-3"))
                .ok_or("ST procedure ENO missing")?;
            if origin != "external"
                || header.type_id != 290
                || eno.name != "ENO"
                || eno.type_id != 1
                || types[0] != "Abl"
            {
                return Err("ST procedure ENO result differs from declaration".into());
            }
            -3
        } else {
            -1
        };
        if ops[0] != format!("_lid/{table}/{result_row}") {
            return Err("ST function result reads wrong formal".into());
        }
        let operand = ops[1].clone();
        let code = types[0].clone();
        if let Some(declared) = self.types.get(&operand) {
            if !(*declared == code
                || declared == "A16s" && code == "A16"
                || declared == "A32s" && code == "A32")
            {
                return Err("ST function result temporary type differs".into());
            }
            self.writers.insert(operand.clone(), position);
        } else if result_kind != "assignment_target" {
            return Err("ST function result temporary missing".into());
        }
        let last = note(entries, "@FE/FUN_END")?;
        let call = self.calls.len();
        let reads = json!([[position, operand]]);
        let result_types = json!([types]);
        let (results, result_types, enos, eno_types) = if enabled_procedure {
            (json!([]), json!([]), reads, result_types)
        } else {
            (reads, result_types, json!([]), json!([]))
        };
        self.calls.push(json!({
            "start":callee.start, "end":end, "callee":header.name, "status":"bound",
            "reason":"", "callee_table":table, "frame_start":first, "funcall_position":at,
            "frame_end":last, "arguments":arguments, "formal_rows":rows, "result_uses":[],
            "callee_pou":pou, "callee_origin":origin, "result_reads":results,
            "result_types":result_types, "eno_reads":enos, "eno_types":eno_types,
        }));
        Ok(Output {
            node: node("call", callee.start, end, "", nodes),
            call: Some(call),
            operand,
            code,
            position,
            operation: "MOV".into(),
            types,
        })
    }
    pub(super) fn holds(&self, temporary: &str, code: &str) -> bool {
        self.types.get(temporary).is_some_and(|declared| declared == code)
    }
    pub(super) fn wrote(&mut self, temporary: &str, position: usize) {
        self.writers.insert(temporary.into(), position);
    }
    pub(super) fn written_at(&self, temporary: &str, position: usize) -> bool {
        self.writers.get(temporary) == Some(&position)
    }
    pub fn is_temporary(&self, operand: &str) -> bool {
        self.types.contains_key(operand)
    }
    /// Bind the operations that calculate the indexes of a reference, before its own MIL.
    pub fn calculated_indexes(
        &mut self,
        span: &Span<'_>,
        entries: &mut Entries,
        bindings: &mut Bindings<'_>,
    ) -> Result<Calculated> {
        let mut calculated = Vec::new();
        for (start, index) in super::path::indexes(span.raw) {
            let start = span.start + start;
            let mut source = Source { rest: index, offset: start };
            let inner = Expr::parse(&mut source, 0)?;
            source.spaces()?;
            if !source.rest.is_empty() {
                return Err("invalid array index expression".into());
            }
            if let Some(leaf) = inner.leaf() {
                // The index of an element used as an index, as in `LIST[ORDER[Pos + 1]]`.
                calculated.extend(self.calculated_indexes(leaf, entries, bindings)?.0);
            } else {
                let value = self.bind(&inner, entries, bindings, "temporary")?;
                if !matches!(value.code.as_str(), "A16s" | "A32s") {
                    return Err("invalid calculated index type".into());
                }
                bindings
                    .calculated
                    .insert(start, (value.operand.clone(), value.node));
                calculated.push((value.operand, value.position));
            }
        }
        Ok(Calculated(calculated))
    }
    /// The index temporaries must still hold the values of the operations bound for them.
    pub fn still_hold(&self, calculated: &Calculated) -> Result<()> {
        if calculated.0.iter().all(|(operand, position)| self.writers.get(operand) == Some(position)) {
            Ok(())
        } else {
            Err("ST calculated index was overwritten before use".into())
        }
    }
    /// Bind an expression as it is written or, if the MIL differs from that, with its negations opened: all of them,
    /// and then each one or not. A form that fits as it is written is never read in another way.
    pub fn bind(
        &mut self,
        expr: &Expr<'_>,
        entries: &mut Entries,
        bindings: &mut Bindings<'_>,
        result_kind: &str,
    ) -> Result<Output> {
        let Some(opened) = expr.opened() else {
            let Some(other) = expr.inverted_with_call() else {
                return self.bind_as_is(expr, entries, bindings, result_kind);
            };
            let before = (self.clone(), entries.clone(), bindings.recorded());
            return self.bind_as_is(expr, entries, bindings, result_kind).or_else(|error| {
                (*self, *entries) = (before.0, before.1);
                bindings.take_back(before.2);
                self.bind_as_is(&other, entries, bindings, result_kind).map_err(|_| error)
            });
        };
        let outer = bindings.negations;
        let ways: &[_] = match outer {
            Negations::Try => &[(expr, Negations::Written), (&opened, Negations::Written), (expr, Negations::Each)],
            Negations::Written => return self.bind_as_is(expr, entries, bindings, result_kind),
            Negations::Each => &[(expr, Negations::Each), (&opened, Negations::Each)],
        };
        let before = (self.clone(), entries.clone(), bindings.recorded());
        // The message names what is written.
        let mut first = None;
        for (way, negations) in ways {
            bindings.negations = *negations;
            let result = self.bind_as_is(way, entries, bindings, result_kind);
            bindings.negations = outer;
            match result {
                Ok(output) => return Ok(output),
                Err(error) => first.get_or_insert(error),
            };
            (*self, *entries) = (before.0.clone(), before.1.clone());
            bindings.take_back(before.2.clone());
        }
        Err(first.unwrap_or_default())
    }

    fn bind_as_is(
        &mut self,
        expr: &Expr<'_>,
        entries: &mut Entries,
        bindings: &mut Bindings<'_>,
        result_kind: &str,
    ) -> Result<Output> {
        if let Expr::Call(name, end, args) = expr {
            return self.bind_call(name, *end, result_kind, args, entries, bindings);
        }
        if let Expr::Paren(start, end, inner) = expr {
            let mut result = self.bind(inner, entries, bindings, result_kind)?;
            result.node = node("paren", *start, *end, "", vec![result.node]);
            return Ok(result);
        }
        if let Some(terms) = super::chain::terms(expr) {
            return self.bind_chain(expr, &terms, entries, bindings, result_kind);
        }
        let Expr::Op {
            start,
            end,
            op,
            children,
        } = expr
        else {
            return Err("expected ST operator".into());
        };
        let (op, children) = &entries
            .peek()
            .and_then(|entry| inverted(op, children, entry))
            .unwrap_or((op, children));
        let logic = matches!(*op, "AND" | "&" | "OR" | "XOR");
        // GX Works3 calculates the more complex side of AND and OR first. When both sides start with a
        // call it keeps the written order (ST_CALLS of samples/st-operation-order.gx3), which is all that
        // can be told here: the start of a call matches any call. Another order would not bind below.
        let right_first = match (*children, entries.peek()) {
            ([left, right], Some(entry)) if logic => {
                !starts_with(left, entry, bindings) && starts_with(right, entry, bindings)
            }
            _ => false,
        };
        let mut inputs = Vec::new();
        let mut indexes = Vec::new();
        for at in 0..children.len() {
            let child = &children[if right_first { 1 - at } else { at }];
            if let Some(span) = child.leaf() {
                let calculated = self.calculated_indexes(span, entries, bindings)?;
                indexes.push(calculated);
                inputs.push(None);
            } else {
                indexes.push(Calculated::default());
                inputs.push(Some(self.bind(child, entries, bindings, "temporary")?));
            }
        }
        if right_first {
            inputs.reverse();
        }
        for (child, input) in children.iter().zip(&mut inputs) {
            if let (None, Expr::Leaf(span)) = (&input, child) {
                if let Some(call) = converted(span, entries, bindings) {
                    *input = Some(self.bind(&call, entries, bindings, "temporary")?);
                }
            }
        }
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
            return Err(format!("missing ST expression MIL at {start} ({op})"));
        };
        let arity = children.len();
        let ty = operand_types
            .first()
            .map(String::as_str)
            .unwrap_or_default();
        let out = match (*op, ty) {
            ("+" | "-" | "*" | "/", "Ar32" | "Ar64" | "A16s" | "A16u" | "A32s" | "A32u")
            | ("**" | "negate", "Ar32")
            | ("negate", "A16s" | "A32s" | "Ar64")
            | ("AND" | "&" | "OR" | "XOR" | "NOT", "Abl" | "A16u" | "A32u")
            | ("MOD", "A16s" | "A16u" | "A32s" | "A32u") => ty,
            ("=", "Ar32" | "A16s" | "A16u" | "A32s" | "A32u" | "Abl" | "Ass")
            | ("<>", "Ar32" | "A16s" | "A16u" | "A32s" | "A32u" | "Abl")
            | ("<" | ">", "Ar64" | "Ar32" | "A16s" | "A16u" | "A32s" | "A32u" | "Ass")
            | ("<=" | ">=", "Ar64" | "Ar32" | "A16s" | "A16u" | "A32s" | "A32u") => "Abl",
            _ => return Err(format!("unsupported ST operator {op} ({ty})")),
        };
        let (mil_kind, mil_condition) = if logic {
            ("cl", "a")
        } else {
            ("m", "")
        };
        if kind != mil_kind
            || mnemonic(op) != Some(operation.as_str())
            || !logic_type.is_empty()
            || condition != mil_condition
            || operands.len() != arity + 1
            || operand_types.len() != arity + 1
            || !operand_types[..arity].iter().all(|t| t == ty)
            || operand_types[arity] != out
        {
            return Err(format!("ST位置{start}の {op} とMIL {operation} が不一致"));
        }
        let mut nodes = Vec::new();
        let mut kinds = Vec::new();
        let reversed = logic && match inputs.as_slice() {
            [Some(left), None] => left.operand != operands[0] && left.operand == operands[1],
            [None, Some(right)] => right.operand != operands[1] && right.operand == operands[0],
            [Some(left), Some(right)] => {
                left.operand != right.operand && left.operand == operands[1] && right.operand == operands[0]
            }
            _ => false,
        };
        for calculated in &indexes {
            self.still_hold(calculated)?;
        }
        for (i, (input, child)) in inputs.into_iter().zip(children.iter()).enumerate() {
            let i = if reversed { 1 - i } else { i };
            let (n, k) = match (input, child.leaf()) {
                (None, Some(leaf)) => {
                    let (value, kind) = leaf.source(&operands[i], ty, bindings)?;
                    (child.wrap_leaf(value), kind)
                }
                (Some(v), _)
                    if (v.code == ty
                        || v.code == "A32" && matches!(ty, "A32s" | "A32u")
                        || v.code == "A16" && matches!(ty, "A16s" | "A16u"))
                        && v.operand == operands[i]
                        && self.writers.get(&v.operand) == Some(&v.position) =>
                {
                    self.used(&v, position, &operation, *start, *end);
                    (v.node, "temporary")
                }
                _ => return Err(format!("ST位置{start}の一時変数が生成元と不一致")),
            };
            nodes.push(n);
            kinds.push(k);
        }
        let operand = operands[arity].clone();
        if result_kind == "temporary" {
            let declared = declared_type(out);
            if self.types.get(&operand).map(String::as_str) != Some(declared) {
                return Err("ST temporary destination type mismatch".into());
            }
            self.writers.insert(operand.clone(), position);
        }
        let symbol = if *op == "negate" { "-" } else { *op };
        self.operators.push(json!({"start":start,"end":end,"operator":symbol,"arity":arity,"status":"bound","position":position,"operation":operation,"operand_kinds":kinds,"result":result_kind,"operand_types":operand_types,"reason":""}));
        Ok(Output {
            call: None,
            node: node(
                if arity == 1 { "unary" } else { "binary" },
                *start,
                *end,
                symbol,
                nodes,
            ),
            operand,
            code: out.into(),
            position,
            operation,
            types: operand_types,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{ports, Expr, Source};
    use crate::symbols::Symbols;

    /// The formals the arguments of a call are for, or why the call is refused.
    fn formals(call: &str) -> Result<String, String> {
        let symbols = Symbols::of_function(
            "FN_OUT",
            &[(-1, "FN_OUT", "VAR_OUTPUT_RETURN"), (3, "nSum", "VAR_OUTPUT"), (1, "nA", "VAR_INPUT"), (2, "nB", "VAR_INPUT")],
        );
        let Expr::Call(callee, _, args) = Expr::parse(&mut Source { offset: 0, rest: call }, 0)? else {
            panic!("{call} is not a call")
        };
        Ok(ports(callee.raw, &args, &symbols)?.map_or("saved".into(), |ports| {
            ports.iter().map(|port| port.name.as_str()).collect::<Vec<_>>().join(" ")
        }))
    }

    #[test]
    fn arguments_find_the_formals_of_a_function_with_outputs() {
        assert_eq!(formals("FN_OUT(7, 2, x)").unwrap(), "nA nB nSum");
        assert_eq!(formals("FN_OUT(NB := 2, nSum => x, nA := 7)").unwrap(), "nB nSum nA");
        // An output may be left out if the names are written.
        assert_eq!(formals("FN_OUT(nA := 7, nB := 2)").unwrap(), "nA nB");
        assert_eq!(formals("MAX(1, 2)").unwrap(), "saved");
        for (call, reason) in [
            ("FN_OUT(7, 2)", "has 3 arguments, 2 written"),
            ("FN_OUT(7, nB := 2, nSum => x)", "has 3 arguments, 3 written"),
            ("FN_OUT(nA := 7, nA := 2)", "nA is written twice"),
            ("FN_OUT(nA := 7, nC := 2)", "unknown ST function formal FN_OUT.nC"),
            ("FN_OUT(nA := 7, nSum := x)", "unknown ST function formal FN_OUT.nSum"),
            ("MAX(IN1 := 1, IN2 := 2)", "is not in the project"),
        ] {
            let error = formals(call).unwrap_err();
            assert!(error.contains(reason), "{call}: {error}");
        }
    }
}
