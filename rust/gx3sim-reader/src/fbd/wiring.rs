//! Compare the connected sheet with the typed transfers in each compiled call frame.
use super::{calls::Bindings, direct, frames, source::Diagram, Result};
use crate::{mil::MilEntry, symbols::Symbols, Archive};
use gx3sim_ir::fbd::{CallOutput, LogicBlockTrace, LogicPinRead};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Default, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(super) struct Call {
    pub(super) name: String,
    pub(super) instance: Option<String>,
    pub(super) inputs: Vec<(String, String)>,
    pub(super) outputs: Vec<(String, String)>,
}
impl Call {
    fn sort(&mut self) {
        self.inputs.sort();
        // Temporary IDs and XML local IDs use different spellings. Place wires
        // to other blocks after named targets before pairing a fan-out port.
        let internal = |v: &str| temp(v).is_some() || v.starts_with('\0');
        self.outputs.sort_by(|(a, x), (b, y)| {
            a.cmp(b)
                .then_with(|| internal(x).cmp(&internal(y)))
                .then_with(|| x.cmp(y))
        });
    }
}

fn canonical(s: &str) -> String {
    if let Ok((name, _)) = direct(s) {
        return name;
    }
    let upper = s.to_uppercase();
    if let Some(raw) = upper.strip_prefix('K') {
        if let Some(split) = raw.find(|c: char| c.is_ascii_alphabetic()) {
            if let Some((width, base)) = raw[..split]
                .parse::<u8>()
                .ok()
                .zip(crate::device::parse(&raw[split..]))
            {
                if base.bit && (1..=8).contains(&width) {
                    return format!("K{width}{}", base.name());
                }
            }
        }
    }
    if let Some(n) = s
        .strip_prefix(['K', 'k'])
        .and_then(|v| v.parse::<i64>().ok())
    {
        return n.to_string();
    }
    if let Some(n) = upper
        .strip_prefix('H')
        .filter(|v| v.bytes().all(|digit| digit.is_ascii_hexdigit()))
        .and_then(|v| u32::from_str_radix(v, 16).ok())
    {
        return format!("H{n:X}");
    }
    if let Some(n) = s
        .strip_prefix(['E', 'e'])
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|n| n.is_finite())
    {
        return n.to_string();
    }
    if let Ok(n) = s.parse::<f64>() {
        return n.to_string();
    }
    s.to_uppercase()
}

type Transfers = Vec<(String, String)>;

fn worksheet(d: &Diagram) -> Result<(Vec<Call>, Transfers, Vec<u32>)> {
    let mut calls = BTreeMap::new();
    let mut used = BTreeSet::new();
    let expression = |id: &u32| {
        d.variables
            .get(id)
            .and_then(|v| v.expression.as_deref())
            .map(canonical)
            .ok_or_else(|| format!("missing FBD expression at {id}"))
    };
    let mut links = BTreeSet::new();
    for (&id, b) in &d.blocks {
        let mut call = Call {
            name: b.name.to_uppercase(),
            instance: b.instance.as_deref().map(canonical),
            ..Default::default()
        };
        for (pin, link) in &b.inputs {
            let Some(link) = link else { continue };
            let value = if let Some(formal) = &link.formal {
                if !d
                    .blocks
                    .get(&link.source)
                    .is_some_and(|producer| producer.outputs.contains(formal))
                {
                    return Err(format!("unknown FBD output at {id}/{pin}"));
                }
                let token = format!("\0{}/{}", link.source, formal);
                links.insert((link.source, formal.to_uppercase(), token.clone()));
                token
            } else {
                if !d
                    .variables
                    .get(&link.source)
                    .is_some_and(|v| v.input || v.in_out)
                {
                    return Err(format!("invalid FBD variable at {id}/{pin}"));
                }
                used.insert(link.source);
                expression(&link.source)?
            };
            let input = if d.negated_inputs.contains(&(id, pin.clone())) {
                format!("\u{1}{value}")
            } else {
                value.clone()
            };
            call.inputs.push((pin.to_uppercase(), input));
            if b.outputs.contains(pin) {
                call.outputs.push((pin.to_uppercase(), value));
            }
        }
        calls.insert(id, call);
    }
    for (source, pin, token) in links {
        calls.get_mut(&source).unwrap().outputs.push((pin, token));
    }
    let mut transfers = vec![];
    for (&id, v) in &d.variables {
        let Some(link) = &v.reference else { continue };
        let target = expression(&id)?;
        if let Some(b) = d.blocks.get(&link.source) {
            let pin = link
                .formal
                .as_deref()
                .filter(|p| b.outputs.contains(*p))
                .ok_or("missing source block output port")?;
            calls
                .get_mut(&link.source)
                .unwrap()
                .outputs
                .push((pin.to_uppercase(), target));
        } else {
            if link.formal.is_some()
                || !d
                    .variables
                    .get(&link.source)
                    .is_some_and(|v| v.input || v.in_out)
            {
                return Err(format!("invalid source for FBD transfer {id}"));
            }
            transfers.push((expression(&link.source)?, target));
            used.insert(link.source);
        }
        used.insert(id);
    }
    for (&id, v) in &d.variables {
        if !used.contains(&id) && !(v.in_out && v.reference.is_none() && v.expression.is_some()) {
            return Err(format!("unconnected FBD variable {id}"));
        }
    }
    let mut calls: Vec<_> = calls.into_iter().map(|(id, call)| (call, id)).collect();
    for (c, _) in &mut calls {
        c.sort();
    }
    calls.sort();
    let (calls, ids) = calls.into_iter().unzip();
    transfers.sort();
    Ok((calls, transfers, ids))
}

fn label_path<'a>(
    raw: &str,
    s: &'a Symbols,
    scope: &str,
) -> Option<(String, &'a crate::symbols::Declaration)> {
    if let Some(key) = raw.strip_prefix("l{id=").and_then(|r| r.strip_suffix('}')) {
        let d = s.declaration(key)?;
        return (d.table == scope || s.global(&d.table)).then(|| (d.name.clone(), d));
    }
    let (base, member) = raw
        .strip_prefix("I{b=")?
        .strip_suffix("}}")?
        .rsplit_once(":m=pl{id=")
        .or_else(|| {
            raw.strip_prefix("I{b=")?
                .strip_suffix("}}")?
                .rsplit_once(":m=l{id=")
        })?;
    let (name, base) = label_path(base, s, scope)?;
    let d = s.declaration(member)?;
    (base.target_table.as_deref() == Some(&d.table)).then(|| (format!("{name}.{}", d.name), d))
}
/// A device modified by an index register, such as `D20Z1:D`, `ZR16LZ0` or `M40LZ1`.
fn indexed_device(raw: &str) -> Option<String> {
    let (base, index) = raw.strip_prefix("M{b=d{s=")?.strip_suffix(":vt=nn}}")?.split_once("}:m=d{s=")?;
    let (register, number) = index.split_once("s:a=").filter(|(register, _)| matches!(*register, "Z" | "LZ"))?;
    let number = number.parse::<u8>().ok()?;
    let (area, base) = base.split_once(":a=")?;
    let (address, vt) = base.split_once(":vt=")?;
    // The address is saved in decimal, but written in hexadecimal for such as W and B.
    let first = format!("{area}0");
    let device = crate::device::parse(&first).filter(|device| device.area == area && area != "Z")?;
    let suffix = match vt {
        "nn" => "",
        "ud" if !device.bit => ":UD",
        "d" if !device.bit => ":D",
        "r" if !device.bit => ":E",
        _ => return None,
    };
    Some(format!("{}{register}{number}{suffix}", device.name_at(address.parse().ok()?)))
}
pub(super) fn actual(raw: &str, s: &Symbols, scope: &str) -> Result<String> {
    if let Some(z) = crate::device::parse(raw).filter(|v| v.area == "Z") {
        return Ok(z.name());
    }
    if let Some(name) = indexed_device(raw) {
        return Ok(name);
    }
    // A long index register is one 32-bit value.
    if let Some(number) = raw.strip_prefix("d{s=LZ:a=").and_then(|s| s.strip_suffix(":vt=nn}")) {
        return number.parse::<u8>().map(|number| format!("LZ{number}")).map_err(|_| format!("invalid FBD device {raw}"));
    }
    for (prefix, width) in [("c{s=K_1:v=", 16), ("c{s=K_2:v=", 32)] {
        if let Some(body) = raw
            .strip_prefix(prefix)
            .and_then(|s| s.strip_suffix(":si=u}"))
        {
            let (raw, display) = body.split_once(":t=").unwrap_or((body, body));
            if raw == display && raw.parse::<u64>().is_ok_and(|n| n < (1u64 << width)) {
                return Ok(canonical(display));
            }
        }
    }
    if let Some(v) = raw.strip_prefix("M{b=d{s=B:a=") {
        if let Some((addr, suffix)) = v.split_once(":vt=nn}:m=") {
            if let Ok(addr) = addr.parse::<u32>() {
                if let Some(width) = suffix
                    .strip_prefix("c{s=Ks:v=")
                    .and_then(|s| s.strip_suffix("}}"))
                    .and_then(|s| s.parse::<u8>().ok())
                    .filter(|w| (1..=8).contains(w))
                {
                    return Ok(format!("K{width}B{addr:X}"));
                }
            }
        }
    }
    if temp(raw).is_some() {
        return Ok(raw.to_owned());
    }
    if let Some((base, index)) = raw
        .strip_prefix("A{a=l{id=")
        .and_then(|v| v.strip_suffix("]}"))
        .and_then(|v| v.split_once("}:i=["))
    {
        if let Some(d) = s
            .declaration(base)
            .filter(|d| d.array && (d.table == scope || s.global(&d.table)))
        {
            if let Some(n) = index
                .strip_prefix("d{s=Z:a=")
                .and_then(|s| s.strip_suffix(":vt=nn}"))
                .and_then(|s| s.parse::<u32>().ok())
            {
                return Ok(canonical(&format!("{}[Z{n}]", d.name)));
            }
            if let Some((index_name, index_decl)) = label_path(index, s, scope) {
                if index_decl.matches_code("A16") || index_decl.matches_code("A32") {
                    return Ok(canonical(&format!("{}[{index_name}]", d.name)));
                }
            }
            if index.starts_with("c{s=K_1:v=") {
                let index = actual(index, s, scope)?
                    .parse::<i16>()
                    .map_err(|_| "invalid FBD array index")?;
                return Ok(canonical(&format!("{}[{index}]", d.name)));
            }
        }
    }
    if let Some(d) = s.declaration(raw) {
        if d.table == scope || s.global(&d.table) {
            return Ok(canonical(&d.name));
        }
    }
    if let Ok((name, _)) = direct(raw) {
        return Ok(name);
    }
    if matches!(
        raw,
        "d{s=SM:a=400:t=true:vt=nn}" | "d{s=SM:a=400:t=TRUE:vt=nn}"
    ) {
        return Ok("TRUE".into());
    }
    if raw == "d{s=SM:a=400:t=1:vt=nn}" {
        return Ok("1".into());
    }
    if raw == "d{s=SM:a=401:t=0:vt=nn}" {
        return Ok("0".into());
    }
    if let Some((area, tail)) = raw
        .strip_prefix("d{s=")
        .and_then(|v| v.strip_suffix('}'))
        .and_then(|v| v.split_once(":a="))
    {
        if let Some((address, vt)) = tail.split_once(":vt=") {
            if let Ok(address) = address.parse::<u32>() {
                let spelling = match area {
                    "D" | "R" | "ZR" => Some(format!("{area}{address}")),
                    "W" | "SW" => Some(format!("{area}{address:X}")),
                    _ => None,
                };
                let suffix = match vt {
                    "r" => Some(":E"),
                    "d" => Some(":D"),
                    "u" => Some(":U"),
                    "ud" => Some(":UD"),
                    "uw" => Some(":UW"),
                    _ => None,
                };
                if let Some((name, suffix)) = spelling.zip(suffix) {
                    return Ok(format!("{name}{suffix}"));
                }
            }
        }
    }
    if let Some((word, bit)) = raw
        .strip_prefix("M{b=")
        .and_then(|s| s.strip_suffix("}}"))
        .and_then(|s| s.rsplit_once(":m=c{s=Dots:v="))
    {
        if let (Some((path, decl)), Ok(bit)) = (label_path(word, s, scope), bit.parse::<u8>()) {
            let width = if decl.matches_code("A16") {
                16
            } else if decl.matches_code("A32") {
                32
            } else {
                0
            };
            if bit < width {
                return Ok(canonical(&format!("{path}.{bit:X}")));
            }
        }
        if let Some(decimal) = word
            .strip_prefix("d{s=D:a=")
            .and_then(|s| s.strip_suffix(":vt=nn}"))
            .and_then(|s| s.parse::<u32>().ok())
        {
            if let Ok(bit) = bit.parse::<u8>() {
                if bit < 16 {
                    return Ok(format!("D{decimal}.{bit:X}"));
                }
            }
        }
    }
    if raw.starts_with("I{b=") {
        if let Some((name, _)) = label_path(raw, s, scope) {
            return Ok(canonical(&name));
        }
    }
    if raw == "d{s=SM:a=401:t=false:vt=nn}" {
        return Ok("FALSE".into());
    }
    if let Some(body) = raw.strip_prefix("c{s=H_1:v=").and_then(|s| {
        s.strip_suffix(":si=s}")
            .or_else(|| s.strip_suffix(":si=u}"))
    }) {
        let (value, shown) = body
            .split_once(":t=")
            .map_or((body, None), |(v, t)| (v, Some(t)));
        if let Ok(value) = value.parse::<i32>() {
            if (-32768..=65535).contains(&value) {
                let hex = format!("H{:X}", value as u16);
                if shown.is_none_or(|t| canonical(t) == hex) {
                    return Ok(hex);
                }
            }
        }
    }
    if let Some(raw) = raw
        .strip_prefix("c{s=K_2:v=")
        .and_then(|s| s.strip_suffix(":si=s}"))
    {
        let (number, shown) = raw.split_once(":t=").unwrap_or((raw, raw));
        if let Ok(value) = number.parse::<i32>() {
            if shown == number {
                return Ok(value.to_string());
            }
            let text = shown.to_ascii_uppercase();
            if let Some(literal) = text.strip_prefix("T#") {
                let milliseconds = literal
                    .strip_suffix("MS")
                    .and_then(|n| n.parse::<i32>().ok())
                    .or_else(|| {
                        literal
                            .strip_suffix('S')?
                            .parse::<i32>()
                            .ok()?
                            .checked_mul(1000)
                    });
                if milliseconds == Some(value) {
                    return Ok(text);
                }
            }
        }
    }
    if let Some(n) = raw
        .strip_prefix("c{s=K_1:v=")
        .and_then(|s| s.strip_suffix(":si=s}"))
    {
        let (value, shown) = n.split_once(":t=").unwrap_or((n, n));
        if value.parse::<i16>().is_ok() && value == shown {
            return Ok(canonical(value));
        }
    }
    if let Some(bits) = raw
        .strip_prefix("c{s=E_2n:v=")
        .and_then(|v| v.strip_suffix('}'))
        .and_then(|b| u32::from_str_radix(b, 16).ok())
    {
        let n = f32::from_bits(bits);
        if n.is_finite() {
            return Ok(n.to_string());
        }
    }
    if let Some((bits, shown)) = raw
        .strip_prefix("c{s=E_2n:v=")
        .and_then(|x| x.strip_suffix('}'))
        .and_then(|x| x.split_once(":t="))
    {
        let saved = u32::from_str_radix(bits, 16).ok();
        // GX Works3 converts seven digits of what is written.
        if saved.is_some()
            && (shown.parse::<f32>().ok().map(f32::to_bits) == saved || gx3sim_ir::real_constant(shown).map(f32::to_bits) == saved)
        {
            return Ok(canonical(shown));
        }
    }
    Err(format!(
        "unresolved FBD source operand {raw} in scope {scope}"
    ))
}

struct Op<'a> {
    position: usize,
    op: &'a str,
    args: &'a [String],
    types: &'a [String],
}
fn op(entry: &MilEntry) -> Result<Op<'_>> {
    match entry {
        MilEntry::Instruction {
            position,
            kind,
            operation,
            logic_type,
            condition,
            operands,
            operand_types,
            ..
        } if condition == "a"
            && operands.len() == operand_types.len()
            && ((kind == "cl" && logic_type.is_empty())
                || (kind == "lct" && logic_type == "l" && operation == "A")) =>
        {
            Ok(Op {
                position: *position,
                op: operation,
                args: operands,
                types: operand_types,
            })
        }
        _ => Err(format!("unsupported FBD wiring instruction {entry:?}")),
    }
}
fn consume<'a>(seq: &mut &'a [MilEntry], name: &str) -> Result<Op<'a>> {
    let (head, rest) = seq.split_first().ok_or("incomplete FBD frame")?;
    let i = op(head)?;
    if i.op != name {
        return Err(format!("expected {name} in FBD frame, got {}", i.op));
    }
    *seq = rest;
    Ok(i)
}
fn load(seq: &mut &[MilEntry]) -> Result<String> {
    let i = consume(seq, "A")?;
    if i.types != ["Abl"] {
        return Err("invalid FBD bit load".into());
    }
    Ok(i.args[0].clone())
}
fn always(value: &str) -> bool {
    matches!(value, "SM400" | "d{s=SM:a=400:t=TRUE:vt=nn}")
}
fn mov<'a>(seq: &mut &'a [MilEntry]) -> Result<(&'a str, &'a str, &'a str)> {
    let i = consume(seq, "MOV")?;
    if i.types.len() != 2 || i.types[0] != i.types[1] {
        return Err("unsupported typed FBD transfer".into());
    }
    Ok((&i.args[0], &i.args[1], &i.types[0]))
}
fn marker(e: &MilEntry) -> Option<&str> {
    if let MilEntry::Annotation { key, .. } = e {
        Some(key)
    } else {
        None
    }
}
fn temp(raw: &str) -> Option<&str> {
    raw.strip_prefix("tl{id=_iid/")?.strip_suffix('}')
}

fn frame(
    mut entries: &[MilEntry],
    function: bool,
    prior: Option<&str>,
    bound: &Bindings,
    symbols: &Symbols,
    scope: &str,
    trace: bool,
) -> Result<(Call, Option<LogicTraceCandidate>)> {
    let name = if function { "FUNCALL" } else { "FBCALL" };
    let at = entries
        .iter()
        .find_map(|e| match e {
            MilEntry::Instruction {
                position,
                operation,
                ..
            } if operation == name => Some(*position),
            _ => None,
        })
        .ok_or("missing verified call")?;
    let (mut call, table, base, trace_result, invocation) = if function {
        let f = bound
            .functions
            .iter()
            .find(|v| v["position"] == at)
            .ok_or("missing bound FUN")?;
        let table = f["table"].as_str().ok_or("missing function table")?;
        (
            Call {
                name: bound
                    .table_names
                    .get(table)
                    .ok_or("missing function name")?
                    .to_uppercase(),
                ..Default::default()
            },
            table,
            None,
            trace
                && f["model"]["bound"] == false
                && f["model"]["enable"] == false
                && f["model"]["outputs"]
                    .as_array()
                    .is_some_and(|outputs| outputs.len() == 1 && outputs[0][0] == -1),
            f["model"].is_null(),
        )
    } else {
        let f = bound
            .fb_calls
            .iter()
            .find(|v| v["position"] == at)
            .ok_or("missing bound FB")?;
        let raw = f["instance"].as_str().ok_or("missing FB instance")?;
        let d = symbols.declaration(raw).ok_or("undeclared FB instance")?;
        (
            Call {
                name: d.type_name.to_uppercase(),
                instance: Some(actual(raw, symbols, scope)?),
                ..Default::default()
            },
            d.target_table.as_deref().ok_or("unknown FB type table")?,
            Some(format!("I{{b=l{{id={raw}}}:m=l{{id=")),
            false,
            true,
        )
    };
    let mut traced_inputs = Vec::new();
    let mut traced_writes = Vec::new();
    let mut port_writes = Vec::new();
    let mut output = None;
    let pin = |raw: &str| -> Result<(String, i64)> {
        let raw = match &base {
            Some(prefix) => raw
                .strip_prefix(prefix.as_str())
                .and_then(|s| s.strip_suffix("}}"))
                .ok_or("FB formal instance mismatch")?,
            None => raw,
        };
        let d = symbols
            .declaration(raw)
            .filter(|d| d.table == table)
            .ok_or_else(|| format!("invalid FBD formal {raw} for {table}"))?;
        Ok((d.name.to_uppercase(), d.row))
    };
    let mut gate = None;
    let first_op = entries.first().and_then(|e| op(e).ok());
    if first_op
        .as_ref()
        .is_some_and(|i| matches!(i.op, "A" | "OUT"))
    {
        let source = if first_op.unwrap().op == "OUT" {
            prior
                .filter(|v| v.starts_with("tl{id=_iid/enable-"))
                .ok_or("compact EN has no source ENO")?
                .to_owned()
        } else {
            load(&mut entries)?
        };
        for row in [-2, -3] {
            let out = consume(&mut entries, "OUT")?;
            if out.types != ["Abl"] || pin(&out.args[0])?.1 != row {
                return Err("invalid FBD EN/ENO stores".into());
            }
            if row == -3 {
                gate = Some(out.args[0].clone());
            } else if invocation {
                traced_inputs.push(LogicPinRead {
                    pin: "EN".into(),
                    position: out.position,
                    operand: 0,
                    inverted: false,
                });
            }
        }
        call.inputs
            .push(("EN".into(), actual(&source, symbols, scope)?));
    } else if !prior.is_some_and(always) {
        return Err("missing FBD call enable".into());
    }
    while entries
        .first()
        .and_then(|e| op(e).ok())
        .is_some_and(|i| i.op == "MOV")
    {
        let position = op(&entries[0])?.position;
        let (src, dst, code) = mov(&mut entries)?;
        let (formal, _) = pin(dst)?;
        if (trace_result || invocation) && !matches!(code, "Aba" | "Awa" | "Ast") {
            traced_inputs.push(LogicPinRead {
                pin: formal.clone(),
                position,
                operand: 0,
                inverted: false,
            });
        }
        call.inputs.push((formal, actual(src, symbols, scope)?));
    }
    consume(&mut entries, name)?;
    let mut guard = None;
    while !entries.is_empty() {
        if entries
            .first()
            .and_then(|e| op(e).ok())
            .is_some_and(|i| i.op == "A")
        {
            let load = load(&mut entries)?;
            if entries.is_empty() && pin(&load).is_ok_and(|(_, row)| row == -3) {
                call.outputs
                    .push(("ENO".into(), format!("tl{{id=_iid/enable-{at}}}")));
                break;
            }

            if entries
                .first()
                .and_then(|e| op(e).ok())
                .is_some_and(|i| i.op == "OUT")
            {
                let out = consume(&mut entries, "OUT")?;
                let (formal, row) = pin(&load)?;
                if out.types != ["Abl"]
                    || row < 0 && !matches!(row, -3 | -1)
                    || row == -3 && gate.as_ref().is_some_and(|expected| expected != &load)
                {
                    return Err("invalid FBD boolean output".into());
                }
                let target = actual(&out.args[0], symbols, scope)?;
                if trace_result && row == -1 {
                    output = Some(formal.clone());
                    traced_writes.push((out.position, target.clone()));
                }
                if invocation {
                    port_writes.push((out.position, formal.clone(), target.clone(), Some(row)));
                }
                call.outputs.push((formal, target));
                guard = None;
                continue;
            }
            // Enabled arithmetic functions copy their return value to a compiler
            // temporary or a wired destination under SM400.
            let cached_return = function
                && gate.is_some()
                && always(&load)
                && entries.first().and_then(|e| op(e).ok()).is_some_and(|i| {
                    i.op == "MOV"
                        && matches!(i.args,[src,_] if pin(src).is_ok_and(|(_,row)|row == -1))
                });
            if !cached_return && !gate.as_ref().map_or_else(|| always(&load), |g| g == &load) {
                return Err(format!(
                    "invalid FBD output enable for {}: load {load}, gate {gate:?}, next {:?}",
                    call.name,
                    entries.first()
                ));
            }
            guard = Some(load);
        }
        if guard.is_none() {
            return Err("missing FBD output enable".into());
        }
        let position = op(&entries[0])?.position;
        let (src, dst, code) = mov(&mut entries)?;
        let (formal, row) = pin(src)?;
        let target = actual(dst, symbols, scope)?;
        if trace_result && row == -1 {
            output = Some(formal.clone());
            traced_writes.push((position, target.clone()));
        }
        if invocation && !matches!(code, "Aba" | "Awa" | "Ast") {
            port_writes.push((position, formal.clone(), target.clone(), Some(row)));
        }
        call.outputs.push((formal, target));
    }
    let trace = (invocation || output.is_some()).then(|| LogicTraceCandidate {
        inputs: traced_inputs,
        output: output.unwrap_or_default(),
        writes: traced_writes,
        port_writes,
        result: at,
        result_on_write: true,
        invocation,
    });
    Ok((call, trace))
}

// The compiler reuses a physical temporary after its last consumer. Resolve
// each reference against the preceding producer before matching graph edges.
fn append_call(
    calls: &mut Vec<Call>,
    mut call: Call,
    producers: &mut BTreeMap<String, (usize, usize)>,
    inversions: &mut BTreeMap<String, (String, bool)>,
) -> Result<()> {
    for (_, input) in &mut call.inputs {
        let (negated, raw) = input
            .strip_prefix('\u{1}')
            .map_or((false, input.as_str()), |s| (true, s));
        if let Some((value, used)) = inversions.get_mut(raw) {
            *used = true;
            *input = if negated {
                value.clone()
            } else {
                format!("\u{1}{value}")
            };
        } else if let Some(&(at, pin)) = producers.get(raw) {
            let value = &calls[at].outputs[pin].1;
            *input = if negated {
                format!("\u{1}{value}")
            } else {
                value.clone()
            };
        }
    }
    let at = calls.len();
    for (pin, (_, output)) in call.outputs.iter_mut().enumerate() {
        if temp(output).is_some() {
            if inversions.remove(output).is_some_and(|(_, used)| !used) {
                return Err("unused negated FBD connection".into());
            }
            if producers
                .insert(output.clone(), (at, pin))
                .is_some_and(|(old, _)| old == at)
            {
                return Err("two output formals share a temporary".into());
            }
            *output = format!("tl{{id=_iid/producer-{at}-{pin}}}");
        }
    }
    calls.push(call);
    Ok(())
}

/// The compiler may read an FB output straight from its instance in the next
/// frame. Associate that member with the latest call before the read.
fn direct_member_links(calls: &mut [Call], expected: &[Call]) {
    let mut needed = BTreeMap::<String, BTreeSet<String>>::new();
    for c in expected {
        if let Some(instance) = &c.instance {
            needed.entry(instance.clone()).or_default().extend(
                c.outputs
                    .iter()
                    .filter(|(_, v)| v.starts_with('\0'))
                    .map(|(p, _)| p.clone()),
            );
        }
    }
    let mut latest = BTreeMap::<String, (usize, String)>::new();
    for at in 0..calls.len() {
        for i in 0..calls[at].inputs.len() {
            let (inverted, actual) = calls[at].inputs[i]
                .1
                .strip_prefix('\u{1}')
                .map_or((false, calls[at].inputs[i].1.as_str()), |s| (true, s));
            let Some((producer, formal)) = latest.get(actual).cloned() else {
                continue;
            };
            let token = format!("tl{{id=_iid/member-{producer}-{formal}}}");
            if !calls[producer]
                .outputs
                .iter()
                .any(|(p, v)| p == &formal && v == &token)
            {
                calls[producer].outputs.push((formal, token.clone()));
            }
            calls[at].inputs[i].1 = if inverted {
                format!("\u{1}{token}")
            } else {
                token
            };
        }
        if let Some((instance, pins)) = calls[at]
            .instance
            .as_ref()
            .and_then(|i| needed.get(i).map(|pins| (i, pins)))
        {
            for pin in pins {
                latest.insert(format!("{instance}.{pin}"), (at, pin.clone()));
            }
        }
    }
}

fn record_direct_transfer(
    calls: &mut [Call],
    wires: &mut Transfers,
    expected_calls: &[Call],
    expected_wires: &Transfers,
    source: String,
    target: String,
    eno_only: bool,
) {
    let transfer = (source, target);
    // The compiler can copy a named FB member after the call frame has ended.
    // Keep an explicit variable-to-variable connection as a separate transfer.
    if wires.iter().filter(|wire| **wire == transfer).count()
        >= expected_wires
            .iter()
            .filter(|wire| **wire == transfer)
            .count()
    {
        if let Some((instance, formal)) = transfer.0.rsplit_once('.') {
            let producer = if eno_only && formal == "ENO" {
                calls
                    .last_mut()
                    .filter(|call| call.instance.as_deref() == Some(instance))
            } else if !eno_only {
                calls
                    .iter_mut()
                    .rev()
                    .find(|call| call.instance.as_deref() == Some(instance))
            } else {
                None
            };
            if let Some(call) = producer {
                if expected_calls.iter().any(|expected| {
                    expected.instance == call.instance
                        && expected.name == call.name
                        && expected
                            .outputs
                            .iter()
                            .any(|(pin, value)| pin == formal && value == &transfer.1)
                }) {
                    call.outputs.push((formal.to_owned(), transfer.1));
                    return;
                }
            }
        }
    }
    wires.push(transfer);
}

struct LogicTraceCandidate {
    inputs: Vec<LogicPinRead>,
    output: String,
    writes: Vec<(usize, String)>,
    port_writes: Vec<(usize, String, String, Option<i64>)>,
    result: usize,
    result_on_write: bool,
    invocation: bool,
}

impl LogicTraceCandidate {
    fn attach(self, node: u32, drawing: &Diagram) -> LogicBlockTrace {
        let store = self
            .writes
            .first()
            .map(|write| write.0)
            .unwrap_or(self.result);
        let sink = |pin: &str, target: &str| {
            let mut matches = drawing.variables.iter().filter(|(_, variable)| {
                variable.reference.as_ref().is_some_and(|link| {
                    link.source == node
                        && link
                            .formal
                            .as_deref()
                            .is_some_and(|name| name.eq_ignore_ascii_case(pin))
                }) && variable
                    .expression
                    .as_deref()
                    .is_some_and(|value| canonical(value) == target)
            });
            let (id, _) = matches.next()?;
            matches.next().is_none().then_some(*id)
        };
        let sinks = self
            .writes
            .into_iter()
            .filter_map(|(position, target)| Some((position, sink(&self.output, &target)?)))
            .collect();
        let ports = self
            .port_writes
            .into_iter()
            .map(|(position, pin, target, row)| CallOutput {
                position,
                sink: sink(&pin, &target),
                pin,
                row,
            })
            .collect();
        LogicBlockTrace {
            node,
            result: self.result,
            result_on_write: self.result_on_write,
            store,
            inputs: self.inputs,
            output: self.output,
            sinks,
            ports,
            invocation: self.invocation,
        }
    }
}

pub(super) fn scalar_call_trace(
    node: u32,
    drawing: &Diagram,
    saved: &[MilEntry],
    bound: &Bindings,
    symbols: &Symbols,
    scope: &str,
) -> Option<LogicBlockTrace> {
    let (begin, function) =
        saved
            .iter()
            .enumerate()
            .find_map(|(i, entry)| match marker(entry) {
                Some("@FE/FUN_START") => Some((i + 1, true)),
                Some("@FE/FB_START") => Some((i + 1, false)),
                _ => None,
            })?;
    let end_marker = if function {
        "@FE/FUN_END"
    } else {
        "@FE/FB_END"
    };
    let end = saved[begin..]
        .iter()
        .position(|entry| marker(entry) == Some(end_marker))?
        + begin;
    let (_, trace) = frame(
        &saved[begin..end],
        function,
        Some("SM400"),
        bound,
        symbols,
        scope,
        true,
    )
    .ok()?;
    Some(trace?.attach(node, drawing))
}

pub(super) fn bind(
    d: &Diagram,
    saved: &[MilEntry],
    symbols: &Symbols,
    scope: &str,
    root: bool,
    archive: &Archive,
) -> Result<Bindings> {
    let (expected_calls, expected_wires, ids) = worksheet(d)?;
    let mut bound = frames::bind(saved, symbols, archive)?;
    let trace_blocks = !root
        || !bound.fb_calls.is_empty()
        || bound.functions.iter().any(|frame| frame["model"].is_null());
    let mut calls: Vec<Call> = vec![];
    let mut logic_traces = BTreeMap::<usize, LogicTraceCandidate>::new();
    let mut wires = vec![];
    let mut producers = BTreeMap::new();
    let mut inversions = BTreeMap::new();
    let mut copied = BTreeSet::new();
    let trailing_end = saved
        .last()
        .and_then(|e| op(e).ok())
        .is_some_and(|i| i.op == "END" && i.args.is_empty());
    let body = if trailing_end {
        &saved[..saved.len() - 1]
    } else {
        saved
    };
    let wrapper=body.iter().enumerate().filter_map(|(i,e)|match e {
        MilEntry::Annotation{key,parameters,..} if key=="@FE/BODYSTART" && matches!(parameters.as_slice(),[(k,id)] if k=="ID" && id.parse::<u64>().is_ok())=>Some((i,true)),
        MilEntry::Annotation{key,parameters,..} if key=="@FE/BODYEND" && parameters.is_empty()=>Some((i,false)),
        _=>None,
    }).collect::<Vec<_>>();
    let region = match wrapper.as_slice() {
        [] => None,
        [(a, true), (b, false)] if a < b => Some((*a, *b)),
        _ => return Err("malformed FBD body markers".into()),
    };
    let mut remaining = body;
    let mut guard = None;
    while let Some((first, rest)) = remaining.split_first() {
        let at = body.len() - remaining.len();
        if matches!(first,MilEntry::Annotation{key,parameters,..} if key=="@FE/RETURN_DST" && parameters.is_empty())
        {
            if region.is_some_and(|(_, end)| at <= end)
                || !rest.iter().all(|e| {
                    marker(e) == Some("@BE/FREE_TEMP")
                        || op(e).is_ok_and(|i| i.op == "A" && matches!(i.args,[v] if always(v)))
                })
            {
                return Err("FBD return destination appears before executable instructions".into());
            }
            remaining = rest;
            continue;
        }
        if let Some((a, b)) = region {
            if at == a || at == b {
                remaining = rest;
                continue;
            }
            if (at < a || at > b)
                && !matches!(marker(first), Some("@BE/DEF_TEMP" | "@BE/FREE_TEMP"))
                && !op(first).is_ok_and(|i| i.op == "A" && matches!(i.args,[v] if always(v)))
            {
                return Err("executable FBD instruction outside body markers".into());
            }
        }
        if let MilEntry::Annotation { key, .. } = first {
            remaining = rest;
            match key.as_str() {
                "@BE/DEF_TEMP" | "@BE/FREE_TEMP" => {
                    if !guard.as_deref().is_some_and(always) {
                        return Err("missing FBD temporary metadata guard".into());
                    }
                }
                "@FE/FUN_START" | "@FE/FB_START" => {
                    let fun = key == "@FE/FUN_START";
                    let close = if fun { "@FE/FUN_END" } else { "@FE/FB_END" };
                    let n = rest
                        .iter()
                        .position(|e| marker(e) == Some(close))
                        .ok_or("incomplete FBD call markers")?;
                    let (call, trace) = frame(
                        &rest[..n],
                        fun,
                        guard.take().as_deref(),
                        &bound,
                        symbols,
                        scope,
                        trace_blocks,
                    )?;
                    if let Some(trace) = trace {
                        logic_traces.insert(calls.len(), trace);
                    }
                    guard = call.outputs.iter().find_map(|(pin, v)| {
                        (pin == "ENO" && v.starts_with("tl{id=_iid/enable-")).then(|| v.clone())
                    });
                    append_call(&mut calls, call, &mut producers, &mut inversions)?;
                    remaining = &rest[n + 1..];
                }
                _ => return Err(format!("unverified FBD marker {key}")),
            }
        } else {
            let rail = super::contacts::network(remaining, symbols, scope)?;
            // An AND box and series LD contacts can compile to the same
            // instructions. Match each contact's type and variable to the
            // source diagram before choosing a box interpretation.
            let source_contacts = rail.as_ref().is_some_and(|network| {
                network.calls.iter().all(|c| {
                    expected_calls.iter().any(|e| {
                        e.name == c.name
                            && c.inputs
                                .iter()
                                .filter(|(pin, _)| pin == "VAR")
                                .all(|pin| e.inputs.contains(pin))
                    })
                })
            });
            if !source_contacts {
                if let Some(logic) = super::logic::boxed(remaining, d, symbols, scope)? {
                    if trace_blocks {
                        let (output, target) = &logic.call.outputs[0];
                        logic_traces.insert(
                            calls.len(),
                            LogicTraceCandidate {
                                result: logic.inputs.last().expect("logic input").position,
                                result_on_write: false,
                                inputs: logic.inputs,
                                output: output.clone(),
                                writes: vec![(logic.write, target.clone())],
                                port_writes: Vec::new(),
                                invocation: false,
                            },
                        );
                    }
                    append_call(&mut calls, logic.call, &mut producers, &mut inversions)?;
                    remaining = &remaining[logic.length..];
                    guard = None;
                    continue;
                }
            }
            if let Some(super::contacts::Network {
                length: count,
                calls: rail,
                inverted_output: inverted,
            }) = rail
            {
                for call in rail {
                    append_call(&mut calls, call, &mut producers, &mut inversions)?;
                }
                if let Some((dst, src)) = inverted {
                    let &(at, pin) = producers.get(&src).ok_or("missing inverted contact")?;
                    if inversions
                        .insert(dst, (calls[at].outputs[pin].1.clone(), false))
                        .is_some_and(|(_, used)| !used)
                    {
                        return Err("overwritten inverted contact".into());
                    }
                }
                remaining = &remaining[count..];
                guard = None;
                continue;
            }
            match op(first)?.op {
                "A" => {
                    let value = load(&mut remaining)?;
                    if remaining
                        .first()
                        .and_then(|e| op(e).ok())
                        .is_some_and(|i| i.op == "OUT" && i.types == ["Abl"])
                    {
                        let out = consume(&mut remaining, "OUT")?;
                        if let Some(&(at, pin)) = producers.get(&value) {
                            let dest = actual(&out.args[0], symbols, scope)?;
                            if temp(&dest).is_some() {
                                producers.insert(dest, (at, pin));
                            } else {
                                let source = calls[at].outputs[pin].clone();
                                copied.insert(source.1);
                                if let Some(trace) = logic_traces.get_mut(&at) {
                                    if trace.invocation {
                                        trace.port_writes.push((
                                            out.position,
                                            source.0.clone(),
                                            dest.clone(),
                                            None,
                                        ));
                                    } else {
                                        trace.writes.push((out.position, dest.clone()));
                                    }
                                }
                                calls[at].outputs.push((source.0, dest));
                            }
                            guard = None;
                            continue;
                        }
                        if temp(&out.args[0]).is_some() {
                            return Err("missing producer of Boolean temporary transfer".into());
                        }
                        let source = actual(&value, symbols, scope)?;
                        let target = actual(&out.args[0], symbols, scope)?;
                        if at > 0 && marker(&body[at - 1]) == Some("@FE/FB_END") {
                            record_direct_transfer(
                                &mut calls,
                                &mut wires,
                                &expected_calls,
                                &expected_wires,
                                source,
                                target,
                                true,
                            );
                        } else {
                            wires.push((source, target));
                        }
                        guard = None;
                        continue;
                    }
                    if !always(&value)
                        && !producers
                            .get(&value)
                            .is_some_and(|&(at, pin)| calls[at].outputs[pin].0 == "ENO")
                    {
                        return Err(format!("unexpected FBD network guard {value}"));
                    }
                    guard = Some(value);
                }
                "CML" => {
                    let inv = consume(&mut remaining, "CML")?;
                    if !guard.take().as_deref().is_some_and(always)
                        || inv.types != ["Abl", "Abl"]
                        || temp(&inv.args[1]).is_none()
                    {
                        return Err("unsupported FBD negated transfer".into());
                    }
                    let src = if let Some(&(at, pin)) = producers.get(&inv.args[0]) {
                        calls[at].outputs[pin].1.clone()
                    } else {
                        actual(&inv.args[0], symbols, scope)?
                    };
                    producers.remove(&inv.args[1]);
                    if inversions
                        .insert(inv.args[1].clone(), (src, false))
                        .is_some_and(|(_, used)| !used)
                    {
                        return Err("unused negated FBD connection".into());
                    }
                }
                "MOV" => {
                    let position = op(first)?.position;
                    let (src, dst, code) = mov(&mut remaining)?;
                    let valid = guard.as_deref().is_some_and(|g| {
                        always(g)
                            || producers.get(g).zip(producers.get(src)).is_some_and(
                                |(&(gate_owner, pin), &(owner, _))| {
                                    gate_owner == owner && calls[owner].outputs[pin].0 == "ENO"
                                },
                            )
                    });
                    if !valid {
                        return Err("missing FBD transfer enable".into());
                    }
                    let dst = actual(dst, symbols, scope)?;
                    if temp(src).is_some() {
                        let (at, pin) = producers
                            .get(src)
                            .copied()
                            .ok_or("temporary lacks FBD result")?;
                        if temp(&dst).is_some() {
                            producers.insert(dst, (at, pin));
                            continue;
                        }
                        let port = calls[at].outputs[pin].clone();
                        copied.insert(port.1);
                        if let Some(trace) = logic_traces.get_mut(&at) {
                            if trace.invocation {
                                if !matches!(code, "Aba" | "Awa" | "Ast") {
                                    trace.port_writes.push((position, port.0.clone(), dst.clone(), None));
                                }
                            } else {
                                trace.writes.push((position, dst.clone()));
                            }
                        }
                        calls[at].outputs.push((port.0, dst));
                    } else {
                        record_direct_transfer(
                            &mut calls,
                            &mut wires,
                            &expected_calls,
                            &expected_wires,
                            actual(src, symbols, scope)?,
                            dst,
                            false,
                        );
                    }
                }
                other => return Err(format!("unverified FBD wiring operation {other}")),
            }
        }
    }
    if (!root && trailing_end) || (root && region.is_none() && !trailing_end) {
        return Err("unclosed FBD sheet or temporaries".into());
    }
    if inversions.values().any(|(_, used)| !used) {
        return Err("unconnected FBD negation".into());
    }
    direct_member_links(&mut calls, &expected_calls);
    let consumed: BTreeSet<_> = calls
        .iter()
        .flat_map(|c| c.inputs.iter())
        .filter_map(|(_, v)| temp(v.trim_start_matches('\u{1}')).map(str::to_owned))
        .collect();
    for call in &mut calls {
        call.outputs.retain(|(pin, v)| {
            !((pin == "ENO" || call.instance.is_none() && pin == &call.name || copied.contains(v))
                && temp(v).is_some_and(|id| !consumed.contains(id)))
        });
        call.sort();
    }
    wires.sort();
    if calls.len() != expected_calls.len() || wires != expected_wires {
        let first_transfer_difference = (0..expected_wires.len().max(wires.len()))
            .map(|i| (expected_wires.get(i), wires.get(i)))
            .find(|(expected, actual)| expected != actual);
        return Err(format!(
            "FBD diagram differs from MIL: blocks {} / {}, direct transfers {} / {}, first transfer difference (diagram, MIL): {first_transfer_difference:?}",
            expected_calls.len(),
            calls.len(),
            expected_wires.len(),
            wires.len()
        ));
    }
    let mut matched = CallMatch::new(calls.len());
    if !match_calls(&calls, &expected_calls, &BTreeMap::new(), &mut matched)? {
        return Err(format!(
            "FBD call ports or connected actuals differ from worksheet: {}",
            matched.mismatch.1
        ));
    }
    let mut uniqueness_budget = 100_000;
    for (index, trace) in logic_traces {
        let candidate = matched.assignment[index];
        // A second complete graph match with this pair excluded means the
        // diagram does not identify which copy of the block actually executed.
        if expected_calls
            .iter()
            .filter(|call| call.name == calls[index].name)
            .take(2)
            .count()
            > 1
        {
            let mut alternative = CallMatch::new(calls.len());
            alternative.excluded = Some((index, candidate));
            alternative.budget = uniqueness_budget;
            let found = match_calls(&calls, &expected_calls, &BTreeMap::new(), &mut alternative);
            uniqueness_budget = alternative.budget;
            if !matches!(found, Ok(false)) {
                continue;
            }
        }
        bound.trace_logic.push(trace.attach(ids[candidate], d));
    }
    Ok(bound)
}

struct CallMatch {
    assignment: Vec<usize>,
    used: Vec<bool>,
    excluded: Option<(usize, usize)>,
    budget: usize,
    mismatch: (usize, String),
}

impl CallMatch {
    fn new(count: usize) -> Self {
        Self {
            assignment: Vec::with_capacity(count),
            used: vec![false; count],
            excluded: None,
            budget: 100_000,
            mismatch: (usize::MAX, String::new()),
        }
    }
}

// Blocks in independent networks can have the same execution order and identical
// inputs. Follow the consumers before choosing between their output connections.
fn match_calls(
    calls: &[Call],
    expected: &[Call],
    links: &BTreeMap<String, String>,
    state: &mut CallMatch,
) -> Result<bool> {
    let Some((call, rest)) = calls.split_first() else {
        return Ok(true);
    };
    state.budget = state
        .budget
        .checked_sub(1)
        .ok_or("too many ambiguous FBD network assignments")?;
    let mut inputs = call.inputs.clone();
    for (_, v) in &mut inputs {
        let (invert, raw) = v
            .strip_prefix('\u{1}')
            .map_or((false, v.as_str()), |raw| (true, raw));
        if temp(raw).is_some() {
            let Some(source) = links.get(raw) else {
                return Ok(false);
            };
            *v = if invert {
                format!("\u{1}{source}")
            } else {
                source.clone()
            };
        }
    }
    inputs.sort();
    for (i, c) in expected.iter().enumerate() {
        if state.used[i]
            || state.excluded == Some((state.assignment.len(), i))
            || c.name != call.name
            || c.instance != call.instance
            || c.inputs != inputs
            || c.outputs.len() != call.outputs.len()
        {
            continue;
        }
        if !call
            .outputs
            .iter()
            .zip(&c.outputs)
            .all(|((p, v), (q, w))| p == q && (v == w || temp(v).is_some() && w.starts_with('\0')))
        {
            continue;
        }
        let mut next = links.clone();
        for ((_, v), (_, w)) in call.outputs.iter().zip(&c.outputs) {
            if temp(v).is_some() && next.insert(v.clone(), w.clone()).is_some() {
                return Err("duplicate FBD temporary producer".into());
            }
        }
        state.used[i] = true;
        state.assignment.push(i);
        if match_calls(rest, expected, &next, state)? {
            return Ok(true);
        }
        state.assignment.pop();
        state.used[i] = false;
    }
    if calls.len() < state.mismatch.0 {
        let closest = expected
            .iter()
            .enumerate()
            .filter(|(i, c)| !state.used[*i] && c.name == call.name && c.instance == call.instance)
            .max_by_key(|(_, c)| c.inputs.iter().filter(|pin| inputs.contains(pin)).count())
            .map(|(_, c)| c);
        state.mismatch = (
            calls.len(),
            format!(
                "{:?} inputs {:?} outputs {:?}, source {closest:?}",
                call.name, inputs, call.outputs
            ),
        );
    }
    Ok(false)
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::fbd::source;

    #[test]
    fn a_boxed_call_can_have_an_alternative_diagram_assignment() {
        let and = Call {
            name: "AND".into(),
            inputs: vec![("IN1".into(), "M0".into()), ("IN2".into(), "M1".into())],
            ..Default::default()
        };
        let saved = [and.clone(), and.clone()];
        let drawing = [and.clone(), and];
        let mut original = CallMatch::new(saved.len());
        assert!(match_calls(&saved, &drawing, &BTreeMap::new(), &mut original).unwrap());
        let mut alternative = CallMatch::new(saved.len());
        alternative.excluded = Some((0, original.assignment[0]));
        assert!(match_calls(&saved, &drawing, &BTreeMap::new(), &mut alternative).unwrap());
        assert_ne!(alternative.assignment[0], original.assignment[0]);
    }

    #[test]
    fn unsigned_word_preserves_fbd_device_view() {
        let symbols = Symbols::default();
        assert_eq!(
            actual("d{s=D:a=2002:vt=u}", &symbols, "").unwrap(),
            "D2002:U"
        );
        assert_eq!(
            actual("d{s=D:a=2002:vt=ud}", &symbols, "").unwrap(),
            "D2002:UD"
        );
        assert_eq!(actual("D2002", &symbols, "").unwrap(), "D2002");
    }

    #[test]
    fn index_registers_modify_every_device_area() {
        for (saved, written) in [
            ("d{s=LZ:a=1:vt=nn}", "LZ1"),
            ("M{b=d{s=ZR:a=17:vt=nn}:m=d{s=LZs:a=0:vt=nn}}", "ZR17LZ0"),
            ("M{b=d{s=M:a=46:vt=nn}:m=d{s=LZs:a=1:vt=nn}}", "M46LZ1"),
            ("M{b=d{s=W:a=32:vt=nn}:m=d{s=Zs:a=2:vt=nn}}", "W20Z2"),
            ("M{b=d{s=B:a=255:vt=nn}:m=d{s=Zs:a=0:vt=nn}}", "BFFZ0"),
            ("M{b=d{s=D:a=20:vt=ud}:m=d{s=Zs:a=1:vt=nn}}", "D20Z1:UD"),
        ] {
            assert_eq!(actual(saved, &Symbols::default(), "").as_deref(), Ok(written));
            assert_eq!(canonical(written), written);
        }
        for saved in [
            "M{b=d{s=M:a=46:vt=d}:m=d{s=LZs:a=1:vt=nn}}",
            "M{b=d{s=Z:a=1:vt=nn}:m=d{s=Zs:a=1:vt=nn}}",
            "M{b=d{s=D:a=1:vt=nn}:m=d{s=Z:a=1:vt=nn}}",
        ] {
            assert!(actual(saved, &Symbols::default(), "").is_err(), "{saved}");
        }
    }

    #[test]
    fn post_call_eno_requires_a_matching_block_output() {
        let mut calls = vec![Call {
            name: "FB_TYPE".into(),
            instance: Some("FB_1".into()),
            ..Default::default()
        }];
        let mut expected = calls.clone();
        expected[0].outputs.push(("ENO".into(), "M1".into()));
        let mut wires = Vec::new();
        for target in ["M1", "M2", "M3"] {
            record_direct_transfer(
                &mut calls,
                &mut wires,
                &expected,
                &vec![("FB_1.ENO".into(), "M2".into())],
                "FB_1.ENO".into(),
                target.into(),
                true,
            );
        }
        assert_eq!(calls, expected);
        assert_eq!(
            wires,
            vec![
                ("FB_1.ENO".into(), "M2".into()),
                ("FB_1.ENO".into(), "M3".into())
            ]
        );
    }

    #[test]
    fn contact_edge_matches_both_rail_and_variable() {
        let diagram=source::read(br#"<body><LD>
            <leftPowerRail localId="1" executionOrderId="1"><connectionPointOut formalParameter="10"/></leftPowerRail>
            <contact localId="2" executionOrderId="2" edge="falling"><connectionPointIn><connection refLocalId="1" formalParameter="10"/></connectionPointIn><variable>M0</variable></contact>
            <outVariable localId="3"><connectionPointIn><connection refLocalId="2"/></connectionPointIn><expression>M1</expression></outVariable>
            </LD></body>"#).unwrap();
        let (expected, _, _) = worksheet(&diagram).unwrap();
        let bit = |position, kind: &str, op: &str, logic: &str, condition: &str, value: &str| {
            MilEntry::Instruction {
                position,
                kind: kind.into(),
                operation: op.into(),
                logic_type: logic.into(),
                condition: condition.into(),
                operands: vec![value.into()],
                operand_types: vec!["Abl".into()],
            }
        };
        for (edge, operand, valid) in [("f", "M0", true), ("p", "M0", false), ("f", "M2", false)] {
            let entries = [
                bit(1, "lct", "A", "l", "a", "d{s=SM:a=400:t=true:vt=nn}"),
                bit(2, "lct", "A", "a", edge, operand),
                bit(3, "cl", "OUT", "", "a", "M1"),
            ];
            let super::super::contacts::Network {
                length: len,
                calls: actual,
                inverted_output: inverted,
            } = super::super::contacts::network(&entries, &Symbols::default(), "")
                .unwrap()
                .unwrap();
            assert_eq!(len, 3);
            assert!(inverted.is_none());
            assert_eq!(actual == expected, valid);
        }
    }
    #[test]
    fn bidirectional_variable_preserves_both_edges_and_fanout() {
        let sheet=source::read(br#"<body><LD>
            <inVariable localId="1"><expression>B0001</expression></inVariable>
            <inOutVariable localId="2"><connectionPointIn><connection refLocalId="1"/></connectionPointIn><expression>B0002</expression></inOutVariable>
            <outVariable localId="3"><connectionPointIn><connection refLocalId="2"/></connectionPointIn><expression>B0003</expression></outVariable>
            <outVariable localId="4"><connectionPointIn><connection refLocalId="2"/></connectionPointIn><expression>B0003</expression></outVariable>
            <inOutVariable localId="5"><expression>B0004</expression></inOutVariable>
        </LD></body>"#).unwrap();
        assert_eq!(
            worksheet(&sheet).unwrap().1,
            vec![
                ("B1".into(), "B2".into()),
                ("B2".into(), "B3".into()),
                ("B2".into(), "B3".into())
            ]
        );
    }
}
