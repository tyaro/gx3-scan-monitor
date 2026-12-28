//! 出力ごとの原因の表。
//!
//! 指定したビット出力を書く回路を探し、実行器と同じ LD 命令列（接点・
//! `MPS`/`MRD`/`MPP`・`ANB`/`ORB`・`INV`・出力）を値ではなく論理式で評価する。
//! 中間のビットデバイスは書く回路が 1 つで保持がなければ展開し、自己保持や
//! `SET`/`RST` で保持するもの（ラッチ）は展開せずに別の項目として出す。
use gx3sim_ir::{alias, Instruction, Row, TrialIr};
use gx3sim_reader::{device, Options};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

const USAGE: &str =
    "gx3sim --cause-table <標準GX3> [--tree-from <圧縮GX3>] [--json <出力.json>] <出力>...";
const MAX_DEPTH: usize = 32;
const MAX_NODES: usize = 4000;
const MAX_LATCHES: usize = 64;
/// A comparison is replaced only for a small selection word; lookup tables
/// with many `MOV`s stay a single atom.
const MAX_WORD_WRITERS: usize = 4;
const MAX_COMPARISON_NODES: usize = 200;

// ---------------------------------------------------------------- 論理式

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Expr {
    Const(bool),
    Var(String),
    /// A device read before its only `OUT` in the same scan: the value is
    /// the one written in the previous scan, so it is not expanded.
    Prev(String),
    Atom {
        text: String,
        reason: &'static str,
    },
    Not(Box<Expr>),
    And(Vec<Expr>),
    Or(Vec<Expr>),
}

fn var(name: String) -> Expr {
    match name.as_str() {
        "SM400" => Expr::Const(true),
        "SM401" => Expr::Const(false),
        _ => Expr::Var(name),
    }
}

fn atom(text: impl Into<String>, reason: &'static str) -> Expr {
    Expr::Atom {
        text: text.into(),
        reason,
    }
}

fn not(expr: Expr) -> Expr {
    match expr {
        Expr::Const(value) => Expr::Const(!value),
        Expr::Not(inner) => *inner,
        other => Expr::Not(Box::new(other)),
    }
}

fn and(items: Vec<Expr>) -> Expr {
    junction(true, items)
}

fn or(items: Vec<Expr>) -> Expr {
    junction(false, items)
}

/// Flatten, drop identities, remove duplicates, detect `x & !x` / `x | !x`
/// and apply absorption. This is deliberately not a full minimiser.
fn junction(is_and: bool, items: Vec<Expr>) -> Expr {
    let unit = is_and;
    let mut out: Vec<Expr> = Vec::new();
    for item in items {
        let parts = match item {
            Expr::And(parts) if is_and => parts,
            Expr::Or(parts) if !is_and => parts,
            other => vec![other],
        };
        for part in parts {
            match part {
                Expr::Const(value) if value == unit => {}
                Expr::Const(_) => return Expr::Const(!unit),
                part if !out.contains(&part) => out.push(part),
                _ => {}
            }
        }
    }
    if out
        .iter()
        .any(|part| matches!(part, Expr::Not(inner) if out.contains(inner)))
    {
        return Expr::Const(!unit);
    }
    // `y & (y | z)` = `y`, `y | (y & z)` = `y`.
    let absorbed = |x: &Expr, y: &Expr| -> bool {
        let members = match (x, is_and) {
            (Expr::Or(members), true) | (Expr::And(members), false) => members,
            _ => return false,
        };
        match (y, is_and) {
            (Expr::Or(inner), true) | (Expr::And(inner), false) => {
                inner.iter().all(|part| members.contains(part))
            }
            _ => members.contains(y),
        }
    };
    let mut keep = Vec::with_capacity(out.len());
    for (i, x) in out.iter().enumerate() {
        let dropped = out
            .iter()
            .enumerate()
            .any(|(j, y)| j != i && absorbed(x, y) && !(absorbed(y, x) && j > i));
        if !dropped {
            keep.push(x.clone());
        }
    }
    match keep.len() {
        0 => Expr::Const(unit),
        1 => keep.pop().unwrap(),
        _ if is_and => Expr::And(keep),
        _ => Expr::Or(keep),
    }
}

impl Expr {
    fn size(&self) -> usize {
        match self {
            Expr::Not(inner) => 1 + inner.size(),
            Expr::And(items) | Expr::Or(items) => 1 + items.iter().map(Expr::size).sum::<usize>(),
            _ => 1,
        }
    }

    fn mentions(&self, name: &str) -> bool {
        match self {
            Expr::Var(var) => var == name,
            Expr::Not(inner) => inner.mentions(name),
            Expr::And(items) | Expr::Or(items) => items.iter().any(|item| item.mentions(name)),
            _ => false,
        }
    }

    /// Push negations down to the leaves (De Morgan).
    fn nnf(&self, negate: bool) -> Expr {
        match self {
            Expr::Not(inner) => inner.nnf(!negate),
            Expr::And(items) | Expr::Or(items) => {
                let parts = items.iter().map(|item| item.nnf(negate)).collect();
                if matches!(self, Expr::And(_)) != negate {
                    and(parts)
                } else {
                    or(parts)
                }
            }
            Expr::Const(value) => Expr::Const(*value != negate),
            leaf if negate => not(leaf.clone()),
            leaf => leaf.clone(),
        }
    }

    fn render(&self) -> String {
        self.render_in(0)
    }

    fn render_in(&self, parent: u8) -> String {
        let (own, text) = match self {
            Expr::Const(true) => (3, "ON".to_owned()),
            Expr::Const(false) => (3, "OFF".to_owned()),
            Expr::Var(name) => (3, name.clone()),
            Expr::Prev(name) => (3, format!("{name}[前回]")),
            Expr::Atom { text, .. } => (3, format!("[{text}]")),
            Expr::Not(inner) => (3, format!("!{}", inner.render_in(3))),
            Expr::And(items) => (
                2,
                items
                    .iter()
                    .map(|item| item.render_in(2))
                    .collect::<Vec<_>>()
                    .join(" & "),
            ),
            Expr::Or(items) => (
                1,
                items
                    .iter()
                    .map(|item| item.render_in(1))
                    .collect::<Vec<_>>()
                    .join(" | "),
            ),
        };
        if own < parent {
            format!("({text})")
        } else {
            text
        }
    }

    fn tree(&self) -> Value {
        match self {
            Expr::Const(value) => json!({ "const": value }),
            Expr::Var(name) => json!({ "var": name }),
            Expr::Prev(name) => json!({ "var": name, "previous_scan": true }),
            Expr::Atom { text, reason } => json!({ "atom": text, "reason": reason }),
            Expr::Not(inner) => json!({ "not": inner.tree() }),
            Expr::And(items) => json!({ "and": items.iter().map(Expr::tree).collect::<Vec<_>>() }),
            Expr::Or(items) => json!({ "or": items.iter().map(Expr::tree).collect::<Vec<_>>() }),
        }
    }

    fn to_json(&self) -> Value {
        json!({ "text": self.render(), "tree": self.tree() })
    }

    /// Leaves with whether they appear negated (after `nnf`).
    fn leaves<'a>(&'a self, negated: bool, out: &mut Vec<(&'a Expr, bool)>) {
        match self {
            Expr::Not(inner) => inner.leaves(!negated, out),
            Expr::And(items) | Expr::Or(items) => {
                items.iter().for_each(|item| item.leaves(negated, out))
            }
            Expr::Const(_) => {}
            leaf => out.push((leaf, negated)),
        }
    }
}

fn opt_json(expr: &Option<Expr>) -> Value {
    expr.as_ref().map_or(Value::Null, Expr::to_json)
}

// ---------------------------------------------------------------- 番地

fn timer_or_counter(raw: &str) -> Option<(&'static str, u32)> {
    for area in ["LST", "LT", "ST", "LC", "T", "C"] {
        if let Some(digits) = raw.strip_prefix(area) {
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                return Some((area, digits.parse().ok()?));
            }
        }
    }
    None
}

fn is_timer(name: &str) -> bool {
    matches!(timer_or_counter(name), Some((area, _)) if area.ends_with('T'))
}

fn is_counter(name: &str) -> bool {
    matches!(timer_or_counter(name), Some((area, _)) if area.ends_with('C'))
}

fn area_name(area: &str, start: u32) -> Option<String> {
    if matches!(area, "LST" | "LT" | "ST" | "LC" | "T" | "C") {
        return Some(format!("{area}{start}"));
    }
    let probe = format!("{area}0");
    let parsed = device::parse(&probe)?;
    (parsed.area == area).then(|| parsed.name_at(start))
}

/// Canonical device name of a direct operand, or `None` when the operand is
/// indexed, indirect, a constant or an unresolved label.
fn device_name(ir: &TrialIr, operand: &str) -> Option<String> {
    let operand = operand.trim();
    let upper = operand.to_ascii_uppercase();
    if let Some(found) = device::parse(&upper) {
        return Some(found.name());
    }
    if let Some((area, number)) = timer_or_counter(&upper) {
        return Some(format!("{area}{number}"));
    }
    if let Some((word, bit)) = upper.split_once('.') {
        let found = device::parse(word)?;
        if !found.bit && bit.len() == 1 && bit.as_bytes()[0].is_ascii_hexdigit() {
            return Some(format!("{}.{bit}", found.name()));
        }
        return None;
    }
    if let Some((word, bit)) = word_bit(operand) {
        let word = device::parse(&word)?;
        return (!word.bit).then(|| format!("{}.{bit:X}", word.name()));
    }
    if let Some(body) = operand
        .strip_prefix("d{s=")
        .and_then(|rest| rest.strip_suffix('}'))
    {
        let mut fields = body.split(':');
        let area = fields.next()?;
        let start = fields.next()?.strip_prefix("a=")?.parse().ok()?;
        let view = fields.next()?;
        if fields.next().is_some() || !view.starts_with("vt=") {
            return None;
        }
        return area_name(area, start);
    }
    if let Some((area, word, bit)) = alias::assigned(&ir.label_bit_aliases, operand) {
        return Some(format!("{}.{bit:X}", area_name(area, *word)?));
    }
    let (area, start) = alias::assigned(&ir.label_device_aliases, operand)?;
    area_name(area, *start)
}

/// The bare label id of an `l{id=...}` operand, as the device aliases are
/// keyed (the engine strips the same wrapper in `Arg::bind_label`).
fn label_id(operand: &str) -> &str {
    operand
        .strip_prefix("l{id=")
        .and_then(|rest| rest.strip_suffix('}'))
        .unwrap_or(operand)
}

/// A plain device (`D10`) or a direct IR device (`d{s=D:a=10:vt=nn}`).
fn direct(operand: &str) -> Option<String> {
    if let Some(found) = device::parse(&operand.to_ascii_uppercase()) {
        return Some(found.name());
    }
    let body = operand.strip_prefix("d{s=")?.strip_suffix('}')?;
    let mut fields = body.split(':');
    let area = fields.next()?;
    let start = fields.next()?.strip_prefix("a=")?.parse().ok()?;
    let view = fields.next()?;
    if fields.next().is_some() || !view.starts_with("vt=") {
        return None;
    }
    area_name(area, start)
}

/// `M{b=BASE:m=MODIFIER}` split into its base and modifier.
fn modified(operand: &str) -> Option<(&str, &str)> {
    let body = operand.strip_prefix("M{b=")?.strip_suffix('}')?;
    let at = body.rfind(":m=")?;
    Some((&body[..at], &body[at + 3..]))
}

/// A bit of a direct word in IR form (`M{b=d{s=D:a=10:vt=nn}:m=c{s=Dots:v=3}}`).
fn word_bit(operand: &str) -> Option<(String, u32)> {
    let (base, modifier) = modified(operand)?;
    let bit = modifier
        .strip_prefix("c{s=Dots:v=")?
        .strip_suffix('}')?
        .parse::<u32>()
        .ok()?;
    (bit < 16).then_some((direct(base)?, bit))
}

/// A digit-specified bit operand (`K4M0`, or `Ks` in IR form): its first bit
/// device and the number of bits it spans (4 per digit).
fn digits(operand: &str) -> Option<(String, u32)> {
    let (base, count) = match modified(operand) {
        Some((base, modifier)) => {
            let count = modifier
                .strip_prefix("c{s=Ks:v=")?
                .strip_suffix('}')?
                .parse::<u32>()
                .ok()?;
            (direct(base)?, count)
        }
        None => {
            let upper = operand.to_ascii_uppercase();
            let rest = upper.strip_prefix('K')?;
            let length = rest.find(|c: char| !c.is_ascii_digit())?;
            (direct(&rest[length..])?, rest[..length].parse().ok()?)
        }
    };
    let bit = device::parse(&base).is_some_and(|found| found.bit);
    (bit && (1..=8).contains(&count)).then_some((base, count * 4))
}

/// A function device of a subroutine with arguments (`FX`, `FY`, `FD`): it
/// stands for the caller's argument with this (0-based) number.
fn function_device(operand: &str) -> Option<u32> {
    let (area, number) = match operand
        .strip_prefix("d{s=")
        .and_then(|rest| rest.strip_suffix('}'))
    {
        Some(body) => {
            let mut fields = body.split(':');
            let area = fields.next()?.to_owned();
            (area, fields.next()?.strip_prefix("a=")?.parse().ok()?)
        }
        None => {
            let upper = operand.to_ascii_uppercase();
            (upper.get(..2)?.to_owned(), upper.get(2..)?.parse().ok()?)
        }
    };
    matches!(area.as_str(), "FX" | "FY" | "FD").then_some(number)
}

/// `@D0` (or `Ats` in IR form): the word holds the address, so it may be
/// anywhere.
pub(crate) fn is_indirect(operand: &str) -> bool {
    operand.starts_with('@') || operand.contains("s=Ats")
}

/// Words (or bits for `Abl`) one operand of this type spans; `None` for
/// strings, arrays, structures and any type not listed.
fn type_units(code: &str) -> Option<u32> {
    match code {
        "Abl" | "A16" | "A16s" | "A16u" => Some(1),
        "A32" | "A32s" | "A32u" | "Ar32" => Some(2),
        "Ar64" => Some(4),
        _ => None,
    }
}

/// The devices one write covers: from `start` in `area`, `units` bits of a
/// bit device or words of a word device (`None` when the width is unknown).
#[derive(Debug)]
pub(crate) struct Span {
    pub name: String,
    pub area: String,
    pub start: u32,
    pub units: Option<u32>,
}

/// What a write through `operand` covers when it writes `items` items of
/// its type (`None` when that count is not a constant). `None` when the
/// operand is not one named device (indexed, indirect, a constant).
pub(crate) fn span(ir: &TrialIr, operand: &str, code: &str, items: Option<u32>) -> Option<Span> {
    if let Some((base, bits)) = digits(operand) {
        let found = device::parse(&base)?;
        return Some(Span {
            area: found.area.to_owned(),
            start: found.address,
            units: items.map(|items| bits * items),
            name: base,
        });
    }
    let name = device_name(ir, operand)?;
    if let Some((area, number)) = timer_or_counter(&name) {
        return Some(Span {
            area: area.to_owned(),
            start: number,
            units: Some(1),
            name,
        });
    }
    let word = name.split_once('.').map_or(name.as_str(), |(word, _)| word);
    let found = device::parse(word)?;
    let units = if name.contains('.') {
        // One bit inside one word: the bit's own writer covers it.
        Some(1)
    } else {
        let per_item = match (found.bit, code) {
            (true, "Abl") => Some(1),
            (true, _) => type_units(code).map(|words| words * 16),
            (false, _) => type_units(code),
        };
        per_item
            .zip(items)
            .map(|(per_item, items)| per_item * items)
    };
    Some(Span {
        area: found.area.to_owned(),
        start: found.address,
        units,
        name,
    })
}

/// How many items an instruction writes through one operand.
#[derive(Clone, Copy)]
pub(crate) enum Count {
    /// One item of the operand's type.
    One,
    /// As many items as the constant in this operand says.
    Operand(usize),
    /// This many words, whatever the operand's type says.
    Words(u32),
}

/// The operands an instruction writes, for instructions whose operand roles
/// are known. `None` for the others (the last operand is then taken).
pub(crate) fn written_operands(operation: &str, codes: &[&str]) -> Option<Vec<(usize, Count)>> {
    Some(match (operation, codes.len()) {
        // Module access: TO writes the module's buffer memory (not a CPU
        // device); FROM reads it into n3 items from D.
        ("TO" | "DTO", _) => vec![],
        ("FROM" | "DFROM", 4) => vec![(2, Count::Operand(3))],
        ("BMOV" | "FMOV" | "WTOB" | "BTOW", 3) => vec![(1, Count::Operand(2))],
        ("XCH" | "DXCH", 2) => vec![(0, Count::One), (1, Count::One)],
        // The clock: DATEWR reads 7 words into the CPU clock, DATERD writes
        // them out.
        ("DATEWR", 1) => vec![],
        ("DATERD", 1) => vec![(0, Count::Words(7))],
        // A wide product, or a quotient with its remainder: two items of the
        // element type.
        ("MulOpe" | "DivOpe", 3) => {
            let units = codes[2].strip_suffix('a').and_then(type_units)?;
            vec![(2, Count::Words(units * 2))]
        }
        ("BXCH", 3) => vec![(0, Count::Operand(2)), (1, Count::Operand(2))],
        _ => return None,
    })
}

/// Program names a `PSCAN` may start: `Some(name)` for a constant string,
/// `None` when the operand is not a constant (any program).
fn program_name(operand: &str) -> Option<String> {
    let body = operand.strip_prefix("c{s=String:")?.strip_suffix('}')?;
    if let Some(at) = body.find("t=\"") {
        return body[at + 3..].strip_suffix('"').map(str::to_owned);
    }
    body.strip_prefix("v=").map(str::to_owned)
}

/// The device area an operand that is not a single device may write:
/// `None` when it cannot be device memory (a constant or a label without a
/// device assignment), `Some(None)` when any area is possible (indirect),
/// otherwise the area of its base device (indexed or digit-specified).
fn write_area(ir: &TrialIr, operand: &str) -> Option<Option<String>> {
    let operand = operand.trim();
    if let Some(name) = device_name(ir, operand) {
        return Some(leaf_area(&name));
    }
    if operand.starts_with("c{") || operand.starts_with("tl{") {
        return None;
    }
    if is_indirect(operand) {
        return Some(None);
    }
    if let Some((base, _)) = digits(operand) {
        return Some(leaf_area(&base));
    }
    if operand.starts_with("l{") || operand.starts_with("I{") {
        // A label is label memory unless it is assigned to a device.
        let id = label_id(operand);
        let assigned = ir
            .label_device_aliases
            .keys()
            .chain(ir.label_bit_aliases.keys())
            .any(|key| key == id || key.contains(id) || id.contains(key.as_str()));
        return assigned.then_some(None);
    }
    let known = |area: &str| -> Option<String> {
        if area.is_empty() || matches!(area, "Z" | "LZ") {
            return None;
        }
        let probe = format!("{area}0");
        let device = device::parse(&probe).is_some_and(|found| found.area == area);
        (device || timer_or_counter(&probe).is_some()).then(|| area.to_owned())
    };
    if operand.contains('{') {
        for (at, _) in operand.match_indices("s=") {
            let area: String = operand[at + 2..]
                .chars()
                .take_while(char::is_ascii_alphabetic)
                .collect();
            if let Some(area) = known(&area) {
                return Some(Some(area));
            }
        }
        return Some(None);
    }
    // Mnemonic forms: `K4M0`, `M0Z1`.
    let upper = operand.to_ascii_uppercase();
    let body = match upper.strip_prefix('K') {
        Some(rest) if rest.starts_with(|c: char| c.is_ascii_digit()) => {
            rest.trim_start_matches(|c: char| c.is_ascii_digit())
        }
        _ => upper.as_str(),
    };
    let area: String = body.chars().take_while(char::is_ascii_alphabetic).collect();
    Some(known(&area))
}

/// A bit: a bit device or one bit of a word.
fn leaf_bit(name: &str) -> bool {
    name.contains('.') || device::parse(name).is_some_and(|found| found.bit)
}

/// The device area of a canonical device name (`D10.3` is in `D`).
fn leaf_area(name: &str) -> Option<String> {
    if let Some((area, _)) = timer_or_counter(name) {
        return Some(area.to_owned());
    }
    let word = name.split_once('.').map_or(name, |(word, _)| word);
    device::parse(word).map(|found| found.area.to_owned())
}

fn operand_text(ir: &TrialIr, operand: &str) -> String {
    if let Some(name) = device_name(ir, operand) {
        return name;
    }
    if let Some(body) = operand
        .strip_prefix("c{s=")
        .and_then(|rest| rest.strip_suffix('}'))
    {
        let mut fields = body.split(':');
        let kind = fields.next().unwrap_or_default();
        let value = fields.find_map(|field| field.strip_prefix("v="));
        if let Some(value) = value {
            if kind.starts_with('K') {
                return format!("K{value}");
            }
            if kind.starts_with('H') {
                return value
                    .parse::<i64>()
                    .map(|number| format!("H{number:X}"))
                    .unwrap_or_else(|_| format!("H{value}"));
            }
            if kind.starts_with('E') {
                return format!("E{value}");
            }
        }
    }
    operand.to_owned()
}

fn unresolved_reason(operand: &str) -> &'static str {
    if operand.starts_with("tl{") {
        "fb_internal"
    } else if operand.contains(":m=") || operand.contains("Z") && !operand.contains('{') {
        "indexed"
    } else if is_indirect(operand) || operand.contains("s=FD") {
        "indirect"
    } else {
        "unresolved_operand"
    }
}

/// Whether an `unresolved` leaf with this reason leaves the expression
/// undetermined. Only atoms the expression states faithfully keep an entry
/// settled: comparisons and edges. Everything else means the analysis cannot
/// express the leaf's value, so a consumer must not treat it as known:
/// `overlapping_writes`, `written_by_instruction`, `fb_output`,
/// `multiple_out`, `word_written`, `bit_written`, `range_written`,
/// `write_target_unknown`, `indexed`, `indirect`, `unresolved_operand`,
/// `fb_internal`, `contact_instruction`, `no_condition`, `branch_underflow`,
/// and the `cycle` / `depth` / `too_large` / `not_expanded` cut-offs.
/// Unknown reasons block too, so a new reason is never settled by accident.
/// Inputs (confirmed or not), edges of previous-scan leaves, timers and
/// counters never reach `unresolved`, so they do not block.
fn reason_blocks_settled(reason: &str) -> bool {
    !matches!(reason, "comparison" | "edge")
}

fn operand_expr(ir: &TrialIr, operand: &str) -> Expr {
    match device_name(ir, operand) {
        Some(name) => var(name),
        None => atom(operand_text(ir, operand), unresolved_reason(operand)),
    }
}

// ---------------------------------------------------------------- 書く回路の索引

#[derive(Clone, Copy, Debug, PartialEq)]
enum WriteKind {
    Out,
    Set,
    Rst,
    /// Timer or counter coil with a preset.
    Coil,
    /// Any other instruction (function output, transfer, pulse, FB output).
    Other(&'static str),
}

#[derive(Clone, Debug)]
struct Writer {
    kind: WriteKind,
    instruction: String,
    condition: Expr,
    preset: Option<String>,
    program: Option<String>,
    block: Option<String>,
    row: usize,
    cell: String,
    /// Scan-order position of the instruction.
    seq: usize,
    /// Value a plain `MOV` of a constant leaves in the destination word.
    constant: Option<i64>,
}

impl Writer {
    fn location(&self) -> Value {
        json!({
            "program": self.program,
            "block": self.block,
            "row": self.row,
            "cell": self.cell,
            "instruction": self.instruction,
            "condition": self.condition.to_json(),
        })
    }

    fn place(&self) -> String {
        format!(
            "{}/{} 回路{} {}",
            self.program.as_deref().unwrap_or("?"),
            self.block.as_deref().unwrap_or("?"),
            self.row,
            self.instruction
        )
    }
}

/// Parts of the program whose writes are not indexed. A body that is not
/// analysed at all may write any area. (`programs_not_run` alone is not
/// here: a standby program nothing starts or calls cannot write.)
const HIDES_ANY_AREA: [&str; 7] = [
    "st_sheets_not_analysed",
    "fbd_not_analysed",
    "sfc_not_analysed",
    "plcopen_not_analysed",
    "programs_not_analysed",
    "standby_program_not_analysed",
    "stopped_rows",
];

/// Devices a write covers beyond the device its writer is indexed under.
#[derive(Clone, Debug)]
struct Extent {
    start: u32,
    /// One past the last unit.
    end: u32,
    reason: &'static str,
    place: String,
}

#[derive(Default)]
struct Index {
    writers: BTreeMap<String, Vec<Writer>>,
    incomplete: BTreeSet<&'static str>,
    /// Flow instructions (jumps, subroutine calls and boundaries, loops)
    /// that the straight-line analysis does not follow, in scan order:
    /// `(kind, place, count)` (several in one rung are counted).
    flow: Vec<(&'static str, String, usize)>,
    /// Writes whose target is not a single device:
    /// `(area or None for any, reason) -> (count, first place)`.
    hidden: BTreeMap<(Option<String>, &'static str), (usize, String)>,
    /// Device ranges written as a whole (multi-word, digit-specified,
    /// block and subroutine-argument writes), by area.
    extents: BTreeMap<String, Vec<Extent>>,
    /// Function devices (`FY`, `FD`) written in subroutines: argument number
    /// -> (units written or `None` when unknown, first place).
    function_writes: BTreeMap<u32, (Option<u32>, String)>,
    /// Subroutine calls: arguments after the pointer, and the place.
    calls: Vec<(Vec<String>, String)>,
    /// Programs `PSCAN` may start (`None`: any program).
    started: BTreeSet<Option<String>>,
    timer_units: BTreeMap<&'static str, String>,
    seq: usize,
    /// Constant `MOV`s seen so far in this pass, in scan order.
    words: BTreeMap<String, Vec<(Expr, i64)>>,
    /// Comparisons replaced by the conditions of the constant `MOV`s.
    resolved: Vec<(String, Expr)>,
}

struct Place {
    program: Option<String>,
    block: Option<String>,
    row: usize,
}

impl Place {
    fn text(&self, instruction: &str) -> String {
        format!(
            "{}/{} 回路{} {instruction}",
            self.program.as_deref().unwrap_or("?"),
            self.block.as_deref().unwrap_or("?"),
            self.row,
        )
    }
}

fn flow_kind(operation: &str) -> Option<&'static str> {
    Some(match operation {
        "CJ" | "SCJ" | "JMP" | "GOEND" => "jump",
        "CALL" | "ECALL" | "XCALL" | "FCALL" | "EFCALL" => "subroutine_call",
        "RET" | "SRET" | "IRET" | "FEND" => "subroutine_boundary",
        "FOR" | "NEXT" | "BREAK" => "loop",
        _ => return None,
    })
}

/// The stored value of a constant written through an operand of this type,
/// read back as `read` (the engine's `Code::normalize`). `None` for types
/// whose comparison is not modelled here (bit, real, string).
fn typed(code: &str, value: i64) -> Option<(u8, i64)> {
    Some(match code {
        "A16" | "A16u" => (16, value as u16 as i64),
        "A16s" => (16, value as i16 as i64),
        "A32" | "A32u" => (32, value as u32 as i64),
        "A32s" => (32, value as i32 as i64),
        _ => return None,
    })
}

#[derive(Default)]
struct Rail {
    power: Option<Expr>,
    blocks: Vec<Expr>,
    memory: Vec<Expr>,
}

impl Rail {
    fn get(&self) -> Expr {
        self.power
            .clone()
            .unwrap_or_else(|| atom("条件なし", "no_condition"))
    }

    fn combine(&mut self, logic: &str, value: Expr) {
        self.power = Some(match logic {
            "a" => and(vec![self.get(), value]),
            "o" => or(vec![self.get(), value]),
            _ => {
                if let Some(previous) = self.power.take() {
                    self.blocks.push(previous);
                }
                value
            }
        });
    }

    fn branch(&mut self, operation: &str) {
        match operation {
            "MPS" => self.memory.push(self.get()),
            "MRD" => self.power = Some(self.memory.last().cloned().unwrap_or_else(|| self.get())),
            "MPP" => self.power = Some(self.memory.pop().unwrap_or_else(|| self.get())),
            "ANB" | "ORB" => {
                let block = self
                    .blocks
                    .pop()
                    .unwrap_or_else(|| atom("分岐の不足", "branch_underflow"));
                let current = self.get();
                self.power = Some(if operation == "ANB" {
                    and(vec![block, current])
                } else {
                    or(vec![block, current])
                });
            }
            _ => {}
        }
    }
}

impl Index {
    /// Two passes: the first finds every writer, the second may then replace
    /// a comparison of a word that only constant `MOV`s write.
    fn build(ir: &TrialIr) -> Self {
        let first = Self::scan(ir, None);
        Self::scan(ir, Some(&first.writers))
    }

    fn scan(ir: &TrialIr, prior: Option<&BTreeMap<String, Vec<Writer>>>) -> Self {
        let mut index = Self::default();
        if let Some(limits) = &ir.timer_limits {
            index
                .timer_units
                .insert("low_speed", limits.low_speed_ms.clone());
            index
                .timer_units
                .insert("high_speed", limits.high_speed_ms.clone());
            index.timer_units.insert("long", limits.long_ms.clone());
        }
        if ir.st.as_ref().is_some_and(|sheets| !sheets.is_empty()) {
            index.incomplete.insert("st_sheets_not_analysed");
        }
        if ir.fbd.is_some() {
            index.incomplete.insert("fbd_not_analysed");
        }
        if ir.sfc.is_some() {
            index.incomplete.insert("sfc_not_analysed");
        }
        if ir.plcopen.as_ref().is_some_and(|sheets| !sheets.is_empty()) {
            index.incomplete.insert("plcopen_not_analysed");
        }
        let sheets = ir
            .plan
            .sheets
            .iter()
            .map(|sheet| (&sheet.key, sheet))
            .collect::<BTreeMap<_, _>>();
        let mut owners: BTreeMap<&str, (Option<String>, Option<String>)> = BTreeMap::new();
        let mut ordinals: BTreeMap<&str, usize> = BTreeMap::new();
        let mut master: Vec<Expr> = Vec::new();
        let mut current_db: Option<&str> = None;
        for row in &ir.rows {
            let db = row.key.0.as_str();
            if current_db != Some(db) {
                master.clear();
                current_db = Some(db);
            }
            if let Some(sheet) = sheets.get(&row.key) {
                owners.insert(db, (sheet.program_name.clone(), sheet.block_name.clone()));
            }
            let ordinal = ordinals.entry(db).or_default();
            *ordinal += 1;
            let (program, block) = owners.get(db).cloned().unwrap_or_default();
            let place = Place {
                program,
                block,
                row: *ordinal,
            };
            if row.stop.is_some() {
                index.incomplete.insert("stopped_rows");
                continue;
            }
            index.row(ir, row, &place, &mut master, prior);
        }
        index.argument_writes(ir);
        index.programs(ir);
        index
    }

    /// Programs the plan does not run. A standby program runs only when a
    /// subroutine call or `PSCAN` reaches it, and its rows are indexed when
    /// a call target brings them in; fixed-scan and event programs run
    /// without being started.
    fn programs(&mut self, ir: &TrialIr) {
        if !ir.plan.not_run.is_empty() {
            self.incomplete.insert("programs_not_analysed");
        }
        // Their rows are listed as if they ran in every scan.
        if !ir.plan.initial.is_empty() {
            self.incomplete.insert("initial_programs_as_scan");
        }
        if !ir.plan.triggers.is_empty() {
            self.incomplete.insert("triggered_programs_as_scan");
        }
        let present: BTreeSet<&str> = ir.rows.iter().map(|row| row.key.0.as_str()).collect();
        let targets = ir
            .subroutines
            .iter()
            .flat_map(|subroutines| &subroutines.targets)
            .collect::<Vec<_>>();
        for (_, name, reason) in &ir.plan.skipped_programs {
            self.incomplete.insert("programs_not_run");
            if !reason.starts_with("standby") {
                self.incomplete.insert("programs_not_analysed");
                continue;
            }
            let called = targets.iter().filter(|target| target.program == *name);
            let analysed = called.clone().any(|target| {
                target
                    .row
                    .as_ref()
                    .is_some_and(|row| present.contains(row.0.as_str()))
            });
            let reached =
                called.count() > 0 || self.started.contains(&None) || self.started.contains(name);
            if reached && !analysed {
                self.incomplete.insert("standby_program_not_analysed");
            }
        }
    }

    /// Writes to `FY`/`FD` in a subroutine land on the caller's arguments.
    fn argument_writes(&mut self, ir: &TrialIr) {
        let calls = std::mem::take(&mut self.calls);
        let writes = self.function_writes.clone();
        for (arguments, place) in &calls {
            for (number, (units, _)) in &writes {
                let Some(argument) = arguments.get(*number as usize) else {
                    continue;
                };
                let found = span(ir, argument, "A16", Some(1));
                match found {
                    Some(found) => {
                        // A word argument takes the width the subroutine
                        // writes; a bit or digit argument its own width.
                        let width = match (digits(argument), units) {
                            (Some((_, bits)), _) => Some(bits),
                            (None, _) if leaf_bit(&found.name) => Some(1),
                            (None, units) => *units,
                        };
                        match width {
                            Some(width) => self.extend(
                                &found.area,
                                found.start,
                                width,
                                "subroutine_argument",
                                place.clone(),
                            ),
                            None => self.hide_area(
                                Some(found.area),
                                "subroutine_argument",
                                place.clone(),
                            ),
                        }
                    }
                    None => {
                        if let Some(area) = write_area(ir, argument) {
                            self.hide_area(area, "subroutine_argument", place.clone());
                        }
                    }
                }
            }
        }
        self.calls = calls;
    }

    fn extend(&mut self, area: &str, start: u32, units: u32, reason: &'static str, place: String) {
        self.extents
            .entry(area.to_owned())
            .or_default()
            .push(Extent {
                start,
                end: start.saturating_add(units),
                reason,
                place,
            });
    }

    /// The range write covering a device that has no writer of its own.
    fn covering(&self, name: &str) -> Option<&Extent> {
        let word = name.split_once('.').map_or(name, |(word, _)| word);
        let found = device::parse(word)?;
        self.extents
            .get(found.area)?
            .iter()
            .find(|extent| (extent.start..extent.end).contains(&found.address))
    }

    fn add(&mut self, name: String, writer: Writer) {
        self.writers.entry(name).or_default().push(writer);
    }

    /// Record a write whose target is not one device.
    fn hide(&mut self, ir: &TrialIr, step: &Instruction, operand: &str, place: &Place) {
        if let Some(number) = function_device(operand) {
            self.function_write(number, Some(1), place.text(&instruction_name(step)));
            return;
        }
        if let Some(area) = write_area(ir, operand) {
            let reason = match device_name(ir, operand) {
                Some(_) => "write_target_unknown",
                None => unresolved_reason(operand),
            };
            self.hide_area(area, reason, place.text(&instruction_name(step)));
        }
    }

    fn function_write(&mut self, number: u32, units: Option<u32>, place: String) {
        let entry = self.function_writes.entry(number).or_insert((units, place));
        entry.0 = entry.0.zip(units).map(|(seen, units)| seen.max(units));
    }

    fn hide_area(&mut self, area: Option<String>, reason: &'static str, place: String) {
        self.hidden.entry((area, reason)).or_insert((0, place)).0 += 1;
    }

    /// Why a device with no indexed writer may still be written somewhere
    /// the analysis does not see. Empty when it is a confirmed input.
    fn unseen_writers(&self, name: &str) -> Vec<String> {
        let mut reasons: Vec<String> = HIDES_ANY_AREA
            .iter()
            .filter(|kind| self.incomplete.contains(*kind))
            .map(|kind| (*kind).to_owned())
            .collect();
        let area = leaf_area(name);
        for (hidden_area, reason) in self.hidden.keys() {
            if hidden_area.is_none() || *hidden_area == area {
                reasons.push(format!(
                    "{reason}:{}",
                    hidden_area.as_deref().unwrap_or("*")
                ));
            }
        }
        reasons
    }

    fn row(
        &mut self,
        ir: &TrialIr,
        row: &Row,
        place: &Place,
        master: &mut Vec<Expr>,
        prior: Option<&BTreeMap<String, Vec<Writer>>>,
    ) {
        let mut rail = Rail::default();
        let gated = |condition: Expr, master: &Vec<Expr>| {
            let mut parts = master.clone();
            parts.push(condition);
            and(parts)
        };
        for step in &row.instructions {
            self.seq += 1;
            let seq = self.seq;
            let operands = &step.operands;
            let writer = |kind, condition, preset| Writer {
                seq,
                constant: None,
                kind,
                instruction: instruction_name(step),
                condition,
                preset,
                program: place.program.clone(),
                block: place.block.clone(),
                row: place.row,
                cell: step.cell.clone(),
            };
            match (step.ld_category.as_str(), step.operation.as_str()) {
                _ if step.kind == "branch" => rail.branch(&step.operation),
                ("ct", "A" | "B") if operands.len() == 1 => {
                    let base = match operand_expr(ir, &operands[0].operand) {
                        Expr::Var(name) if prior.is_some_and(|p| previous_scan(p, &name, seq)) => {
                            Expr::Prev(name)
                        }
                        other => other,
                    };
                    let value = match step.condition.as_str() {
                        "p" | "f" => atom(
                            format!(
                                "{}{}",
                                if step.condition == "p" { "↑" } else { "↓" },
                                base.render()
                            ),
                            "edge",
                        ),
                        _ => base,
                    };
                    let value = if step.operation == "B" {
                        not(value)
                    } else {
                        value
                    };
                    rail.combine(&step.logic_type, value);
                }
                ("ct", "INV") => rail.power = Some(not(rail.get())),
                ("ct", "ME" | "EG") => {
                    let name = match (step.operation.as_str(), step.condition.as_str()) {
                        ("ME", "p") => "MEP",
                        ("ME", _) => "MEF",
                        (_, "p") => "EGP",
                        _ => "EGF",
                    };
                    rail.power = Some(atom(format!("{name}({})", rail.get().render()), "edge"));
                }
                ("ct", operation) if !step.logic_type.is_empty() => {
                    let texts: Vec<_> = operands
                        .iter()
                        .map(|operand| operand_text(ir, &operand.operand))
                        .collect();
                    let comparison = matches!(operation, "EQ" | "NE" | "GT" | "LT" | "GE" | "LE");
                    let text = if comparison && texts.len() >= 2 {
                        format!(
                            "{} {} {}",
                            texts[0],
                            step.ld_operation,
                            texts[1..].join(" ")
                        )
                    } else {
                        format!("{} {}", step.ld_operation, texts.join(" "))
                    };
                    let reason = if comparison {
                        "comparison"
                    } else {
                        "contact_instruction"
                    };
                    let value = prior
                        .filter(|_| comparison && operands.len() == 2)
                        .and_then(|prior| self.compare(ir, prior, step, seq))
                        .map(|resolved| {
                            if !self.resolved.iter().any(|(seen, _)| *seen == text) {
                                self.resolved.push((text.clone(), resolved.clone()));
                            }
                            resolved
                        })
                        .unwrap_or_else(|| atom(text, reason));
                    rail.combine(&step.logic_type, value);
                }
                ("cl", "OUT")
                    if step.condition == "a" && operands.len() == 1 && step.ld_operation == "c" =>
                {
                    if let Some(name) = device_name(ir, &operands[0].operand) {
                        let condition = gated(rail.get(), master);
                        self.add(name, writer(WriteKind::Out, condition, None));
                    } else {
                        self.hide(ir, step, &operands[0].operand, place);
                    }
                }
                ("cl", "OUT" | "OUTH") if step.condition == "a" && operands.len() == 2 => {
                    if let Some(name) = device_name(ir, &operands[0].operand) {
                        let condition = gated(rail.get(), master);
                        let preset = operand_text(ir, &operands[1].operand);
                        self.add(name, writer(WriteKind::Coil, condition, Some(preset)));
                    } else {
                        self.hide(ir, step, &operands[0].operand, place);
                    }
                }
                ("cl", "SET" | "RST") if operands.len() == 1 => {
                    if let Some(name) = device_name(ir, &operands[0].operand) {
                        let kind = if step.operation == "SET" {
                            WriteKind::Set
                        } else {
                            WriteKind::Rst
                        };
                        let condition = gated(rail.get(), master);
                        self.add(name, writer(kind, condition, None));
                    } else {
                        self.hide(ir, step, &operands[0].operand, place);
                    }
                }
                ("cl", "MC") => {
                    // The engine writes the rail state at MC to its bit.
                    let condition = gated(rail.get(), master);
                    if let Some(bit) = operands.get(1) {
                        match device_name(ir, &bit.operand) {
                            Some(name) => {
                                self.add(name, writer(WriteKind::Out, condition.clone(), None))
                            }
                            None => self.hide(ir, step, &bit.operand, place),
                        }
                    }
                    master.push(condition);
                }
                ("cl", "MCR") => master.clear(),
                ("cl", "END") => {}
                ("cl", operation) if flow_kind(operation).is_some() => {
                    let kind = flow_kind(operation).unwrap_or("flow");
                    let text = place.text(&instruction_name(step));
                    let pointer = operands.iter().position(|operand| {
                        operand.type_code == "p"
                            || operand.operand.strip_prefix('P').is_some_and(|number| {
                                !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())
                            })
                    });
                    if let (Some(pointer), "subroutine_call") = (pointer, kind) {
                        let arguments = operands[pointer + 1..]
                            .iter()
                            .map(|operand| operand.operand.clone())
                            .collect();
                        self.calls.push((arguments, text.clone()));
                    }
                    match self.flow.last_mut() {
                        Some((last, at, count)) if *last == kind && *at == text => *count += 1,
                        _ => self.flow.push((kind, text, 1)),
                    }
                }
                ("cl", "PSCAN") => {
                    let name = operands
                        .first()
                        .and_then(|operand| program_name(&operand.operand));
                    self.started.insert(name);
                }
                ("cl", _) => {
                    // Instructions with known operand roles write only those
                    // operands; for the others the last operand is taken as
                    // the one written.
                    let codes: Vec<&str> =
                        step.operands.iter().map(|o| o.type_code.as_str()).collect();
                    let roles = written_operands(&step.operation, &codes);
                    let known = roles.is_some();
                    let roles = roles.unwrap_or_else(|| {
                        operands
                            .len()
                            .checked_sub(1)
                            .map(|last| vec![(last, Count::One)])
                            .unwrap_or_default()
                    });
                    let text = place.text(&instruction_name(step));
                    let mut targets = Vec::new();
                    let mut unresolved = false;
                    for (at, count) in roles {
                        let operand = &operands[at];
                        // `Words` counts single words of a 16-bit view.
                        let code = match count {
                            Count::Words(_) => "A16",
                            _ => operand.type_code.as_str(),
                        };
                        let items = match count {
                            Count::One => Some(1),
                            Count::Words(words) => Some(words),
                            Count::Operand(at) => operands
                                .get(at)
                                .and_then(|operand| constant(&operand.operand))
                                .and_then(|value| u32::try_from(value).ok()),
                        };
                        if let Some(number) = function_device(&operand.operand) {
                            let units = type_units(code)
                                .zip(items)
                                .map(|(units, items)| units * items);
                            self.function_write(number, units, text.clone());
                            continue;
                        }
                        match span(ir, &operand.operand, code, items) {
                            Some(found) => {
                                match found.units {
                                    Some(units) if units > 1 => self.extend(
                                        &found.area,
                                        found.start,
                                        units,
                                        "range_written",
                                        text.clone(),
                                    ),
                                    Some(_) => {}
                                    None => self.hide_area(
                                        Some(found.area.clone()),
                                        "width_unknown",
                                        text.clone(),
                                    ),
                                }
                                targets.push((at, found.name));
                            }
                            None if known => self.hide(ir, step, &operand.operand, place),
                            None => unresolved = true,
                        }
                    }
                    if unresolved {
                        // An instruction writes only within its operands (a
                        // block transfer from its destination onwards).
                        for operand in operands {
                            self.hide(ir, step, &operand.operand, place);
                        }
                    }
                    for (at, name) in targets {
                        let reason = if step.operation == "OUT" {
                            "pulse_output"
                        } else {
                            "written_by_instruction"
                        };
                        let condition = gated(rail.get(), master);
                        let constant = (step.operation == "MOV"
                            && step.condition == "a"
                            && operands.len() == 2
                            && at == 1)
                            .then(|| constant(&operands[0].operand))
                            .flatten()
                            .and_then(|value| typed(&operands[1].type_code, value))
                            .filter(|(width, _)| *width == 16)
                            .map(|(_, value)| value);
                        if let Some(value) = constant {
                            self.words
                                .entry(name.clone())
                                .or_default()
                                .push((condition.clone(), value));
                        }
                        let mut written = writer(WriteKind::Other(reason), condition, None);
                        written.constant = constant;
                        self.add(name, written);
                    }
                }
                _ => {}
            }
        }
        if let Some(call) = &row.call {
            let condition = gated(rail.get(), master);
            for segment in &call.segments {
                let mut written = Vec::new();
                if segment.kind == "output_value" {
                    written.push(segment.actual.as_str());
                }
                if segment.kind == "output_grid" {
                    for step in segment.grid.iter().flatten() {
                        if matches!(step.operation.as_str(), "OUT" | "SET" | "RST") {
                            written.extend(step.operands.first().map(|o| o.operand.as_str()));
                        }
                    }
                    for entry in &segment.instructions {
                        if let gx3sim_ir::fbd::MilEntry::Instruction(step) = entry {
                            if matches!(step.operation.as_str(), "OUT" | "SET" | "RST") {
                                written.extend(step.operands.first().map(String::as_str));
                            }
                        }
                    }
                }
                for operand in written {
                    if device_name(ir, operand).is_none() {
                        if let Some(area) = write_area(ir, operand) {
                            let text = format!("{} {}", call.type_name, segment.formal);
                            self.hide_area(area, unresolved_reason(operand), place.text(&text));
                        }
                    }
                    if let Some(name) = device_name(ir, operand) {
                        self.add(
                            name,
                            Writer {
                                kind: WriteKind::Other("fb_output"),
                                instruction: format!("{} {}", call.type_name, segment.formal),
                                condition: condition.clone(),
                                preset: None,
                                program: place.program.clone(),
                                block: place.block.clone(),
                                row: place.row,
                                cell: String::new(),
                                seq: self.seq,
                                constant: None,
                            },
                        );
                    }
                }
            }
        }
    }
}

impl Index {
    /// `D == K` where every writer of `D` is an earlier constant `MOV` and the
    /// first of them is unconditional: the comparison holds exactly when the
    /// last `MOV` that fires wrote a matching value.
    fn compare(
        &self,
        ir: &TrialIr,
        prior: &BTreeMap<String, Vec<Writer>>,
        step: &Instruction,
        seq: usize,
    ) -> Option<Expr> {
        let (left, right) = (&step.operands[0], &step.operands[1]);
        let (word, read_as, limit, word_left) =
            match (constant(&left.operand), constant(&right.operand)) {
                (None, Some(limit)) => (&left.operand, &left.type_code, (right, limit), true),
                (Some(limit), None) => (&right.operand, &right.type_code, (left, limit), false),
                _ => return None,
            };
        let word = device_name(ir, word)?;
        // Compare as the engine does: both sides normalised to the operand
        // types of the comparison. Only 16-bit integer views of the 16-bit
        // `MOV` destination are modelled.
        let (width, _) = typed(read_as, 0)?;
        let (_, limit) = typed(&limit.0.type_code, limit.1)?;
        if width != 16 {
            return None;
        }
        let writers = prior.get(&word)?;
        if writers.len() > MAX_WORD_WRITERS
            || writers
                .iter()
                .any(|writer| writer.constant.is_none() || writer.seq >= seq)
        {
            return None;
        }
        let history = self.words.get(&word)?;
        if history.len() != writers.len() || history.first()?.0 != Expr::Const(true) {
            return None;
        }
        let holds = |value: i64| {
            let value = typed(read_as, value).map_or(value, |(_, value)| value);
            let (a, b) = if word_left {
                (value, limit)
            } else {
                (limit, value)
            };
            match step.operation.as_str() {
                "EQ" => a == b,
                "NE" => a != b,
                "GT" => a > b,
                "LT" => a < b,
                "GE" => a >= b,
                "LE" => a <= b,
                _ => false,
            }
        };
        let mut terms = Vec::new();
        for (index, (condition, value)) in history.iter().enumerate() {
            if !holds(*value) {
                continue;
            }
            let mut parts = vec![condition.clone()];
            parts.extend(
                history[index + 1..]
                    .iter()
                    .map(|(later, _)| not(later.clone())),
            );
            terms.push(and(parts));
        }
        Some(or(terms)).filter(|expr| expr.size() <= MAX_COMPARISON_NODES)
    }
}

/// A contact of a device whose only writer is an `OUT` that executes later
/// in the scan reads the value of the previous scan. Self-holds and latches
/// are left alone: their own contact is a previous value by design.
fn previous_scan(prior: &BTreeMap<String, Vec<Writer>>, name: &str, seq: usize) -> bool {
    matches!(
        prior.get(name).map(Vec::as_slice),
        Some([writer]) if writer.kind == WriteKind::Out
            && writer.seq > seq
            && !writer.condition.mentions(name)
    )
}

pub(crate) fn constant(operand: &str) -> Option<i64> {
    let body = operand.strip_prefix("c{s=")?.strip_suffix('}')?;
    let mut fields = body.split(':');
    let kind = fields.next()?;
    if !(kind.starts_with('K') || kind.starts_with('H')) {
        return None;
    }
    fields
        .find_map(|field| field.strip_prefix("v="))?
        .parse()
        .ok()
}

fn instruction_name(step: &Instruction) -> String {
    match (step.operation.as_str(), step.ld_operation.as_str()) {
        ("OUT", "c") => "OUT".into(),
        (_, "") => step.operation.clone(),
        (_, ld) if ld.contains("__") => step.operation.clone(),
        (_, ld) => ld.into(),
    }
}

// ---------------------------------------------------------------- 遡り

enum Role<'a> {
    Input,
    Expand(&'a Writer),
    Latch,
    Timer,
    Stop(&'static str),
}

struct Analyzer<'a> {
    index: &'a Index,
    cache: BTreeMap<String, (Expr, Vec<String>)>,
    stopped: BTreeMap<String, &'static str>,
}

/// One output (or latch) as seen through its writers.
struct Entry {
    device: String,
    mode: &'static str,
    writers: Vec<Writer>,
    start: Option<Expr>,
    hold: Option<Expr>,
    common: Option<Expr>,
    reset: Option<Expr>,
    self_hold: bool,
    factored: bool,
    double_coil: bool,
    expanded: Vec<String>,
    extra_unresolved: Vec<(String, &'static str)>,
    /// Writes to overlapping devices whose order against this output's own
    /// writers is not resolved.
    overlaps: Vec<(String, String)>,
}

impl<'a> Analyzer<'a> {
    fn new(index: &'a Index) -> Self {
        Self {
            index,
            cache: BTreeMap::new(),
            stopped: BTreeMap::new(),
        }
    }

    fn writers(&self, name: &str) -> &'a [Writer] {
        self.index
            .writers
            .get(name)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// Writes to a different device that also reach `name`: a word write onto
    /// a bit, a bit write inside a word, or a range write over it, as
    /// `(device or area, place)`.
    fn overlap_places(&self, name: &str) -> Vec<(String, String)> {
        let mut found = Vec::new();
        if let Some((word, _)) = name.split_once('.') {
            for writer in self.writers(word) {
                found.push((word.to_owned(), writer.place()));
            }
        } else {
            let prefix = format!("{name}.");
            for (key, writers) in self.index.writers.range(prefix.clone()..) {
                if !key.starts_with(&prefix) {
                    break;
                }
                for writer in writers {
                    found.push((key.clone(), writer.place()));
                }
            }
        }
        if let Some(extent) = self.index.covering(name) {
            found.push((name.to_owned(), extent.place.clone()));
        }
        found
    }

    fn overlapping_writes(&self, name: &str) -> bool {
        !self.overlap_places(name).is_empty()
    }

    fn role(&self, name: &str) -> Role<'a> {
        if is_timer(name) || is_counter(name) {
            return Role::Timer;
        }
        let writers = self.writers(name);
        if writers.is_empty() {
            // A bit of a word (`D10.3`) is also written by writes to the word.
            if let Some((word, _)) = name.split_once('.') {
                if !self.writers(word).is_empty() {
                    return Role::Stop("word_written");
                }
            } else {
                // A word is also written by writes to its bits.
                let prefix = format!("{name}.");
                let bits = self.index.writers.range(prefix.clone()..).next();
                if bits.is_some_and(|(key, _)| key.starts_with(&prefix)) {
                    return Role::Stop("bit_written");
                }
            }
            if let Some(extent) = self.index.covering(name) {
                return Role::Stop(extent.reason);
            }
            return Role::Input;
        }
        if writers
            .iter()
            .any(|writer| matches!(writer.kind, WriteKind::Other(_) | WriteKind::Coil))
        {
            let reason = writers
                .iter()
                .find_map(|writer| match writer.kind {
                    WriteKind::Other(reason) => Some(reason),
                    _ => None,
                })
                .unwrap_or("written_by_instruction");
            return Role::Stop(reason);
        }
        if writers
            .iter()
            .any(|writer| matches!(writer.kind, WriteKind::Set | WriteKind::Rst))
        {
            return Role::Latch;
        }
        if self.overlapping_writes(name) {
            // A word write and a bit write to the same bits: the order decides
            // the value, so the single OUT is not the whole story.
            return Role::Stop("overlapping_writes");
        }
        match writers {
            [single] if single.condition.mentions(name) => Role::Latch,
            [single] => Role::Expand(single),
            _ => Role::Stop("multiple_out"),
        }
    }

    fn expand(&mut self, expr: &Expr, stack: &mut Vec<String>, used: &mut Vec<String>) -> Expr {
        match expr {
            Expr::Var(name) => {
                let Role::Expand(writer) = self.role(name) else {
                    return expr.clone();
                };
                if let Some((cached, nested)) = self.cache.get(name) {
                    for item in nested.iter().chain([name]) {
                        if !used.contains(item) {
                            used.push(item.clone());
                        }
                    }
                    return cached.clone();
                }
                if stack.contains(name) {
                    self.stopped.insert(name.clone(), "cycle");
                    return expr.clone();
                }
                if stack.len() >= MAX_DEPTH {
                    self.stopped.insert(name.clone(), "depth");
                    return expr.clone();
                }
                stack.push(name.clone());
                let mut nested = Vec::new();
                let result = self.expand(&writer.condition, stack, &mut nested);
                stack.pop();
                if result.size() > MAX_NODES {
                    self.stopped.insert(name.clone(), "too_large");
                    return expr.clone();
                }
                for item in nested.iter().chain([name]) {
                    if !used.contains(item) {
                        used.push(item.clone());
                    }
                }
                self.cache.insert(name.clone(), (result.clone(), nested));
                result
            }
            Expr::Not(inner) => not(self.expand(inner, stack, used)),
            Expr::And(items) => and(items
                .iter()
                .map(|item| self.expand(item, stack, used))
                .collect()),
            Expr::Or(items) => or(items
                .iter()
                .map(|item| self.expand(item, stack, used))
                .collect()),
            other => other.clone(),
        }
    }

    fn entry(&mut self, name: &str) -> Entry {
        let writers = self.writers(name).to_vec();
        let by = |kind: fn(&WriteKind) -> bool| -> Vec<&Writer> {
            writers.iter().filter(|writer| kind(&writer.kind)).collect()
        };
        let outs = by(|kind| *kind == WriteKind::Out);
        let sets = by(|kind| *kind == WriteKind::Set);
        let rsts = by(|kind| *kind == WriteKind::Rst);
        let coils = by(|kind| *kind == WriteKind::Coil);
        let extra_unresolved = writers
            .iter()
            .filter_map(|writer| match writer.kind {
                WriteKind::Other(reason) => Some((writer.place(), reason)),
                _ => None,
            })
            .collect();
        let mut entry = Entry {
            device: name.to_owned(),
            mode: "input",
            start: None,
            hold: None,
            common: None,
            reset: None,
            self_hold: false,
            factored: false,
            double_coil: outs.len() > 1,
            expanded: Vec::new(),
            extra_unresolved,
            overlaps: if is_timer(name) || is_counter(name) {
                Vec::new()
            } else {
                self.overlap_places(name)
            },
            writers: writers.clone(),
        };
        let any = |list: &[&Writer]| or(list.iter().map(|w| w.condition.clone()).collect());
        if !coils.is_empty() {
            entry.mode = "timer";
            entry.start = Some(any(&coils));
            entry.reset = (!rsts.is_empty()).then(|| any(&rsts));
        } else if !sets.is_empty() || !rsts.is_empty() {
            entry.mode = "set_reset";
            let mut start = sets.iter().map(|w| w.condition.clone()).collect::<Vec<_>>();
            // An OUT on a SET/RST device also turns it on; keep it visible.
            start.extend(outs.iter().map(|w| w.condition.clone()));
            entry.start = Some(or(start));
            entry.reset = (!rsts.is_empty()).then(|| any(&rsts));
        } else if let Some(last) = outs.last() {
            // With a double coil the last OUT in scan order wins.
            let condition = last.condition.clone();
            if condition.mentions(name) {
                entry.mode = "self_hold";
                entry.self_hold = true;
                match factor(&condition, name) {
                    Some((start, hold, common)) => {
                        entry.factored = true;
                        let hold_all = and(vec![hold, common.clone()]);
                        entry.reset = Some(not(hold_all.clone()));
                        entry.start = Some(start);
                        entry.hold = Some(hold_all);
                        entry.common = (common != Expr::Const(true)).then_some(common);
                    }
                    None => entry.start = Some(condition),
                }
            } else {
                entry.mode = "out";
                entry.start = Some(condition);
            }
        } else if !writers.is_empty() {
            entry.mode = "other";
        }
        let mut stack = vec![name.to_owned()];
        let mut used = Vec::new();
        for slot in [
            &mut entry.start,
            &mut entry.hold,
            &mut entry.common,
            &mut entry.reset,
        ] {
            if let Some(expr) = slot.take() {
                *slot = Some(self.expand(&expr, &mut stack, &mut used).nnf(false));
            }
        }
        entry.expanded = used;
        entry
    }

    fn entry_json(
        &self,
        entry: &Entry,
        timers: &mut Vec<String>,
        latches: &mut Vec<String>,
    ) -> Value {
        let mut inputs = BTreeSet::new();
        let mut unconfirmed = BTreeSet::new();
        let mut reasons = BTreeMap::new();
        let mut previous: Vec<Value> = Vec::new();
        let mut blocking = BTreeSet::new();
        let mut unresolved: Vec<Value> = Vec::new();
        fn push_unresolved(text: String, reason: &str, list: &mut Vec<Value>) {
            let item = json!({ "text": text, "reason": reason });
            if !list.contains(&item) {
                list.push(item);
            }
        }
        let slots = [&entry.start, &entry.hold, &entry.common, &entry.reset];
        for (slot_index, slot) in slots.iter().enumerate() {
            let Some(expr) = slot else { continue };
            let mut leaves = Vec::new();
            expr.leaves(false, &mut leaves);
            for (leaf, negated) in leaves {
                if negated && slot_index < 3 {
                    blocking.insert(match leaf {
                        Expr::Var(name) => name.clone(),
                        other => other.render(),
                    });
                }
                match leaf {
                    Expr::Prev(name) => {
                        let item = json!({
                            "device": name,
                            "reason": "written_later_in_scan",
                            "writers": self.writers(name).iter().map(Writer::location).collect::<Vec<_>>(),
                        });
                        if !previous.contains(&item) {
                            previous.push(item);
                        }
                    }
                    Expr::Var(name) => match self.role(name) {
                        Role::Input if self.index.unseen_writers(name).is_empty() => {
                            inputs.insert(name.clone());
                        }
                        Role::Input => {
                            reasons.insert(name.clone(), self.index.unseen_writers(name));
                            unconfirmed.insert(name.clone());
                        }
                        Role::Timer => {
                            if !timers.contains(name) {
                                timers.push(name.clone());
                            }
                        }
                        Role::Latch => {
                            if name != &entry.device && !latches.contains(name) {
                                latches.push(name.clone());
                            }
                        }
                        Role::Expand(_) => push_unresolved(
                            name.clone(),
                            self.stopped.get(name).copied().unwrap_or("not_expanded"),
                            &mut unresolved,
                        ),
                        Role::Stop(reason) => match self.index.covering(name) {
                            Some(extent) if extent.reason == reason => {
                                let item = json!({
                                    "text": name,
                                    "reason": reason,
                                    "place": extent.place,
                                });
                                if !unresolved.contains(&item) {
                                    unresolved.push(item);
                                }
                            }
                            _ => push_unresolved(name.clone(), reason, &mut unresolved),
                        },
                    },
                    Expr::Atom { text, reason } => {
                        push_unresolved(text.clone(), reason, &mut unresolved)
                    }
                    _ => {}
                }
            }
        }
        for (place, reason) in &entry.extra_unresolved {
            push_unresolved(place.clone(), reason, &mut unresolved);
        }
        let expanded = entry
            .expanded
            .iter()
            .filter_map(|name| {
                let writer = self.writers(name).first()?;
                Some(json!({
                    "device": name,
                    "condition": writer.condition.to_json(),
                    "writer": writer.location(),
                }))
            })
            .collect::<Vec<_>>();
        let mut unsettled_reasons: Vec<String> = Vec::new();
        if !entry.overlaps.is_empty() {
            unsettled_reasons.push("overlapping_writes".to_owned());
        }
        for item in &unresolved {
            if let Some(reason) = item["reason"].as_str() {
                if reason_blocks_settled(reason) && !unsettled_reasons.iter().any(|r| r == reason) {
                    unsettled_reasons.push(reason.to_owned());
                }
            }
        }
        json!({
            "device": entry.device,
            "mode": entry.mode,
            "writers": entry.writers.iter().map(Writer::location).collect::<Vec<_>>(),
            "start": opt_json(&entry.start),
            "hold": opt_json(&entry.hold),
            "common": opt_json(&entry.common),
            "reset": opt_json(&entry.reset),
            "self_hold": entry.self_hold,
            "self_hold_factored": entry.factored,
            "double_coil": entry.double_coil,
            "expanded": expanded,
            "inputs": inputs,
            "unconfirmed_inputs": unconfirmed,
            "unconfirmed_reasons": reasons,
            "previous_scan": previous,
            "blocking": blocking,
            "unresolved": unresolved,
            "settled": unsettled_reasons.is_empty(),
            "unsettled_reasons": unsettled_reasons,
            "overlapping_writes": entry
                .overlaps
                .iter()
                .map(|(device, place)| json!({ "device": device, "writer": place }))
                .collect::<Vec<_>>(),
        })
    }

    fn timer_json(
        &mut self,
        name: &str,
        timers: &mut Vec<String>,
        latches: &mut Vec<String>,
    ) -> Value {
        let entry = self.entry(name);
        let preset = entry
            .writers
            .iter()
            .find_map(|writer| writer.preset.clone());
        let instruction = entry
            .writers
            .iter()
            .find(|writer| writer.kind == WriteKind::Coil)
            .map(|writer| writer.instruction.clone());
        let unit = match (
            timer_or_counter(name).map(|(area, _)| area),
            instruction.as_deref(),
        ) {
            (Some("LT" | "LST"), _) => self.index.timer_units.get("long"),
            (Some("T" | "ST"), Some("OUTH")) => self.index.timer_units.get("high_speed"),
            (Some("T" | "ST"), _) => self.index.timer_units.get("low_speed"),
            _ => None,
        };
        let mut value = self.entry_json(&entry, timers, latches);
        value["preset"] = json!(preset);
        value["unit_ms"] = json!(unit);
        value["kind"] = json!(if is_counter(name) { "counter" } else { "timer" });
        value
    }

    fn output_json(&mut self, name: &str) -> Value {
        let entry = self.entry(name);
        let mut timers = Vec::new();
        let mut latches = Vec::new();
        let mut value = self.entry_json(&entry, &mut timers, &mut latches);
        let mut latch_values = Vec::new();
        let mut timer_values = Vec::new();
        let mut queue: VecDeque<_> = latches.clone().into();
        let mut done_latches = 0;
        let mut done_timers = 0;
        loop {
            if let Some(latch) = queue.pop_front() {
                if done_latches >= MAX_LATCHES {
                    value["latches_truncated"] = json!(true);
                    break;
                }
                done_latches += 1;
                let before = latches.len();
                let latch_entry = self.entry(&latch);
                latch_values.push(self.entry_json(&latch_entry, &mut timers, &mut latches));
                queue.extend(latches[before..].iter().cloned());
                continue;
            }
            if done_timers < timers.len() {
                let timer = timers[done_timers].clone();
                done_timers += 1;
                let before = latches.len();
                timer_values.push(self.timer_json(&timer, &mut timers, &mut latches));
                queue.extend(latches[before..].iter().cloned());
                continue;
            }
            break;
        }
        value["latches"] = json!(latch_values);
        value["timers"] = json!(timer_values);
        value
    }
}

/// Split a self-hold condition into `(start, hold, common)` such that
/// `condition = (start | self & hold) & common`.
fn factor(condition: &Expr, name: &str) -> Option<(Expr, Expr, Expr)> {
    let factors = match condition {
        Expr::And(items) => items.clone(),
        other => vec![other.clone()],
    };
    let (with_self, common): (Vec<_>, Vec<_>) =
        factors.into_iter().partition(|item| item.mentions(name));
    let [held] = with_self.as_slice() else {
        return None;
    };
    let me = Expr::Var(name.to_owned());
    let terms = match held {
        Expr::Or(items) => items.clone(),
        other => vec![other.clone()],
    };
    let mut start = Vec::new();
    let mut hold = Vec::new();
    for term in terms {
        if !term.mentions(name) {
            start.push(term);
        } else if term == me {
            hold.push(Expr::Const(true));
        } else if let Expr::And(items) = &term {
            if !items.contains(&me) {
                return None;
            }
            let rest: Vec<_> = items.iter().filter(|item| **item != me).cloned().collect();
            if rest.iter().any(|item| item.mentions(name)) {
                return None;
            }
            hold.push(and(rest));
        } else {
            return None;
        }
    }
    Some((or(start), or(hold), and(common)))
}

// ---------------------------------------------------------------- 入口

pub(crate) fn report(ir: &TrialIr, outputs: &[String]) -> Result<Value, String> {
    let index = Index::build(ir);
    let mut analyzer = Analyzer::new(&index);
    let mut values = Vec::new();
    for output in outputs {
        let name =
            device_name(ir, output).ok_or_else(|| format!("出力の番地を読めません: {output}"))?;
        let mut value = analyzer.output_json(&name);
        if &name != output {
            value["requested"] = json!(output);
        }
        values.push(value);
    }
    let mut incomplete: Vec<Value> = index
        .incomplete
        .iter()
        .map(|kind| json!({ "kind": kind }))
        .collect();
    incomplete.extend(
        index
            .flow
            .iter()
            .map(|(kind, place, count)| json!({ "kind": kind, "place": place, "count": count })),
    );
    let hidden = index
        .hidden
        .iter()
        .map(|((area, reason), (count, first))| {
            json!({ "area": area, "reason": reason, "count": count, "first": first })
        })
        .collect::<Vec<_>>();
    let resolved = index
        .resolved
        .iter()
        .map(|(text, expr)| json!({ "comparison": text, "condition": expr.to_json() }))
        .collect::<Vec<_>>();
    Ok(json!({
        "version": 1,
        "incomplete": incomplete,
        "hidden_writes": hidden,
        "resolved_comparisons": resolved,
        "outputs": values,
    }))
}

/// How the analysis sees a device that a test would drive.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum InputStatus {
    /// Nothing writes it, and no unanalysed part could.
    Confirmed,
    /// Nothing seen writes it, but an unanalysed part could (the reasons).
    Unconfirmed(Vec<String>),
    /// The program writes it (or a covering write reaches it).
    Written(String),
}

/// Canonical device name (`x10` -> `X10`), or `None` when it is not a
/// direct device.
pub(crate) fn canonical_device(ir: &TrialIr, text: &str) -> Option<String> {
    device_name(ir, text)
}

/// Whether each canonical device is an input a test may write.
pub(crate) fn input_status(ir: &TrialIr, names: &[String]) -> BTreeMap<String, InputStatus> {
    let index = Index::build(ir);
    let analyzer = Analyzer::new(&index);
    names
        .iter()
        .map(|name| {
            let status = match analyzer.role(name) {
                Role::Input => {
                    let reasons = index.unseen_writers(name);
                    if reasons.is_empty() {
                        InputStatus::Confirmed
                    } else {
                        InputStatus::Unconfirmed(reasons)
                    }
                }
                Role::Stop(reason) => InputStatus::Written(reason.to_owned()),
                Role::Timer => InputStatus::Written("timer_or_counter".to_owned()),
                Role::Expand(_) | Role::Latch => InputStatus::Written("written".to_owned()),
            };
            (name.clone(), status)
        })
        .collect()
}

fn text_of(value: &Value) -> Option<&str> {
    value.get("text").and_then(Value::as_str)
}

fn names(value: &Value) -> String {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
}

fn print_entry(entry: &Value, indent: &str, out: &mut String) {
    use std::fmt::Write;
    let mode = match entry["mode"].as_str().unwrap_or_default() {
        "out" => "OUT",
        "self_hold" => "自己保持",
        "set_reset" => "SET/RST",
        "timer" => "タイマ・カウンタ",
        "input" => "書く回路なし（入力）",
        _ => "その他の命令",
    };
    let _ = writeln!(
        out,
        "{indent}{}  {mode}",
        entry["device"].as_str().unwrap_or("?")
    );
    for writer in entry["writers"].as_array().into_iter().flatten() {
        let _ = writeln!(
            out,
            "{indent}  書く場所: {}/{} 回路{} {}",
            writer["program"].as_str().unwrap_or("?"),
            writer["block"].as_str().unwrap_or("?"),
            writer["row"],
            writer["instruction"].as_str().unwrap_or("?"),
        );
    }
    let (start_label, reset_label) = if entry["mode"] == "set_reset" {
        ("SET", "RST")
    } else {
        ("入る", "解除")
    };
    // `hold` already contains `common`; show `common` on its own only when
    // the self-hold branch adds more.
    let shared = !entry["common"].is_null();
    let hold_label = if shared && entry["common"] == entry["hold"] {
        "保持（入るときも要る直列）"
    } else {
        "保持"
    };
    for (label, key) in [
        (start_label, "start"),
        (hold_label, "hold"),
        ("共通の直列（入るときも要る）", "common"),
        (reset_label, "reset"),
    ] {
        if key == "common" && entry["common"] == entry["hold"] {
            continue;
        }
        if let Some(text) = text_of(&entry[key]) {
            let _ = writeln!(out, "{indent}  {label}: {text}");
        }
    }
    if entry["self_hold"] == true && entry["self_hold_factored"] == false {
        let _ = writeln!(
            out,
            "{indent}  （自分の接点が入る・保持に分けられない形で現れる）"
        );
    }
    if let Some(preset) = entry["preset"].as_str() {
        match entry["unit_ms"].as_str() {
            Some(unit) => {
                let _ = writeln!(out, "{indent}  設定値: {preset}（1 = {unit} ms）");
            }
            None => {
                let _ = writeln!(out, "{indent}  設定値: {preset}");
            }
        }
    }
    for (label, key) in [
        ("止める", "blocking"),
        ("入力", "inputs"),
        (
            "入力（未確認: 解析していない部分が書くかもしれない）",
            "unconfirmed_inputs",
        ),
    ] {
        let list = names(&entry[key]);
        if !list.is_empty() {
            let _ = writeln!(out, "{indent}  {label}: {list}");
        }
    }
    // Inputs that share the same reasons are listed together.
    let mut groups: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for (name, reasons) in entry["unconfirmed_reasons"]
        .as_object()
        .into_iter()
        .flatten()
    {
        let reasons = reasons
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        groups.entry(reasons).or_default().push(name);
    }
    for (reasons, devices) in groups {
        let _ = writeln!(out, "{indent}    理由 {reasons}: {}", devices.join(", "));
    }
    for item in entry["expanded"].as_array().into_iter().flatten() {
        let _ = writeln!(
            out,
            "{indent}  展開: {} = {}",
            item["device"].as_str().unwrap_or("?"),
            text_of(&item["condition"]).unwrap_or("?")
        );
    }
    for item in entry["previous_scan"].as_array().into_iter().flatten() {
        let places = item["writers"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|writer| {
                format!(
                    "{}/{} 回路{} {}",
                    writer["program"].as_str().unwrap_or("?"),
                    writer["block"].as_str().unwrap_or("?"),
                    writer["row"],
                    writer["instruction"].as_str().unwrap_or("?"),
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(
            out,
            "{indent}  前回スキャンの値: {}（読んだ後で書く: {places}）",
            item["device"].as_str().unwrap_or("?"),
        );
    }
    for item in entry["overlapping_writes"].as_array().into_iter().flatten() {
        let _ = writeln!(
            out,
            "{indent}  重なる書込み: {}（{}）があるため、この条件だけでは決まらない",
            item["device"].as_str().unwrap_or("?"),
            item["writer"].as_str().unwrap_or("?"),
        );
    }
    let unsettled = entry["unsettled_reasons"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>();
    if !unsettled.is_empty() {
        let _ = writeln!(out, "{indent}  決まらない理由: {}", unsettled.join(", "));
    }
    for item in entry["unresolved"].as_array().into_iter().flatten() {
        let _ = writeln!(
            out,
            "{indent}  遡れない: {} ({})",
            item["text"].as_str().unwrap_or("?"),
            item["reason"].as_str().unwrap_or("?")
        );
    }
}

pub(crate) fn render_table(report: &Value) -> String {
    let mut out = String::new();
    for output in report["outputs"].as_array().into_iter().flatten() {
        print_entry(output, "", &mut out);
        for latch in output["latches"].as_array().into_iter().flatten() {
            out.push_str("  保持する中間信号:\n");
            print_entry(latch, "    ", &mut out);
        }
        for timer in output["timers"].as_array().into_iter().flatten() {
            out.push_str("  タイマ:\n");
            print_entry(timer, "    ", &mut out);
        }
        out.push('\n');
    }
    let incomplete = report["incomplete"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| {
            let kind = item["kind"].as_str().unwrap_or("?");
            match item["place"].as_str() {
                Some(place) if item["count"].as_u64().unwrap_or(1) > 1 => {
                    format!("{kind}({place} ×{})", item["count"])
                }
                Some(place) => format!("{kind}({place})"),
                None => kind.to_owned(),
            }
        })
        .collect::<Vec<_>>();
    if !incomplete.is_empty() {
        out.push_str(&format!("解析していない部分: {}\n", incomplete.join(", ")));
    }
    for item in report["hidden_writes"].as_array().into_iter().flatten() {
        out.push_str(&format!(
            "書く先を 1 つに決められない書込み: {} の範囲 {} 件 ({}) 最初: {}\n",
            item["area"].as_str().unwrap_or("全域"),
            item["count"],
            item["reason"].as_str().unwrap_or("?"),
            item["first"].as_str().unwrap_or("?"),
        ));
    }
    out
}

pub(crate) fn run(args: impl Iterator<Item = std::ffi::OsString>) -> Result<(), String> {
    let mut project = None;
    let mut tree = None;
    let mut json_path = None;
    let mut outputs = Vec::new();
    let mut args = args.map(|arg| arg.to_string_lossy().into_owned());
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--tree-from" => tree = Some(PathBuf::from(args.next().ok_or(USAGE)?)),
            "--json" => json_path = Some(PathBuf::from(args.next().ok_or(USAGE)?)),
            _ if project.is_none() => project = Some(PathBuf::from(arg)),
            _ => outputs.push(arg),
        }
    }
    let project = project.ok_or(USAGE)?;
    if outputs.is_empty() {
        return Err(USAGE.into());
    }
    let options = Options {
        tree_from: tree,
        ..Options::default()
    };
    let report = analyse(&project, &options, &outputs)?;
    print!("{}", render_table(&report));
    if let Some(path) = json_path {
        let text = serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?;
        std::fs::write(&path, text)
            .map_err(|error| format!("{} に書けません: {error}", path.display()))?;
    }
    Ok(())
}

fn analyse(project: &Path, options: &Options, outputs: &[String]) -> Result<Value, String> {
    let (_, ir) = gx3sim_reader::convert(project, options)?;
    report(&ir, outputs)
}

#[cfg(test)]
pub(crate) mod tests;
