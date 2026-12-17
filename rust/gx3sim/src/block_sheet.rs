//! `--block-sheets`: one page per block with what is needed to judge it: the
//! circuit as formulas, what its signals mean, which other circuits write
//! and read them, and what the other checks found there. It needs no names
//! or pairs to be known, so it works on a project nobody has read.
mod inline_st;
mod listing;

use crate::comment_check::{self, uses::Access, uses::Index, Comments};
use crate::unit_compare::{self, Labels};
use gx3sim_ir::{
    fbd::{FbdRow, MilEntry},
    Key, TrialIr,
};
use gx3sim_reader::{device_comments::device_comments, Options};
use listing::{Item, Line, Reader, Signal};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

const USAGE: &str =
    "gx3sim --block-sheets <標準GX3> --out <出力フォルダ> [--tree-from <圧縮GX3>] [--block <名前の一部>]";
/// Other circuits shown for one signal; the rest is counted.
const SHOWN: usize = 4;
/// Longest formula quoted from another circuit.
const QUOTED: usize = 160;

#[derive(Debug)]
struct Page {
    title: String,
    program: String,
    block: String,
    language: String,
    lines: Vec<Line>,
    /// Parts of the block whose body is not shown.
    unread: usize,
}

fn fbd_items(row: &FbdRow) -> Vec<Item<'_>> {
    row.entries
        .iter()
        .filter_map(|entry| match entry {
            MilEntry::Instruction(step) => Some(Item {
                place: step.position.to_string(),
                operation: &step.operation,
                written: "",
                contact: step.kind == "lct",
                logic: &step.logic_type,
                condition: &step.condition,
                operands: step.operands.iter().map(String::as_str).collect(),
                types: step.operand_types.iter().map(String::as_str).collect(),
                st: None,
            }),
            MilEntry::Annotation(note) => {
                let place = note.position.to_string();
                let st = row.binding.inline_actions.get(&place)?;
                Some(Item {
                    place,
                    operation: "",
                    written: "",
                    contact: false,
                    logic: "",
                    condition: "",
                    operands: Vec::new(),
                    types: Vec::new(),
                    st: Some(st),
                })
            }
        })
        .collect()
}

fn pages(ir: &TrialIr, names: &Labels) -> Vec<Page> {
    let reader = Reader::new(ir, names);
    let ladder = |key: &Key, own: &str| {
        let rows = ir.rows.iter().filter(|row| row.key == *key);
        rows.flat_map(|row| {
            let items: Vec<_> = row
                .instructions
                .iter()
                .map(|step| Item {
                    place: step.cell.clone(),
                    operation: &step.operation,
                    written: &step.ld_operation,
                    contact: step.ld_category == "ct"
                        && !matches!(step.operation.as_str(), "INV" | "ME"),
                    logic: &step.logic_type,
                    condition: &step.condition,
                    operands: step.operands.iter().map(|o| o.operand.as_str()).collect(),
                    types: step.operands.iter().map(|o| o.type_code.as_str()).collect(),
                    st: None,
                })
                .collect();
            reader.read(&items, own)
        })
        .collect::<Vec<_>>()
    };
    let fbd: BTreeMap<_, _> = ir
        .fbd
        .iter()
        .flat_map(|section| &section.sheets)
        .map(|sheet| (&sheet.key, sheet))
        .collect();
    let mut pages: Vec<Page> = Vec::new();
    let mut at = BTreeMap::new();
    for sheet in &ir.plan.sheets {
        let program = sheet.program_name.clone().unwrap_or_default();
        let block = sheet.block_name.clone().unwrap_or_default();
        let index = *at
            .entry((program.clone(), block.clone()))
            .or_insert_with(|| {
                pages.push(Page {
                    title: format!("{program}／{block}"),
                    program,
                    block,
                    language: sheet.language.clone(),
                    lines: Vec::new(),
                    unread: 0,
                });
                pages.len() - 1
            });
        let mut lines = ladder(&sheet.key, "");
        if let Some(sheet) = fbd.get(&sheet.key) {
            lines.extend(reader.read(&fbd_items(&sheet.row), ""));
        }
        if !matches!(sheet.language.as_str(), "LD" | "FBD") {
            pages[index].unread += 1;
        }
        pages[index].lines.extend(lines);
    }
    // Bodies, so that a call can be followed.
    let mut body = |kind: &str, name: &str, language: &str, lines: Vec<Line>| {
        pages.push(Page {
            title: format!("{kind} {name}"),
            program: kind.to_owned(),
            block: name.to_owned(),
            language: language.to_owned(),
            lines,
            unread: 0,
        });
    };
    for section in ir.fbd.iter() {
        let drawn = |rows: &[FbdRow], own: &str| {
            let rows = rows.iter();
            rows.flat_map(|row| reader.read(&fbd_items(row), own))
                .collect::<Vec<_>>()
        };
        let keyed = |rows: &[Key], own: &str| {
            let rows = rows.iter();
            rows.flat_map(|key| ladder(key, own)).collect::<Vec<_>>()
        };
        for (name, found) in &section.fb_bodies {
            body("FB", name, "FBD", drawn(&found.rows, &found.table));
        }
        for (name, found) in &section.ld_fbs {
            body("FB", name, "LD", keyed(&found.rows, &found.table));
        }
        for found in section.functions.values() {
            body("FUN", &found.name, "FBD", drawn(&found.rows, &found.table));
        }
        for found in section.ld_functions.values() {
            body("FUN", &found.name, "LD", keyed(&found.rows, &found.table));
        }
    }
    pages.retain(|page| !page.lines.is_empty() || page.unread > 0);
    pages
}

/// Page and line of every use of a signal.
#[derive(Default)]
struct Uses {
    writes: Vec<(usize, usize)>,
    reads: Vec<(usize, usize)>,
    /// Uses of one element of an array, where an index chosen while running
    /// decides whether it is this one.
    may_write: Vec<(usize, usize)>,
    may_read: Vec<(usize, usize)>,
}

/// One of the lists in `Uses`.
type Pick = fn(&Uses) -> &Vec<(usize, usize)>;

/// What one sheet is made from.
struct Book<'a> {
    pages: &'a [Page],
    uses: BTreeMap<Signal, Uses>,
    comments: &'a Comments,
    index: &'a Index,
    findings: BTreeMap<(String, String), Vec<String>>,
}

/// Every signal that an operand covers.
fn covered(signal: &Signal, count: u32) -> Vec<Signal> {
    match signal {
        Signal::Device(area, start, None) => (0..count.clamp(1, 1 << 12))
            .map(|step| Signal::Device(area.clone(), start + step, None))
            .collect(),
        other => vec![other.clone()],
    }
}

/// The signal with the last one that an operand covers: `D10〜D11`.
fn ranged(signal: &Signal, count: u32) -> String {
    let first = Book::spelled(signal);
    match covered(signal, count).pop().filter(|last| last != signal) {
        Some(last) => format!("{first}〜{}", Book::spelled(&last)),
        None => first,
    }
}

/// Uses of every device that an operand covers.
fn cross(pages: &[Page]) -> BTreeMap<Signal, Uses> {
    let mut uses = BTreeMap::<Signal, Uses>::new();
    for (page, sheet) in pages.iter().enumerate() {
        for (at, line) in sheet.lines.iter().enumerate() {
            for touch in &line.touches {
                for signal in covered(&touch.signal, touch.count) {
                    let found = uses.entry(signal).or_default();
                    let (writes, reads) = if touch.maybe {
                        (&mut found.may_write, &mut found.may_read)
                    } else {
                        (&mut found.writes, &mut found.reads)
                    };
                    if touch.access != Access::Read {
                        writes.push((page, at));
                    }
                    if touch.access != Access::Write {
                        reads.push((page, at));
                    }
                }
            }
        }
    }
    uses
}

/// What the checks found, as lines for the blocks they name.
fn findings(reports: &[Value]) -> BTreeMap<(String, String), Vec<String>> {
    let mut found = BTreeMap::<_, Vec<String>>::new();
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let list = |value: &Value| -> Vec<String> {
        let items = value.as_array().into_iter().flatten();
        items.map(text).collect()
    };
    for item in reports
        .iter()
        .flat_map(|report| report["findings"].as_array().into_iter().flatten())
    {
        let category = text(&item["category"]);
        if let Some(places) = item["places"].as_array() {
            let devices = list(&item["devices"]).join(" ⇔ ");
            let comments = one_line(&list(&item["comments"]).join("」 ⇔ 「"));
            let mut line = format!("{}: {devices}", comment_check::title(&category));
            if !comments.is_empty() {
                let _ = write!(line, "「{comments}」");
            }
            let blocks: BTreeSet<_> = places
                .iter()
                .map(|place| (text(&place["program"]), text(&place["block"])))
                .collect();
            for block in blocks {
                found.entry(block).or_default().push(line.clone());
            }
            continue;
        }
        let side = |name: &str| {
            let steps = item[name]["steps"].as_array().into_iter().flatten();
            let steps: Vec<_> = steps
                .take(3)
                .map(|step| format!("`{}`", text(&step["text"])))
                .collect();
            let block = (text(&item[name]["program"]), text(&item[name]["block"]));
            (block, steps.join("、"))
        };
        let (one, two) = (side("one"), side("two"));
        let line = format!(
            "号機の比較: {}（{}／{} {} ⇔ {}／{} {}）",
            text(&item["message"]),
            one.0 .0,
            one.0 .1,
            one.1,
            two.0 .0,
            two.0 .1,
            two.1
        );
        for block in [one.0, two.0] {
            found.entry(block).or_default().push(line.clone());
        }
    }
    found
}

/// A comment as one line: it may hold line breaks.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn short(text: &str) -> String {
    let mut cut: String = text.chars().take(QUOTED).collect();
    if cut.len() < text.len() {
        cut.push('…');
    }
    // A table cell ends at a bar.
    cut.replace('|', "\\|")
}

/// A line as another sheet quotes it, with the branch of an ST around it.
fn quoted(line: &Line) -> String {
    let text = line.text.trim_start();
    match line.within.as_str() {
        "" => text.to_owned(),
        within => format!("{text}  ⟵ {within}"),
    }
}

impl Book<'_> {
    fn spelled(signal: &Signal) -> String {
        match signal {
            Signal::Device(area, number, bit) => {
                let name = comment_check::name(area, *number);
                bit.map_or(name.clone(), |bit| format!("{name}.{bit:X}"))
            }
            Signal::Label(name) | Signal::Local(_, name) => name.clone(),
        }
    }

    fn comment(&self, signal: &Signal) -> String {
        match signal {
            Signal::Device(area, number, bit) => {
                let text = self.comments.of(area, *number, *bit);
                one_line(text.unwrap_or("（コメントなし）")).replace('|', "\\|")
            }
            Signal::Label(_) | Signal::Local(..) => "（ラベル）".into(),
        }
    }

    /// Uses of the signal, and for a bit or a word also of the other form. A
    /// member of a structure is also used with the whole, and the reverse.
    fn found(&self, signal: &Signal, writes: bool) -> BTreeSet<(usize, usize)> {
        self.listed(signal, if writes { |u| &u.writes } else { |u| &u.reads })
    }

    /// Uses that may be of the signal, depending on an index.
    fn perhaps(&self, signal: &Signal, writes: bool) -> BTreeSet<(usize, usize)> {
        self.listed(
            signal,
            if writes {
                |u| &u.may_write
            } else {
                |u| &u.may_read
            },
        )
    }

    fn listed(&self, signal: &Signal, list: Pick) -> BTreeSet<(usize, usize)> {
        let pick = |uses: &Uses| list(uses).clone();
        let mut all: BTreeSet<_> = self
            .uses
            .get(signal)
            .map(pick)
            .into_iter()
            .flatten()
            .collect();
        if let Signal::Device(area, number, bit) = signal {
            if bit.is_some() {
                let word = Signal::Device(area.clone(), *number, None);
                all.extend(self.uses.get(&word).map(pick).into_iter().flatten());
            } else {
                let bits = Signal::Device(area.clone(), *number, Some(0))
                    ..=Signal::Device(area.clone(), *number, Some(15));
                all.extend(self.uses.range(bits).flat_map(|(_, uses)| pick(uses)));
            }
        }
        if let Signal::Label(name) | Signal::Local(_, name) = signal {
            let sibling = |name: String| match signal {
                Signal::Local(table, _) => Signal::Local(table.clone(), name),
                _ => Signal::Label(name),
            };
            for (at, _) in name.match_indices(['.', '[']) {
                let whole = sibling(name[..at].to_owned());
                all.extend(self.uses.get(&whole).map(pick).into_iter().flatten());
            }
            for mark in ['.', '['] {
                let inner = format!("{name}{mark}");
                let members =
                    self.uses
                        .range(sibling(inner.clone())..)
                        .take_while(|(key, _)| match (key, signal) {
                            (Signal::Label(key), Signal::Label(_)) => key.starts_with(&inner),
                            (Signal::Local(of, key), Signal::Local(table, _)) => {
                                of == table && key.starts_with(&inner)
                            }
                            _ => false,
                        });
                all.extend(members.flat_map(|(_, uses)| pick(uses)));
            }
        }
        all
    }

    /// The other circuits of a signal, each with its formula. `count` is how
    /// many devices this circuit uses from there.
    fn others(&self, page: usize, signal: &Signal, count: u32, writes: bool) -> String {
        let maybe: BTreeSet<_> = covered(signal, count)
            .iter()
            .flat_map(|signal| self.perhaps(signal, writes))
            .collect();
        let sure = self.sure(page, signal, count, writes, !maybe.is_empty());
        if maybe.is_empty() {
            return sure;
        }
        let can = if writes { "書く" } else { "読む" };
        let places = self.places(page, &maybe).join("<br>");
        format!("{sure}<br>添字しだいで{can}可能性: {places}")
    }

    /// The places of uses, the ones of other circuits with their formula.
    fn places(&self, page: usize, all: &BTreeSet<(usize, usize)>) -> Vec<String> {
        let mut parts = Vec::new();
        let own: Vec<_> = all.iter().filter(|(p, _)| *p == page).collect();
        if !own.is_empty() {
            let lines: Vec<_> = own.iter().map(|(_, l)| (l + 1).to_string()).collect();
            parts.push(format!("この回路の {} 行", lines.join("・")));
        }
        let other: Vec<_> = all.iter().filter(|(p, _)| *p != page).collect();
        for (p, l) in other.iter().take(SHOWN) {
            let (there, line) = (&self.pages[*p], &self.pages[*p].lines[*l]);
            parts.push(format!(
                "{} {} 行 `{}`",
                there.title,
                l + 1,
                short(&quoted(line))
            ));
        }
        if other.len() > SHOWN {
            parts.push(format!("ほか {} か所", other.len() - SHOWN));
        }
        parts
    }

    /// The uses that do not depend on an index, or that there is none.
    /// `maybe` says that others may be uses too.
    fn sure(&self, page: usize, signal: &Signal, count: u32, writes: bool, maybe: bool) -> String {
        let mut all = BTreeSet::new();
        let mut lone = Vec::new();
        let covered = covered(signal, count);
        for signal in &covered {
            let found = self.found(signal, writes);
            if found.is_empty() {
                lone.push(signal);
            }
            all.extend(found);
        }
        let mut parts = self.places(page, &all);
        if !parts.is_empty() {
            // Part of the range has a writer; do not hide that the rest has none.
            let lone: Vec<_> = lone
                .into_iter()
                .filter(|signal| writes && self.unwritten(signal))
                .map(Self::spelled)
                .collect();
            if let Some(first) = lone.first() {
                let rest = match lone.len() {
                    1 => String::new(),
                    count => format!(" など {count} 個"),
                };
                parts.push(format!("{first}{rest}は書く回路なし"));
            }
            return parts.join("<br>");
        }
        if maybe {
            let can = if writes { "書込み" } else { "読出し" };
            return format!("**確かな{can}なし**");
        }
        if !writes {
            return "**どの回路も読まない**".into();
        }
        let Signal::Device(area, number, _) = signal else {
            return "**同じ名前で書く回路なし**（割り付けた番地から来る可能性）".into();
        };
        if matches!(area.as_str(), "SM" | "SD" | "SB" | "SW") {
            return "（システムが書く）".into();
        }
        let hidden = covered.iter().any(|signal| match signal {
            Signal::Device(area, number, bit) => self.index.written(area, *number, *bit),
            _ => false,
        });
        match (hidden, self.index.doubt(area, *number)) {
            (true, _) => "ST・FB の本体などに出てくる（書くかは未確認）".into(),
            (_, Some(_)) => "直接は無い。近くへのインデックス付き・長さ不明の書込みあり".into(),
            _ if comment_check::outside(area) => {
                "**書く回路なし**（入力・リンクなので外部が書く可能性）".into()
            }
            _ => "**書く回路なし**（画面などの外部が書くか、抜け）".into(),
        }
    }

    /// Nothing in the project is known to write the device.
    fn unwritten(&self, signal: &Signal) -> bool {
        let Signal::Device(area, number, bit) = signal else {
            return false;
        };
        !matches!(area.as_str(), "SM" | "SD" | "SB" | "SW")
            && !comment_check::outside(area)
            && !self.index.written(area, *number, *bit)
            && self.index.doubt(area, *number).is_none()
    }

    fn render(&self, page: usize) -> String {
        let sheet = &self.pages[page];
        let mut out = format!("# {}（{}）\n\n", sheet.title, sheet.language);
        let calls: BTreeSet<_> = sheet.lines.iter().flat_map(|line| &line.calls).collect();
        if !calls.is_empty() {
            let calls: Vec<_> = calls.iter().map(|call| call.as_str()).collect();
            let _ = writeln!(out, "呼び出すファンクション・FB: {}\n", calls.join("、"));
        }
        if sheet.unread > 0 {
            out += "注意: ST・SFC のブロックの本文は載せていません。\n\n";
        }
        let key = (sheet.program.clone(), sheet.block.clone());
        if let Some(found) = self.findings.get(&key) {
            out += "## 機械的に見つけた候補（誤りとは限らない）\n\n";
            for line in found {
                let _ = writeln!(out, "- {line}");
            }
            out.push('\n');
        }
        out += "## 回路\n\n`⟵` の右は実行する条件、`tN` は途中の値。書いていない条件は常時 ON。\n\n```\n";
        for (at, line) in sheet.lines.iter().enumerate() {
            let _ = writeln!(out, "{:>3}: {}", at + 1, line.text);
        }
        out += "```\n";
        // Signals with the most devices that one operand covers from there.
        let (mut reads, mut writes) = (BTreeMap::new(), BTreeMap::new());
        let widen = |signals: &mut BTreeMap<_, u32>, touch: &'_ _| {
            let touch: &listing::Touch = touch;
            let count = signals.entry(touch.signal.clone()).or_default();
            *count = touch.count.max(*count);
        };
        let mut labels = BTreeMap::new();
        // Signals that the circuit uses whatever an index says.
        let mut plain = BTreeSet::new();
        for touch in sheet.lines.iter().flat_map(|line| &line.touches) {
            if !touch.maybe {
                plain.extend((touch.access != Access::Write).then_some((false, &touch.signal)));
                plain.extend((touch.access != Access::Read).then_some((true, &touch.signal)));
            }
            if let Some(label) = &touch.label {
                labels.insert(&touch.signal, label);
            }
            if touch.access != Access::Read {
                widen(&mut writes, touch);
            }
            if touch.access != Access::Write {
                widen(&mut reads, touch);
            }
        }
        // Variables stay out of the tables unless one side is missing. What a
        // body reads can come from its caller.
        let called = matches!(sheet.program.as_str(), "FB" | "FUN");
        for (signals, writes, note, perhaps) in [
            (
                &mut reads,
                true,
                "読むが、書く所の無い変数（初期値のまま。ST のブロックと FB の中は見ていない）",
                "読むが、確かな書込みの無い変数（添字しだいで書く可能性あり）",
            ),
            (
                &mut writes,
                false,
                "書くが、読む所の無い変数",
                "書くが、確かな読出しの無い変数（添字しだいで読む可能性あり）",
            ),
        ] {
            let local = |(signal, _): &(Signal, u32)| matches!(signal, Signal::Local(..));
            let (variables, kept): (BTreeMap<_, _>, BTreeMap<_, _>) =
                std::mem::take(signals).into_iter().partition(local);
            *signals = kept;
            let (mut lone, mut unsure) = (Vec::new(), Vec::new());
            for signal in variables.keys() {
                if called || !self.found(signal, writes).is_empty() {
                    continue;
                }
                let maybe = self.perhaps(signal, writes);
                if maybe.is_empty() {
                    lone.push(Self::spelled(signal));
                } else {
                    let places = self.places(page, &maybe).join("、");
                    unsure.push(format!("{}（{places}）", Self::spelled(signal)));
                }
            }
            for (note, names) in [(note, lone), (perhaps, unsure)] {
                if !names.is_empty() {
                    let _ = writeln!(out, "\n{note}: {}", names.join("、"));
                }
            }
        }
        for (title, heading, signals, other) in [
            ("読む信号", "書く所", &reads, true),
            ("書く信号", "読む所", &writes, false),
        ] {
            if signals.is_empty() {
                continue;
            }
            let _ = write!(
                out,
                "\n## {title}\n\n| 信号 | コメント | {heading} |\n| --- | --- | --- |\n"
            );
            for (signal, count) in signals {
                let label = labels.get(signal);
                let _ = writeln!(
                    out,
                    "| {}{}{} | {} | {} |",
                    ranged(signal, *count),
                    if plain.contains(&(!other, signal)) {
                        ""
                    } else {
                        "（添字しだい）"
                    },
                    label.map_or(String::new(), |label| format!("（{label}）")),
                    self.comment(signal),
                    self.others(page, signal, *count, other)
                );
            }
        }
        out
    }
}

/// A file name that every system takes.
fn file_name(at: usize, title: &str) -> String {
    let safe = |ch: char| {
        if ch.is_alphanumeric() || ch == '_' || ch == '-' {
            ch
        } else {
            '_'
        }
    };
    let title: String = title.chars().map(safe).take(60).collect();
    format!("{:03}_{title}.md", at + 1)
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    std::fs::write(path, text).map_err(|error| format!("{} に書けません: {error}", path.display()))
}

/// Sheets of another project or version must not be read as part of this one.
fn empty(out: &Path) -> Result<(), String> {
    match std::fs::read_dir(out).map(Iterator::count) {
        Ok(0) => Ok(()),
        Ok(_) => Err(format!(
            "{} は空ではありません。前の調査票が混ざらないように、空のフォルダか、まだ無いフォルダを指定してください",
            out.display()
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("{} を開けません: {error}", out.display())),
    }
}

pub(crate) fn run(args: impl Iterator<Item = std::ffi::OsString>) -> Result<(), String> {
    let (mut project, mut tree, mut out, mut only) = (None, None, None, None);
    let mut args = args;
    while let Some(arg) = args.next() {
        let target = match arg.to_str() {
            Some("--tree-from") => &mut tree,
            Some("--out") => &mut out,
            Some("--block") => &mut only,
            Some(option) if option.starts_with("--") => return Err(USAGE.into()),
            _ if project.is_none() => {
                project = Some(PathBuf::from(arg));
                continue;
            }
            _ => return Err(USAGE.into()),
        };
        if target
            .replace(PathBuf::from(args.next().ok_or(USAGE)?))
            .is_some()
        {
            return Err(USAGE.into());
        }
    }
    let (project, out) = (project.ok_or(USAGE)?, out.ok_or(USAGE)?);
    empty(&out)?;
    let only = only.map(|name| name.to_string_lossy().into_owned());
    let options = Options {
        tree_from: tree,
        ..Options::default()
    };
    let (raw, ir) = gx3sim_reader::convert(&project, &options)?;
    let names = gx3sim_reader::symbol_names(&project)?;
    let saved = device_comments(&project)?;
    let mut reports = vec![unit_compare::findings(&ir, &names)?];
    reports.push(comment_check::check(
        &ir,
        &raw,
        Comments(saved.clone()),
        &names,
    ));
    let comments = Comments(saved);
    let pages = pages(&ir, &names);
    let book = Book {
        pages: &pages,
        uses: cross(&pages),
        comments: &comments,
        index: &Index::build(&ir, &raw, &names),
        findings: findings(&reports),
    };
    std::fs::create_dir_all(&out)
        .map_err(|error| format!("{} を作れません: {error}", out.display()))?;
    let mut contents = String::from(
        "# ブロックの調査票\n\n| ブロック | 言語 | 行 | 候補 |\n| --- | --- | --- | --- |\n",
    );
    let mut count = 0;
    for (at, page) in pages.iter().enumerate() {
        if only
            .as_ref()
            .is_some_and(|name| !page.title.contains(name.as_str()))
        {
            continue;
        }
        let file = file_name(at, &page.title);
        write(&out.join(&file), &book.render(at))?;
        let found = book
            .findings
            .get(&(page.program.clone(), page.block.clone()));
        let _ = writeln!(
            contents,
            "| [{}]({file}) | {} | {} | {} |",
            page.title,
            page.language,
            page.lines.len(),
            found.map_or(0, Vec::len)
        );
        count += 1;
    }
    if count == 0 {
        return Err("当てはまるブロックがありません".into());
    }
    write(&out.join("index.md"), &contents)?;
    println!("調査票 {count} 枚を {} に書きました", out.display());
    Ok(())
}

#[cfg(test)]
mod tests;
