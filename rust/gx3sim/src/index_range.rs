//! Lists the arrays that a circuit can index outside their range.
//!
//! A value from a screen, another station or an input unit can be anything
//! its type allows. It is followed through moves, arithmetic, `LIMIT`,
//! comparisons, `IF` and `FOR` to the index of an array. An index is listed
//! when it can leave the array, with the signals that let it.
mod steps;
mod text;
mod value;
mod world;

use crate::comment_check::{name, Comments};
use crate::unit_compare::{operand_text, Labels};
use gx3sim_ir::{fbd::FbdRow, st::StBody, Key, Row, TrialIr};
use gx3sim_reader::{device_comments::device_comments, Options};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use value::{Cell, Origin, Range};
use world::{Hit, Spot, World};

const USAGE: &str =
    "gx3sim --check-index-range <標準GX3> [--tree-from <圧縮GX3>] [--json <出力.json>]";

/// Places of one signal in the printed list. The JSON has them all.
const SHOWN: usize = 3;

const CATEGORIES: [(&str, &str); 3] = [
    (
        "outside_value",
        "外から来る値が、配列の範囲に制限されずに添字に届く",
    ),
    (
        "computed_value",
        "回路の中の値だけで、配列の範囲を出ることがある",
    ),
    (
        "untracked_value",
        "追えない値が添字に届く（範囲を出るかは分からない）",
    ),
];

fn pou_name(pou: &str, names: &Labels) -> String {
    let known = names.get(&format!("_pouid/{pou}"));
    known.map_or_else(|| pou.to_owned(), |known| known.name.clone())
}

/// The bodies that are read, with the names to show for them.
struct Program<'a> {
    ir: &'a TrialIr,
    sites: BTreeMap<&'a Key, (String, String)>,
    st: Vec<((String, String), StBody)>,
    /// Bodies that could not be read.
    unread: BTreeSet<String>,
}

impl<'a> Program<'a> {
    fn new(ir: &'a TrialIr, names: &Labels) -> Self {
        let mut sites = BTreeMap::new();
        let (mut st, mut unread) = (Vec::new(), BTreeSet::new());
        for sheet in &ir.plan.sheets {
            let program = sheet.program_name.clone().unwrap_or_default();
            let block = sheet.block_name.clone().unwrap_or_default();
            sites.insert(&sheet.key, (program, block));
        }
        let mut keep = |site: (String, String), body: Result<Option<StBody>, String>| match body {
            Ok(Some(body)) => st.push((site, body)),
            Ok(None) => {}
            Err(_) => {
                unread.insert(format!("{} {}", site.0, site.1));
            }
        };
        if let Some(fbd) = &ir.fbd {
            for (name, body) in &fbd.ld_fbs {
                for key in &body.rows {
                    sites.insert(key, ("FB".into(), name.clone()));
                }
            }
            for body in fbd.ld_functions.values() {
                for key in &body.rows {
                    sites.insert(key, ("FUN".into(), body.name.clone()));
                }
            }
            for name in fbd.st.fb_bodies.keys() {
                keep(("FB".into(), name.clone()), fbd.st.fb_body(name));
            }
            for pou in fbd.st.function_bodies.keys() {
                let site = ("FUN".into(), pou_name(pou, names));
                keep(site, fbd.st.function_body(pou));
            }
            for pou in fbd.st.functions.keys() {
                // A function that an FBD calls too is in both lists.
                if !fbd.st.function_bodies.contains_key(pou) {
                    let site = ("FUN".into(), pou_name(pou, names));
                    keep(site, fbd.st.expression_function(pou).map(Some));
                }
            }
            for sheet in &fbd.sheets {
                let site = sites.get(&sheet.key).cloned().unwrap_or_default();
                for action in sheet.row.binding.inline_actions.values() {
                    keep(site.clone(), action.decode_body().map(Some));
                }
            }
            for name in fbd.st.fb_reasons.keys() {
                unread.insert(format!("FB {name}"));
            }
            for pou in fbd.st.function_reasons.keys() {
                let name = pou_name(pou, names);
                unread.insert(format!("FUN {name}"));
            }
        }
        for sheet in ir.st.iter().flatten().filter(|sheet| sheet.body.is_none()) {
            let (program, block) = sites.get(&sheet.key).cloned().unwrap_or_default();
            unread.insert(format!("{program}／{block}"));
        }
        for row in ir.rows.iter().filter(|row| row.stop.is_some()) {
            let (program, block) = sites.get(&row.key).cloned().unwrap_or_default();
            unread.insert(format!("{program}／{block}"));
        }
        Self {
            ir,
            sites,
            st,
            unread,
        }
    }

    fn world(&self) -> World<'a> {
        let mut world = World::new(self.ir);
        for (_, body) in &self.st {
            world.bodies.insert(body.table.clone());
        }
        let Some(fbd) = &self.ir.fbd else {
            return world;
        };
        world
            .bodies
            .extend(fbd.fb_bodies.values().map(|body| body.table.clone()));
        world
            .bodies
            .extend(fbd.functions.values().map(|body| body.table.clone()));
        world
            .bodies
            .extend(fbd.ld_fbs.values().map(|body| body.table.clone()));
        world
            .bodies
            .extend(fbd.ld_functions.values().map(|body| body.table.clone()));
        let rows = fbd.sheets.iter().map(|sheet| &sheet.row);
        let rows = rows.chain(fbd.fb_bodies.values().flat_map(|body| &body.rows));
        for row in rows.chain(fbd.functions.values().flat_map(|body| &body.rows)) {
            for frame in row.binding.functions.iter().filter(|f| f.model.is_some()) {
                world.shared.insert(frame.table.clone());
            }
        }
        world
    }

    /// Every circuit that is read, in the order of the project.
    fn units(&self) -> Vec<((String, String), Unit<'_>)> {
        let mut units = Vec::new();
        let at = |key: &Key| self.sites.get(key).cloned().unwrap_or_default();
        for row in &self.ir.rows {
            units.push((at(&row.key), Unit::Ladder(row)));
        }
        if let Some(fbd) = &self.ir.fbd {
            for sheet in &fbd.sheets {
                units.push((at(&sheet.key), Unit::Diagram(&sheet.row)));
            }
            for (name, body) in &fbd.fb_bodies {
                let rows = body.rows.iter();
                units.extend(rows.map(|row| (("FB".into(), name.clone()), Unit::Diagram(row))));
            }
            for body in fbd.functions.values() {
                let site = ("FUN".to_owned(), body.name.clone());
                let rows = body.rows.iter();
                units.extend(rows.map(|row| (site.clone(), Unit::Diagram(row))));
            }
        }
        for sheet in self.ir.st.iter().flatten() {
            if let Some(body) = &sheet.body {
                units.push((at(&sheet.key), Unit::Text(body)));
            }
        }
        units.extend(
            self.st
                .iter()
                .map(|(site, body)| (site.clone(), Unit::Text(body))),
        );
        units
    }

    /// Follows the circuits that reach an index until no value moves.
    fn settle(&self, world: &mut World) {
        let units = self.units();
        let run = |world: &mut World, at: usize| {
            let ((program, block), unit) = &units[at];
            world.spot = Spot {
                program: program.clone(),
                block: block.clone(),
                place: String::new(),
            };
            world.reads.clear();
            match unit {
                Unit::Ladder(row) => steps::ladder(world, row),
                Unit::Diagram(row) => steps::diagram(world, row),
                Unit::Text(body) => text::body(world, body),
            }
        };
        let mut readers: BTreeMap<Cell, BTreeSet<usize>> = BTreeMap::new();
        let mut writers: BTreeMap<Cell, BTreeSet<usize>> = BTreeMap::new();
        let (mut reads, mut open) = (Vec::new(), Vec::new());
        for at in 0..units.len() {
            (world.writes, world.indexed) = (BTreeSet::new(), false);
            run(world, at);
            for cell in &world.reads {
                readers.entry(cell.clone()).or_default().insert(at);
            }
            for cell in std::mem::take(&mut world.writes) {
                writers.entry(cell).or_default().insert(at);
            }
            reads.push(world.reads.clone());
            if world.indexed {
                open.push(at);
            }
        }
        // Only these can change what an index is. Returns the new ones.
        let (mut wanted, mut cells) = (BTreeSet::new(), BTreeSet::new());
        let want = |mut open: Vec<usize>,
                    reads: &[BTreeSet<Cell>],
                    wanted: &mut BTreeSet<usize>,
                    cells: &mut BTreeSet<Cell>| {
            let mut fresh = BTreeSet::new();
            while let Some(at) = open.pop() {
                if wanted.insert(at) {
                    fresh.insert(at);
                    open.extend(sources(&reads[at], cells, &writers));
                }
            }
            fresh
        };
        world.learning = false;
        world.moved.clear();
        let mut queue = want(open, &reads, &mut wanted, &mut cells);
        while !queue.is_empty() {
            while let Some(at) = queue.pop_first() {
                run(world, at);
                // Some reads only happen once other values are known.
                let late: BTreeSet<Cell> = world.reads.difference(&reads[at]).cloned().collect();
                if !late.is_empty() {
                    for cell in &late {
                        readers.entry(cell.clone()).or_default().insert(at);
                    }
                    let open = sources(&late, &mut cells, &writers);
                    queue.extend(want(open, &reads, &mut wanted, &mut cells));
                    reads[at].extend(late);
                }
                for cell in std::mem::take(&mut world.moved) {
                    let again = readers.get(&cell).into_iter().flatten();
                    queue.extend(again.filter(|at| wanted.contains(at)));
                }
            }
            world.start_the_rest(&cells);
            for cell in std::mem::take(&mut world.moved) {
                let again = readers.get(&cell).into_iter().flatten();
                queue.extend(again.filter(|at| wanted.contains(at)));
            }
        }
        world.reporting = true;
        for at in wanted {
            run(world, at);
        }
    }
}

/// The circuits that write the cells which are new in `cells`.
fn sources(
    read: &BTreeSet<Cell>,
    cells: &mut BTreeSet<Cell>,
    writers: &BTreeMap<Cell, BTreeSet<usize>>,
) -> Vec<usize> {
    let fresh = read.iter().filter(|cell| cells.insert((*cell).clone()));
    fresh
        .filter_map(|cell| writers.get(cell))
        .flatten()
        .copied()
        .collect()
}

/// A part of a project that runs from its start to its end.
enum Unit<'a> {
    Ladder(&'a Row),
    Diagram(&'a FbdRow),
    Text(&'a StBody),
}

/// The side of a type without a limit is left out of the JSON.
fn end(value: f64) -> Value {
    #[allow(clippy::cast_possible_truncation)]
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9e15 {
        json!(value as i64)
    } else if value.is_finite() {
        json!(value)
    } else {
        Value::Null
    }
}

struct Report<'a> {
    names: &'a Labels,
    comments: &'a Comments,
    readers: BTreeMap<Cell, BTreeSet<Spot>>,
}

impl Report<'_> {
    fn spelled(&self, cell: &Cell) -> (String, Option<&str>) {
        match cell {
            Cell::Device(area, start, _) => {
                (name(area, *start), self.comments.of(area, *start, None))
            }
            Cell::Label(label) => (operand_text(label, self.names), None),
        }
    }

    /// A variable of one body cannot be written from outside.
    fn local(&self, cell: &Cell) -> bool {
        let Cell::Label(label) = cell else {
            return false;
        };
        let Some(at) = label.find("_lid/") else {
            return false;
        };
        let end = label[at..].find(['}', ':', ']', ',']);
        let id = &label[at..end.map_or(label.len(), |end| at + end)];
        self.names.get(id).is_none_or(|found| found.local)
    }

    fn source(&self, origin: &Origin) -> Value {
        let (kind, cell) = match origin {
            Origin::Outside(cell) if self.local(cell) => ("no_writer", cell),
            Origin::Outside(cell) => ("outside", cell),
            Origin::Untracked(cell) => ("untracked", cell),
            Origin::Growing(cell) => ("growing", cell),
            Origin::Result(name) => return json!({"kind": "result", "name": name}),
        };
        let (name, comment) = self.spelled(cell);
        let mut found = json!({"kind": kind, "name": name});
        if let Some(comment) = comment {
            found["comment"] = json!(comment);
        }
        if let Some(spots) = self.readers.get(cell) {
            found["read_at"] = spots.iter().map(spot).collect();
        }
        found
    }

    fn finding(&self, hit: &Hit) -> Value {
        let Range {
            lo, hi, low, high, ..
        } = &hit.range;
        #[allow(clippy::cast_precision_loss)]
        let (below, above) = (
            *lo < hit.first as f64,
            *hi > (hit.first + hit.count - 1) as f64,
        );
        let mut blamed = BTreeSet::new();
        if below {
            blamed.extend(low);
        }
        if above {
            blamed.extend(high);
        }
        let (causes, blamed) = (blamed.len(), blamed);
        let sources: Vec<Value> = blamed
            .into_iter()
            .map(|origin| self.source(origin))
            .collect();
        let category = if sources.iter().any(|source| source["kind"] == "outside") {
            "outside_value"
        } else if sources.is_empty() {
            "computed_value"
        } else {
            "untracked_value"
        };
        json!({
            "category": category,
            "at": spot(&hit.spot),
            "array": operand_text(&hit.array, self.names),
            "axis": hit.axis,
            "bounds": [hit.first, hit.first + hit.count - 1],
            "index": [end(*lo), end(*hi)],
            "below": below,
            "above": above,
            "sources": sources,
            "more_sources": causes >= value::BLAMED,
        })
    }
}

fn spot(spot: &Spot) -> Value {
    json!({"program": spot.program, "block": spot.block, "place": spot.place})
}

pub(crate) fn check(ir: &TrialIr, names: &Labels, comments: &Comments) -> Value {
    let program = Program::new(ir, names);
    let mut world = program.world();
    program.settle(&mut world);
    let report = Report {
        names,
        comments,
        readers: std::mem::take(&mut world.readers),
    };
    let mut findings: Vec<Value> = world.hits.iter().map(|hit| report.finding(hit)).collect();
    let rank = |finding: &Value| {
        CATEGORIES
            .iter()
            .position(|(category, _)| finding["category"] == *category)
    };
    findings.sort_by_key(rank);
    let unknown = world.unknown.difference(&world.checked);
    let unknown: Vec<Value> = unknown
        .map(|(place, array)| {
            let array = array
                .rsplit_once('#')
                .map_or(array.as_str(), |(array, _)| array);
            json!({"at": spot(place), "array": operand_text(array, names)})
        })
        .collect();
    let mut unread = program.unread;
    if ir.sfc.is_some() {
        unread.insert("SFC".into());
    }
    for (_, reason) in &ir.plan.not_run {
        unread.insert(format!("実行しないブロック（{reason}）"));
    }
    json!({
        "findings": findings,
        "checked": world.checked.len(),
        "unknown": unknown,
        "unread": unread,
    })
}

fn where_text(at: &Value) -> String {
    let text = |key: &str| at[key].as_str().unwrap_or_default().to_owned();
    let (program, block, place) = (text("program"), text("block"), text("place"));
    let gap = if matches!(program.as_str(), "FB" | "FUN") {
        " "
    } else {
        "／"
    };
    format!("{program}{gap}{block} {place}")
}

fn source_text(source: &Value) -> String {
    let name = source["name"].as_str().unwrap_or_default();
    let mut text = match source["kind"].as_str() {
        Some("outside") => format!("{name}（書く回路なし。画面・他局・入力ユニットなど）"),
        Some("no_writer") => format!("{name}（書く所の見つからない変数）"),
        Some("untracked") => format!("{name}（まとめ転送など、追えない書込みがある）"),
        Some("growing") => format!("{name}（足し引きを繰り返す値）"),
        _ => format!("{name} の結果（追えない）"),
    };
    if let Some(comment) = source["comment"].as_str() {
        text += &format!("「{}」", comment.replace(['\r', '\n'], " "));
    }
    let spots = source["read_at"].as_array().map_or(&[][..], Vec::as_slice);
    if !spots.is_empty() {
        let shown: Vec<_> = spots.iter().take(SHOWN).map(where_text).collect();
        text += &format!(" ← {}", shown.join("、"));
        if spots.len() > SHOWN {
            text += &format!(" ほか {} か所", spots.len() - SHOWN);
        }
    }
    text
}

fn finding_text(finding: &Value) -> String {
    let side = |at: usize, open: &str| match &finding["index"][at] {
        Value::Null => open.to_owned(),
        number => number.to_string(),
    };
    format!(
        "  {}: {}[{}〜{}] の添字が {}〜{} になりうる\n",
        where_text(&finding["at"]),
        finding["array"].as_str().unwrap_or_default(),
        finding["bounds"][0],
        finding["bounds"][1],
        side(0, "下限なし"),
        side(1, "上限なし"),
    )
}

fn render(report: &Value) -> String {
    let empty = Vec::new();
    let list = |value: &'_ Value| value.as_array().cloned().unwrap_or_default();
    let findings = report["findings"].as_array().unwrap_or(&empty);
    let mut out = format!(
        "変数の添字 {} か所を調べ、範囲を出ることがある所を {} 件見つけました（誤りとは限りません）\n",
        report["checked"],
        findings.len()
    );
    for (category, title) in CATEGORIES {
        let found = findings
            .iter()
            .filter(|finding| finding["category"] == category);
        let found: Vec<_> = found.collect();
        if found.is_empty() {
            continue;
        }
        out += &format!("\n■ {title}: {} 件\n", found.len());
        // Findings with the same causes stand together.
        let mut groups: Vec<(&Value, Vec<&Value>)> = Vec::new();
        for finding in found {
            let causes = &finding["sources"];
            match groups.iter_mut().find(|(known, _)| *known == causes) {
                Some((_, group)) => group.push(finding),
                None => groups.push((causes, vec![finding])),
            }
        }
        for (causes, group) in groups {
            for finding in group {
                out += &finding_text(finding);
            }
            for source in list(causes) {
                out += &format!("      {}\n", source_text(&source));
            }
        }
    }
    let unknown = list(&report["unknown"]);
    if !unknown.is_empty() {
        out += &format!(
            "\n配列の範囲か添字の値が分からず、調べられなかった所: {} 件\n",
            unknown.len()
        );
        for place in &unknown {
            let array = place["array"].as_str().unwrap_or_default();
            out += &format!("  {}: {array}\n", where_text(&place["at"]));
        }
    }
    let unread = list(&report["unread"]);
    if !unread.is_empty() {
        let names: Vec<_> = unread.iter().filter_map(Value::as_str).collect();
        out += &format!(
            "\n読めなかった回路（結果に含まない）: {}\n",
            names.join("、")
        );
    }
    out
}

pub(crate) fn run(args: impl Iterator<Item = std::ffi::OsString>) -> Result<(), String> {
    let (mut project, mut tree, mut json_path) = (None, None, None);
    let mut args = args;
    while let Some(arg) = args.next() {
        let target = match arg.to_str() {
            Some("--tree-from") => &mut tree,
            Some("--json") => &mut json_path,
            Some(option) if option.starts_with("--") => return Err(USAGE.into()),
            _ if project.is_none() => {
                project = Some(PathBuf::from(arg));
                continue;
            }
            _ => return Err(USAGE.into()),
        };
        let value = PathBuf::from(args.next().ok_or(USAGE)?);
        if target.replace(value).is_some() {
            return Err(USAGE.into());
        }
    }
    let project = project.ok_or(USAGE)?;
    let options = Options {
        tree_from: tree,
        ..Options::default()
    };
    let comments = Comments(device_comments(&project)?);
    let (_, ir) = gx3sim_reader::convert(&project, &options)?;
    let names = gx3sim_reader::symbol_names(&project)?;
    let report = check(&ir, &names, &comments);
    print!("{}", render(&report));
    if let Some(path) = json_path {
        let text = serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?;
        std::fs::write(&path, text)
            .map_err(|error| format!("{} に書けません: {error}", path.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
