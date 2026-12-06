//! Saved V1 circuit cells and converted MIL in controller execution order.
mod grid;
use serde::Deserialize;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;

type Read<T> = Result<T, String>;
type Fields<'a> = BTreeMap<&'a str, &'a str>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Step {
    pub kind: String,
    pub operation: String,
    pub ld_category: String,
    pub ld_operation: String,
    pub logic_type: String,
    pub condition: String,
    pub operands: Vec<String>,
    pub operand_types: Vec<String>,
    pub site: String,
}

pub(crate) struct Template<'a> {
    pub(crate) body: String,
    symbols: Vec<&'a str>,
}

fn number(text: &str) -> Read<usize> {
    if text.is_empty() || !text.bytes().all(|c| c.is_ascii_digit()) {
        return Err(format!("invalid V1 number {text:?}"));
    }
    text.parse().map_err(|_| "V1 number overflow".into())
}

impl<'a> Template<'a> {
    pub(crate) fn parse(data: &'a str) -> Read<Self> {
        let (count, mut payload) = data
            .strip_prefix("V1:")
            .and_then(|s| s.split_once(':'))
            .ok_or("missing V1 header")?;
        let count = number(count)?;
        if count > payload.len() {
            return Err("invalid V1 symbol count".into());
        }
        let mut lengths = Vec::with_capacity(count);
        for _ in 0..count {
            let (length, rest) = payload.split_once(':').ok_or("missing V1 symbol length")?;
            lengths.push(number(length)?);
            payload = rest;
        }
        let mut symbols = Vec::with_capacity(count);
        for length in lengths {
            let mut units = 0;
            let mut bytes = 0;
            for c in payload.chars() {
                if units >= length {
                    break;
                }
                units += c.len_utf16();
                bytes += c.len_utf8();
            }
            if units != length {
                return Err("invalid UTF-16 symbol length".into());
            }
            symbols.push(&payload[..bytes]);
            payload = payload[bytes..]
                .strip_prefix(':')
                .ok_or("missing V1 symbol terminator")?;
        }
        if payload.contains('\0') || payload.matches('#').count() != count {
            return Err("V1 symbol and placeholder counts differ".into());
        }
        // Mark positions before parsing so symbols can safely contain syntax.
        let mut chunks = payload.split('#');
        let mut body = String::from(chunks.next().unwrap_or_default());
        for (i, chunk) in chunks.enumerate() {
            body.push('\0');
            body.push_str(&i.to_string());
            body.push('\0');
            body.push_str(chunk);
        }
        Ok(Self { body, symbols })
    }

    pub(crate) fn expand(&self, text: &str) -> Read<String> {
        let mut chunks = text.split('\0');
        let mut out = String::from(chunks.next().unwrap_or_default());
        while let Some(index) = chunks.next() {
            out.push_str(
                self.symbols
                    .get(number(index)?)
                    .ok_or("invalid symbol reference")?,
            );
            out.push_str(chunks.next().ok_or("incomplete symbol reference")?);
        }
        Ok(out)
    }

    pub(crate) fn operand(&self, raw: &str) -> Read<String> {
        if raw.starts_with("l{") {
            let f = fields(raw, "l")?;
            if f.len() == 1 {
                if let Some(id) = f.get("id") {
                    return self.expand(id);
                }
            }
        } else if raw.starts_with("d{") {
            let f = fields(raw, "d")?;
            if f.len() == 3 && f.get("vt") == Some(&"nn") {
                if let (Some(area), Some(address)) = (f.get("s"), f.get("a")) {
                    let area = self.expand(area)?;
                    if let Ok(n) = number(address) {
                        match area.as_str() {
                            "B" | "W" | "X" | "Y" | "SB" | "SW" | "DX" | "DY" => {
                                return Ok(format!("{area}{n:X}"))
                            }
                            "M" | "SM" | "D" | "SD" | "L" | "R" | "ZR" | "T" | "C" | "F" | "V"
                            | "Z" | "ST" | "LT" | "LST" | "LC" | "P" => {
                                return Ok(format!("{area}{n}"))
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        self.expand(raw)
    }

    fn args(&self, raw: &str) -> Read<Vec<String>> {
        items(raw)?.into_iter().map(|x| self.operand(x)).collect()
    }

    pub(crate) fn types(&self, raw: &str) -> Read<Vec<String>> {
        items(raw)?
            .into_iter()
            .map(|x| self.expand(fields(x, "as")?.get("vt").unwrap_or(&"")))
            .collect()
    }
}

fn parts(raw: &str) -> Read<Vec<&str>> {
    let mut stack = Vec::new();
    let mut start = 0;
    let mut result = Vec::new();
    for (i, c) in raw.bytes().enumerate() {
        match c {
            b'{' => stack.push(b'}'),
            b'[' => stack.push(b']'),
            b'}' | b']' if stack.pop() != Some(c) => return Err("mismatched V1 delimiters".into()),
            b':' if stack.is_empty() => {
                result.push(&raw[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if !stack.is_empty() {
        return Err("unclosed V1 delimiter".into());
    }
    if !raw.is_empty() {
        result.push(&raw[start..]);
    }
    Ok(result)
}

pub(crate) fn tag(raw: &str) -> Read<&str> {
    raw.split_once('{')
        .map(|p| p.0)
        .ok_or_else(|| "missing V1 node tag".into())
}
pub(crate) fn fields<'a>(raw: &'a str, name: &str) -> Read<Fields<'a>> {
    let body = raw
        .strip_prefix(name)
        .and_then(|x| x.strip_prefix('{'))
        .and_then(|x| x.strip_suffix('}'))
        .ok_or_else(|| format!("expected {name} node"))?;
    let mut f = Fields::new();
    for field in parts(body)? {
        let (k, v) = field.split_once('=').ok_or("invalid V1 field")?;
        if k.is_empty() || f.insert(k, v).is_some() {
            return Err(format!("invalid or duplicate {name} field {k}"));
        }
    }
    Ok(f)
}
pub(crate) fn req<'a>(f: &Fields<'a>, key: &str) -> Read<&'a str> {
    f.get(key)
        .copied()
        .ok_or_else(|| format!("missing {key} field"))
}
pub(crate) fn items(raw: &str) -> Read<Vec<&str>> {
    parts(
        raw.strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .ok_or("expected V1 list")?,
    )
}

pub fn is_statement(data: &str) -> bool {
    let Ok(t) = Template::parse(data) else {
        return false;
    };
    let Ok(f) = fields(&t.body, "st") else {
        return false;
    };
    f.keys().all(|k| matches!(*k, "st" | "dim"))
        && req(&f, "st").and_then(|s| fields(s, "c")).is_ok()
}

pub fn pointers(data: &str) -> Read<Vec<(String, String)>> {
    let t = Template::parse(data)?;
    saved_pointers(&t)
}

pub(crate) fn saved_pointers(t: &Template) -> Read<Vec<(String, String)>> {
    if t.body.starts_with("nop{") {
        return Ok(vec![]);
    }
    let cb = fields(&t.body, "cb")?;
    let Some(pg) = cb.get("pg") else {
        return Ok(vec![]);
    };
    items(req(&fields(pg, "pg")?, "ps")?)?
        .into_iter()
        .map(|raw| {
            let p = fields(raw, "p")?;
            Ok((t.operand(req(&p, "s")?)?, t.expand(req(&p, "pos")?)?))
        })
        .collect()
}

#[derive(Debug)]
struct Cell {
    site: String,
    category: String,
    op: String,
    condition: String,
    operands: Vec<String>,
    types: Option<Vec<String>>,
}

fn cells(t: &Template<'_>) -> Read<Vec<Cell>> {
    let block = fields(&t.body, "cb")?;
    let grid = fields(req(&block, "fg")?, "fg")?;
    let mut result = Vec::new();
    let mut sites = HashSet::new();
    for entry in items(grid.get("es").unwrap_or(&"[]"))? {
        let cell = fields(entry, "e")?;
        let site = req(&cell, "pos")?;
        if !sites.insert(site) {
            return Err(format!("duplicate LD cell at {site}"));
        }
        let symbol = req(&cell, "s")?;
        if symbol == "-" {
            continue;
        }
        let e = fields(symbol, "ce")?;
        let node = req(&e, "op")?;
        let category = tag(node)?;
        if !matches!(category, "ct" | "cl") {
            return Err(format!("unsupported LD node {category} at {site}"));
        }
        let op = fields(node, category)?;
        result.push(Cell {
            site: site.into(),
            category: category.into(),
            op: t.expand(req(&op, "op")?)?,
            condition: t.expand(op.get("ct").unwrap_or(&""))?,
            operands: t.args(e.get("args").unwrap_or(&"[]"))?,
            types: op.get("as").map(|raw| t.types(raw)).transpose()?,
        });
    }
    Ok(result)
}

/// Compare an FB port's own contact network and formal pin against its compiled MIL prefix.
pub(crate) fn port_steps<'a>(
    ld: &Template,
    raw: &str,
    code: &mut impl Iterator<Item = &'a MilEntry>,
    direction: &str,
    reference: &str,
) -> Read<Vec<Step>> {
    let grid = Template {
        body: format!("cb{{fg={raw}}}"),
        symbols: ld.symbols.clone(),
    };
    let screen = cells(&grid)?;
    let pins: Vec<_> = screen
        .iter()
        .filter(|cell| cell.operands == [reference])
        .collect();
    if pins.len() != 1
        || (direction == "input" && pins[0].category != "cl")
        || (direction == "output" && (pins[0].category != "ct" || pins[0].site != "0,0"))
    {
        return Err("grid_formal_mismatch".into());
    }
    let mut compiled = Vec::new();
    let mut count = 0;
    while count < screen.len() {
        let Some(MilEntry::Instruction {
            kind,
            operation,
            logic_type,
            condition,
            operands,
            operand_types,
            ..
        }) = code.next()
        else {
            return Err("missing_grid_instruction".into());
        };
        let step = if kind == "sct"
            && matches!(operation.as_str(), "ANB" | "ORB" | "MPS" | "MRD" | "MPP")
            && operands.is_empty()
            && operand_types.is_empty()
            && logic_type.is_empty()
            && condition == "a"
        {
            Step {
                kind: "branch".into(),
                operation: operation.clone(),
                ..Step::default()
            }
        } else {
            count += 1;
            Step {
                kind: "data".into(),
                operation: operation.clone(),
                logic_type: logic_type.clone(),
                condition: condition.clone(),
                operands: operands.clone(),
                operand_types: operand_types.clone(),
                ..Step::default()
            }
        };
        compiled.push((kind.clone(), step));
    }
    let sites = grid::sites(&grid, &screen, &compiled)?;
    let mut following = "trailing".to_owned();
    for (i, (_, step)) in compiled.iter_mut().enumerate().rev() {
        if let Some(site) = sites.get(&i) {
            let cell = screen.iter().find(|c| c.site == *site).unwrap();
            following.clone_from(site);
            step.ld_category.clone_from(&cell.category);
            step.ld_operation.clone_from(&cell.op);
        }
        step.site.clone_from(&following);
    }
    Ok(compiled.into_iter().map(|(_, s)| s).collect())
}

#[derive(Debug, PartialEq)]
enum Entry {
    Code(String, Step),
    Note(String, Vec<(String, String)>),
}

fn entries(t: &Template<'_>) -> Read<Vec<Entry>> {
    if t.body.is_empty() {
        return Ok(vec![]);
    }
    let mut result = Vec::new();
    for raw in items(req(&fields(&t.body, "ms")?, "el")?)? {
        match tag(raw)? {
            "ma" => {
                let note = fields(raw, "ma")?;
                let mut params = Vec::new();
                for p in items(note.get("ps").unwrap_or(&"[]"))? {
                    let f = fields(p, "p")?;
                    params.push((t.expand(req(&f, "k")?)?, t.expand(req(&f, "v")?)?));
                }
                result.push(Entry::Note(t.expand(req(&note, "k")?)?, params));
            }
            "mc" => {
                let code = fields(raw, "mc")?;
                let node = req(&code, "op")?;
                let kind = tag(node)?;
                let op = fields(node, kind)?;
                result.push(Entry::Code(
                    kind.into(),
                    Step {
                        operation: t.expand(req(&op, "op")?)?,
                        logic_type: t.expand(op.get("lt").unwrap_or(&""))?,
                        condition: t.expand(op.get("ct").unwrap_or(&""))?,
                        operands: t.args(code.get("as").unwrap_or(&"[]"))?,
                        operand_types: t.types(op.get("as").unwrap_or(&"[]"))?,
                        ..Step::default()
                    },
                ));
            }
            other => return Err(format!("unsupported MIL entry {other}")),
        }
    }
    Ok(result)
}

/// A raw saved entry. Positions count every annotation and instruction in the row.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "entry", rename_all = "snake_case")]
pub enum MilEntry {
    Instruction {
        position: usize,
        kind: String,
        operation: String,
        logic_type: String,
        condition: String,
        operands: Vec<String>,
        operand_types: Vec<String>,
    },
    Annotation {
        position: usize,
        key: String,
        parameters: Vec<(String, String)>,
    },
}

/// Inspect any converted MIL row independently of LD screen or model bindings.
pub fn mil_entries(data: &str) -> Read<Vec<MilEntry>> {
    Ok(entries(&Template::parse(data)?)?
        .into_iter()
        .enumerate()
        .map(|(index, entry)| {
            let position = index + 1;
            match entry {
                Entry::Code(kind, step) => MilEntry::Instruction {
                    position,
                    kind,
                    operation: step.operation,
                    logic_type: step.logic_type,
                    condition: step.condition,
                    operands: step.operands,
                    operand_types: step.operand_types,
                },
                Entry::Note(key, parameters) => MilEntry::Annotation {
                    position,
                    key,
                    parameters,
                },
            }
        })
        .collect())
}

#[derive(Deserialize)]
struct Form {
    ld_category: String,
    ld_operation: String,
    ld_condition: String,
    mil_operation: String,
    mil_condition: String,
}
fn forms() -> &'static [Form] {
    #[derive(Deserialize)]
    struct Registry {
        forms: Vec<Form>,
    }
    static FORMS: OnceLock<Vec<Form>> = OnceLock::new();
    FORMS.get_or_init(|| {
        serde_json::from_str::<Registry>(include_str!("ld_mil_forms.json"))
            .expect("checked-in LD/MIL form registry")
            .forms
    })
}

fn matches_cell(cell: &Cell, kind: &str, step: &Step) -> bool {
    let category = if matches!(kind, "cl" | "m") {
        "cl"
    } else {
        "ct"
    };
    // The converted R08ENCPU table-sort capture saves p in the editor and a
    // in MIL for these six signatures. Keep the compiled condition in the IR.
    let table_sort = cell.condition == "p"
        && step.condition == "a"
        && matches!(
            (cell.op.as_str(), step.operation.as_str()),
            ("SORTTBL" | "SORTTBL_U", "SORTTBL")
                | (
                    "SORTTBL2" | "SORTTBL2_U" | "DSORTTBL2" | "DSORTTBL2_U",
                    "SORTTBL2"
                )
        );
    cell.category == category
        && cell.operands == step.operands
        // Screen types describe editor operands. MIL types describe compiled access
        // (e.g. SFTR saves Abl / A16u on screen and Aea / A16 in MIL).
        && cell.types.as_ref().is_none_or(|v| v.len() == step.operand_types.len())
        && ((cell.op == step.operation && cell.condition == step.condition)
            || (kind == "m" && cell.category == "cl" && cell.op == "TRAN" && step.operation == "TRAN"
                && cell.condition == "a" && step.condition.is_empty() && step.operands.is_empty() && step.operand_types.is_empty())
            || forms().iter().any(|f| {
                f.ld_category == cell.category
                    && f.ld_operation == cell.op
                    && f.ld_condition == cell.condition
                    && f.mil_operation == step.operation
                    && f.mil_condition == step.condition
            })
            || ((cell.condition == step.condition || table_sort)
                && crate::ld::model(&Step {
                    kind: "data".into(),
                    ld_category: cell.category.clone(),
                    ld_operation: cell.op.clone(),
                    ..step.clone()
                })
                .is_ok()))
}

/// Two independent comparison loads each feed one result edge. ORB joins
/// their outputs at a single vertical bus feeding the parallel coils.
/// A wide comparison ends at the next saved cell on its horizontal path.
fn parallel_edge_sites(
    ld: &Template,
    screen: &[Cell],
    code: &[(String, Step)],
) -> Read<Option<BTreeMap<usize, String>>> {
    let [a, edge_a, b, edge_b, join, outputs @ ..] = code else {
        return Ok(None);
    };
    if outputs.is_empty()
        || join.1.kind != "branch"
        || join.1.operation != "ORB"
        || [a, b]
            .iter()
            .any(|(k, s)| k != "lct" || s.logic_type != "l")
        || [edge_a, edge_b]
            .iter()
            .any(|(k, s)| k != "sct" || s.operation != "ME")
        || outputs.iter().any(|(k, _)| k != "cl")
    {
        return Ok(None);
    }
    let block = fields(&ld.body, "cb")?;
    let grid = fields(req(&block, "fg")?, "fg")?;
    if grid.keys().any(|k| !matches!(*k, "es" | "vs" | "dim")) {
        return Ok(None);
    }
    let Some((w, h)) = grid.get("dim").and_then(|s| s.split_once('x')) else {
        return Ok(None);
    };
    let (Ok(width), Ok(height)) = (number(w), number(h)) else {
        return Ok(None);
    };
    // No horizontal wire or extra operation can split the direct paths.
    if items(grid.get("es").unwrap_or(&"[]"))?.len() != screen.len() {
        return Ok(None);
    }
    let coord = |s: &str| -> Option<(usize, usize)> {
        let (x, y) = s.split_once(',')?;
        Some((x.parse().ok()?, y.parse().ok()?))
    };
    let mut coords = BTreeMap::new();
    for cell in screen {
        let Some(site) = coord(&cell.site) else {
            return Ok(None);
        };
        if site.0 >= width || site.1 >= height || coords.insert(site, cell).is_some() {
            return Ok(None);
        }
    }
    let mut edges = BTreeMap::new();
    let mut edge_rows = HashSet::new();
    let mut bus = None;
    let mut output_rows = std::collections::BTreeSet::new();
    for (&(x, y), cell) in &coords {
        if cell.category == "cl"
            && (bus.replace(x).is_some_and(|prev| prev != x) || !output_rows.insert(y))
        {
            return Ok(None);
        }
    }
    let Some(bus) = bus else { return Ok(None) };
    for (i, load, edge) in [(1, a, edge_a), (3, b, edge_b)] {
        let mut roots = coords
            .iter()
            .filter(|(&(x, _), cell)| x == 0 && matches_cell(cell, &load.0, &load.1));
        let Some((&(_, y), _)) = roots.next() else {
            return Ok(None);
        };
        if roots.next().is_some() || !edge_rows.insert(y) {
            return Ok(None);
        }
        let mut path = coords
            .iter()
            .filter(|(&(x, r), _)| r == y && x > 0 && x < bus);
        let Some((_, cell)) = path.next() else {
            return Ok(None);
        };
        if path.next().is_some() || !matches_cell(cell, &edge.0, &edge.1) {
            return Ok(None);
        }
        edges.insert(i, cell.site.clone());
    }
    // Verify the complete vertical bus, including both edge outputs. A
    // tap at another column could feed the edge from a different branch.
    output_rows.extend(edge_rows);
    let first = *output_rows.first().unwrap();
    let last = *output_rows.last().unwrap();
    let mut wires = std::collections::BTreeSet::new();
    for raw in items(grid.get("vs").unwrap_or(&"[]"))? {
        let Some((x, y)) = coord(req(&fields(raw, "v")?, "pos")?) else {
            return Ok(None);
        };
        if x != bus || y <= first || y > last || !wires.insert(y) {
            return Ok(None);
        }
    }
    if wires.len() != last - first {
        return Ok(None);
    }
    Ok(Some(edges))
}

pub fn scan_row(ld_data: &str, mil_data: &str) -> Read<Vec<Step>> {
    let ld = Template::parse(ld_data)?;
    let mil = entries(&Template::parse(mil_data)?)?;
    if ld.body.starts_with("nop{") {
        let nop = fields(&ld.body, "nop")?;
        let count = ld.expand(req(&fields(req(&nop, "nop")?, "fnn")?, "n")?)?;
        if number(&count)? == 0
            || count.starts_with('0')
            || mil != [Entry::Note("@BE/NOP".into(), vec![("NUM".into(), count)])]
        {
            return Err("counted LD NOP and MIL annotation differ".into());
        }
        return Ok(vec![Step {
            kind: "data".into(),
            operation: "NOP".into(),
            ld_category: "nop".into(),
            ld_operation: "NOP".into(),
            site: "0,0".into(),
            ..Step::default()
        }]);
    }
    let screen = cells(&ld)?;
    let mut code = Vec::new();
    let mut data_indices = Vec::new();
    let pointers = saved_pointers(&ld)?;
    let mut pointer_index = 0;
    let mut depth = 0usize;
    for entry in mil {
        let Entry::Code(kind, mut step) = entry else {
            continue;
        };
        let op = step.operation.as_str();
        if kind == "m" && op == "Pointer" {
            if !code.is_empty()
                || !step.logic_type.is_empty()
                || !step.condition.is_empty()
                || step.operand_types != ["p"]
                || step.operands.len() != 1
                || pointers.get(pointer_index).map(|p| &p.0) != step.operands.first()
            {
                return Err("MIL Pointer does not match saved LD pointer".into());
            }
            pointer_index += 1;
            continue;
        }
        if matches!(
            (kind.as_str(), op),
            ("lct", _) | ("cl", _) | ("sct", "ME" | "EG" | "INV") | ("m", "NOPLF" | "TRAN")
        ) && op != "PHASERST"
        {
            data_indices.push(code.len());
            step.kind = "data".into();
        } else {
            if !matches!(
                (kind.as_str(), op),
                ("sct", "MPS" | "MPP" | "MRD" | "ANB" | "ORB") | ("cl", "PHASERST")
            ) || !step.operands.is_empty()
                || !step.operand_types.is_empty()
                || !step.logic_type.is_empty()
                || step.condition != "a"
            {
                return Err(format!("unsupported structural MIL {kind}/{op}"));
            }
            match op {
                "MPS" => depth += 1,
                "MRD" | "MPP" if depth == 0 => return Err(format!("{op} stack underflow")),
                "MPP" => depth -= 1,
                _ => {}
            }
            step = Step {
                kind: "branch".into(),
                operation: step.operation,
                ..Step::default()
            };
        }
        code.push((kind, step));
    }
    if pointer_index != pointers.len() {
        return Err("missing MIL Pointer for LD pointer".into());
    }
    if depth != 0 {
        return Err(format!("MIL branch stack ends at depth {depth}"));
    }
    if screen.len() != data_indices.len() {
        return Err(format!(
            "LD/MIL data count differs: {} cells, {} instructions",
            screen.len(),
            data_indices.len()
        ));
    }
    let ordered = screen
        .iter()
        .zip(&data_indices)
        .all(|(cell, &i)| matches_cell(cell, &code[i].0, &code[i].1));
    let parallel = if ordered {
        None
    } else {
        parallel_edge_sites(&ld, &screen, &code)?
    };
    let duplicate_candidates = || {
        data_indices.iter().any(|&i| {
            let (kind, step) = &code[i];
            screen
                .iter()
                .filter(|cell| matches_cell(cell, kind, step))
                .nth(1)
                .is_some()
        })
    };
    let graph = if !ordered && parallel.is_none() && duplicate_candidates() {
        grid::sites(&ld, &screen, &code).ok()
    } else {
        None
    };
    let mut used = HashSet::new();
    for (offset, &i) in data_indices.iter().enumerate() {
        let (kind, step) = &mut code[i];
        let cell = if ordered {
            &screen[offset]
        } else {
            let mut candidates = screen.iter().filter(|c| {
                !used.contains(c.site.as_str())
                    && matches_cell(c, kind, step)
                    && graph
                        .as_ref()
                        .and_then(|sites| sites.get(&i))
                        .is_none_or(|site| site == &c.site)
                    && parallel
                        .as_ref()
                        .and_then(|sites| sites.get(&i))
                        .is_none_or(|site| site == &c.site)
            });
            let cell = candidates.next().ok_or_else(|| {
                format!(
                    "MIL {} {:?} at instruction {} has no matching LD cell",
                    step.operation,
                    step.operands,
                    i + 1
                )
            })?;
            if candidates.next().is_some() {
                return Err(format!(
                    "ambiguous LD cell for MIL {} at instruction {}",
                    step.operation,
                    i + 1
                ));
            }
            used.insert(cell.site.as_str());
            cell
        };
        step.site = cell.site.clone();
        step.ld_category = cell.category.clone();
        step.ld_operation = cell.op.clone();
    }
    let mut next_site = String::from("trailing");
    for (_, step) in code.iter_mut().rev() {
        if step.kind == "data" {
            next_site.clone_from(&step.site);
        } else {
            if step.operation == "PHASERST"
                && (next_site != "trailing" || screen.first().is_none_or(|c| c.op != "PHASE"))
            {
                return Err("PHASERST outside end of PHASE row".into());
            }
            step.site.clone_from(&next_site);
        }
    }
    Ok(code.into_iter().map(|(_, step)| step).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_opaque_symbols_and_annotation_positions() {
        let entries=mil_entries("V1:2:5:1:a😀:#:W:ms{el=[ma{k=remark:ps=[p{k=text:v=#}]}:mc{op=cl{op=MOV:ct=a:as=[as{vt=A16}]}:as=[d{s=#:a=31:vt=nn}]}]}").unwrap();
        assert_eq!(
            entries[0],
            MilEntry::Annotation {
                position: 1,
                key: "remark".into(),
                parameters: vec![("text".into(), "a😀:#".into())]
            }
        );
        assert!(
            matches!(&entries[1],MilEntry::Instruction{position:2,operands, ..} if operands==&["W1F"])
        );
    }

    #[test]
    fn parallel_result_edges_need_independent_load_paths_and_the_join() {
        let screen = concat!(
            "V1:0:cb{fg=fg{dim=5x2:es=[",
            "e{s=ce{op=ct{op=a:ct=a}:args=[l{id=X}]}:pos=0,0}:",
            "e{s=ce{op=ct{op=ME:ct=p}}:pos=1,0}:",
            "e{s=ce{op=cl{op=OUT:ct=a}:args=[l{id=Z}]}:pos=2,0}:",
            "e{s=ce{op=ct{op=a:ct=a}:args=[l{id=Y}]}:pos=0,1}:",
            "e{s=ce{op=ct{op=ME:ct=p}}:pos=1,1}]:vs=[v{pos=2,1}]}}"
        );
        // The compiled branches run in the opposite order to their saved rows.
        let mil = concat!(
            "V1:0:ms{el=[",
            "mc{op=lct{op=A:lt=l:ct=a:as=[as{vt=Abl}]}:as=[l{id=Y}]}:",
            "mc{op=sct{op=ME:ct=p}}:",
            "mc{op=lct{op=A:lt=l:ct=a:as=[as{vt=Abl}]}:as=[l{id=X}]}:",
            "mc{op=sct{op=ME:ct=p}}:mc{op=sct{op=ORB:ct=a}}:",
            "mc{op=cl{op=OUT:ct=a:as=[as{vt=Abl}]}:as=[l{id=Z}]}]}"
        );
        let steps = scan_row(screen, mil).unwrap();
        assert_eq!(
            (steps[1].site.as_str(), steps[3].site.as_str()),
            ("1,1", "1,0")
        );
        for broken in [
            screen.replace("dim=5x2", "dim=5x2:hs=[]"),
            screen.replace("v{pos=2,1}", ""),
            screen.replace("v{pos=2,1}", "v{pos=1,1}:v{pos=2,1}"),
        ] {
            assert!(scan_row(&broken, mil)
                .unwrap_err()
                .contains("ambiguous LD cell"));
        }
    }

    #[test]
    fn detects_condition_mismatch_with_same_operands() {
        let source = "V1:0:cb{fg=fg{es=[e{s=ce{op=ct{op=a:ct=a}:args=[l{id=X}]}:pos=0,0}]}}";
        let mil = "V1:0:ms{el=[mc{op=lct{op=A:lt=l:ct=p:as=[as{vt=Abl}]}:as=[l{id=X}]}]}";
        assert!(scan_row(source, mil)
            .unwrap_err()
            .contains("no matching LD cell"));
    }
}
