//! Compares the circuits of unit 1 with the matching circuits of unit 2.
//!
//! Units may have different equipment, so a step that only one unit has is
//! never called a mix-up. What counts as a unit number, and how far devices
//! move between units, is learned from the circuits (see `votes`); nothing
//! here knows a particular plant. The result is a list for people to judge.
mod align;
mod judge;
mod operand;
mod votes;

use gx3sim_ir::{fbd::MilEntry, TrialIr};
use gx3sim_reader::Options;
use operand::{Atom, Operand};
pub(crate) use operand::Names as Labels;
pub(crate) use votes::unmarked;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

/// Steps of one side in the printed list. The JSON has them all.
const SHOWN: usize = 12;

const USAGE: &str = "gx3sim --compare-units <標準GX3> [--tree-from <圧縮GX3>] [--settings <設定.json>] [--json <出力.json>]";

/// Blocks whose names pair up but whose circuits match less than this are
/// left to people: they may be different things.
const ALIKE: f64 = 0.5;

/// Answers that people gave before, kept beside the project.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    version: u32,
    /// Blocks that pair up although their names or circuits do not say so.
    #[serde(default)]
    pairs: Vec<(BlockName, BlockName)>,
    /// Blocks that are not the circuit of a unit.
    #[serde(default)]
    separate: Vec<BlockName>,
    /// Equipment that only one unit has (part of a label name).
    #[serde(default)]
    one_unit_only: Vec<String>,
    /// Signals both units share: a label name or `D2050..D2060`.
    #[serde(default)]
    shared: Vec<String>,
    /// Findings that were checked and need no change.
    #[serde(default)]
    accepted: BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct BlockName {
    program: String,
    block: String,
}

impl std::fmt::Display for BlockName {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "{}／{}", self.program, self.block)
    }
}

#[derive(Clone, Debug)]
struct Step {
    operation: String,
    form: Form,
    operands: Vec<Operand>,
    /// LD cell or FBD step number, to find the place in the circuit.
    place: String,
}

/// What else decides how an instruction behaves.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Form {
    /// How a contact joins the circuit: `l` (start), `a` (AND), `o` (OR).
    logic: String,
    /// `a` while ON, `p` on the rising edge, and so on.
    condition: String,
    /// Data types of the operands, such as 16 or 32 bits.
    types: Vec<String>,
}

impl Step {
    fn text(&self) -> String {
        let operands: Vec<_> = self.operands.iter().map(|o| o.text.as_str()).collect();
        format!("{} {}", self.operation, operands.join(", "))
            .trim_end()
            .to_owned()
    }
}

#[derive(Debug)]
struct Block {
    name: BlockName,
    steps: Vec<Step>,
}

struct Pair<'a> {
    one: &'a Block,
    two: &'a Block,
    matched: Vec<(usize, usize)>,
}

impl Pair<'_> {
    fn similarity(&self) -> f64 {
        let longer = self.one.steps.len().max(self.two.steps.len());
        if longer == 0 {
            return 1.0;
        }
        self.matched.len() as f64 / longer as f64
    }
}

fn blocks(ir: &TrialIr, names: &operand::Names) -> Vec<Block> {
    let mut bodies = BTreeMap::<_, Vec<Step>>::new();
    for row in &ir.rows {
        let steps = bodies.entry(&row.key).or_default();
        steps.extend(row.instructions.iter().map(|step| {
            Step {
                operation: step.operation.clone(),
                form: Form {
                    logic: step.logic_type.clone(),
                    condition: step.condition.clone(),
                    types: step.operands.iter().map(|o| o.type_code.clone()).collect(),
                },
                operands: step
                    .operands
                    .iter()
                    .map(|item| operand::parse(&item.operand, names))
                    .collect(),
                place: step.cell.clone(),
            }
        }));
    }
    for sheet in ir.fbd.iter().flat_map(|section| &section.sheets) {
        let steps = bodies.entry(&sheet.key).or_default();
        steps.extend(sheet.row.entries.iter().filter_map(|entry| {
            let MilEntry::Instruction(step) = entry else {
                return None;
            };
            Some(Step {
                operation: step.operation.clone(),
                form: Form {
                    logic: step.logic_type.clone(),
                    condition: step.condition.clone(),
                    types: step.operand_types.clone(),
                },
                operands: step
                    .operands
                    .iter()
                    .map(|item| operand::parse(item, names))
                    .collect(),
                place: step.position.to_string(),
            })
        }));
    }
    let mut result: Vec<Block> = Vec::new();
    let mut places = BTreeMap::new();
    for sheet in &ir.plan.sheets {
        let (Some(program), Some(block)) = (&sheet.program_name, &sheet.block_name) else {
            continue;
        };
        let name = BlockName {
            program: program.clone(),
            block: block.clone(),
        };
        let at = *places.entry(name.clone()).or_insert_with(|| {
            result.push(Block {
                name,
                steps: Vec::new(),
            });
            result.len() - 1
        });
        result[at]
            .steps
            .extend(bodies.remove(&sheet.key).into_iter().flatten());
    }
    result.retain(|block| !block.steps.is_empty());
    result
}

/// The name shared by both units, and the unit the name states. `1号` wins
/// over a trailing number: `PUMP_2` of program `1号` belongs to unit 1.
fn unit_of(name: &BlockName) -> (String, Option<char>) {
    fn stated(text: &str) -> (String, Option<char>) {
        let chars: Vec<char> = text.chars().collect();
        for mark in votes::marks(text) {
            let before: String = chars[..mark.at].iter().collect();
            if chars.get(mark.at + 1) == Some(&'号') || before.ends_with("No.") {
                let after: String = chars[mark.at + 1..].iter().collect();
                return (format!("{before}{after}"), Some(mark.unit));
            }
        }
        (text.to_owned(), None)
    }
    fn trailing(text: &str) -> (String, Option<char>) {
        let count = text.chars().count();
        match votes::marks(text).last() {
            Some(mark) if mark.at + 1 == count && count > 1 => {
                let base: String = text.chars().take(count - 1).collect();
                (base.trim_end_matches('_').to_owned(), Some(mark.unit))
            }
            _ => (text.to_owned(), None),
        }
    }
    let (program, first) = stated(&name.program);
    let (block, second) = stated(&name.block);
    let (program, third) = trailing(&program);
    let (block, fourth) = trailing(&block);
    (
        format!("{program}／{block}"),
        first.or(second).or(third).or(fourth),
    )
}

#[derive(Serialize)]
struct Unpaired {
    blocks: Vec<BlockName>,
    reason: &'static str,
}

fn pair_up<'a>(
    blocks: &'a [Block],
    settings: &Settings,
) -> Result<(Vec<Pair<'a>>, Vec<Unpaired>), String> {
    let find = |name: &BlockName| {
        blocks
            .iter()
            .find(|block| block.name == *name)
            .ok_or_else(|| format!("設定のブロック {name} がプロジェクトにありません"))
    };
    let pair = |one, two| Pair {
        one,
        two,
        matched: Vec::new(),
    };
    let mut pairs = Vec::new();
    let mut used = BTreeSet::new();
    for name in &settings.separate {
        find(name)?;
        used.insert(name);
    }
    for (one, two) in &settings.pairs {
        if one == two || !used.insert(one) || !used.insert(two) {
            return Err(format!(
                "設定のブロック {one} と {two} の指定が重なっています"
            ));
        }
        pairs.push(pair(find(one)?, find(two)?));
    }
    let mut groups = BTreeMap::<String, [Vec<&Block>; 3]>::new();
    for block in blocks.iter().filter(|block| !used.contains(&block.name)) {
        let (key, unit) = unit_of(&block.name);
        let side = match unit {
            Some('1') => 0,
            Some(_) => 1,
            None => 2,
        };
        groups.entry(key).or_default()[side].push(block);
    }
    let mut unpaired = Vec::new();
    let mut lone = Vec::new();
    for [mut one, two, plain] in groups.into_values() {
        // `X` beside `X_2`: the plain name is unit 1.
        if one.is_empty() {
            one = plain;
        }
        let names = |list: &[&Block]| list.iter().map(|b| b.name.clone()).collect::<Vec<_>>();
        match (one.as_slice(), two.as_slice()) {
            ([one], [two]) => pairs.push(pair(*one, *two)),
            // Without a unit 2 the plain name is common equipment.
            (_, []) if one.iter().all(|b| unit_of(&b.name).1.is_none()) => {}
            (_, []) | ([], _) => lone.extend(one.iter().chain(&two).copied()),
            _ => unpaired.push(Unpaired {
                blocks: names(&[one, two].concat()),
                reason: "several_candidates",
            }),
        }
    }
    // A copy named by adding `_2` to the whole name: `系統_1` and `系統_1_2`.
    while let Some(block) = lone.pop() {
        let program = |block: &Block| {
            let name = BlockName {
                program: block.name.program.clone(),
                block: String::new(),
            };
            unit_of(&name).0
        };
        let mate = lone.iter().position(|other| {
            let added = |long: &Block, short: &Block| {
                long.name.block.strip_suffix("_2") == Some(short.name.block.as_str())
            };
            program(block) == program(other) && (added(block, other) || added(other, block))
        });
        match mate {
            Some(at) => {
                let other = lone.remove(at);
                if other.name.block.len() < block.name.block.len() {
                    pairs.push(pair(other, block));
                } else {
                    pairs.push(pair(block, other));
                }
            }
            None => unpaired.push(Unpaired {
                blocks: vec![block.name.clone()],
                reason: "no_counterpart",
            }),
        }
    }
    Ok((pairs, unpaired))
}

#[derive(Default)]
struct Rules {
    names: votes::Names,
    devices: votes::Devices,
}

impl Rules {
    fn learn(pairs: &[Pair]) -> Self {
        let mut rules = Self::default();
        for pair in pairs {
            for &(i, j) in &pair.matched {
                for (one, two) in atoms(&pair.one.steps[i], &pair.two.steps[j]) {
                    match (one, two) {
                        (Atom::Label(one), Atom::Label(two)) => rules.names.add(one, two),
                        (Atom::Device(a, one, x), Atom::Device(b, two, y)) if a == b && x == y => {
                            rules.devices.add(a, *one, *two);
                        }
                        _ => {}
                    }
                }
            }
        }
        rules
    }

    /// The same signal in the other unit; itself when it has no unit.
    fn counterpart(&self, atom: &Atom, second: bool) -> Atom {
        match atom {
            Atom::Label(name) => {
                Atom::Label(self.names.counterpart(name).unwrap_or_else(|| name.clone()))
            }
            Atom::Device(area, number, bit) => Atom::Device(
                area.clone(),
                self.devices
                    .counterpart(area, *number, second)
                    .unwrap_or(*number),
                bit.clone(),
            ),
            other => other.clone(),
        }
    }
}

fn atoms<'a>(one: &'a Step, two: &'a Step) -> impl Iterator<Item = (&'a Atom, &'a Atom)> {
    one.operands
        .iter()
        .zip(&two.operands)
        .filter(|(a, b)| a.atoms.len() == b.atoms.len())
        .flat_map(|(a, b)| a.atoms.iter().zip(&b.atoms))
}

/// Pairs the steps. `rules` come from an earlier round, when there was one.
fn match_steps(pair: &mut Pair, rules: &Rules) -> bool {
    // The expected counterpart of each step of unit 1, computed once.
    let expected: Vec<Step> = pair
        .one
        .steps
        .iter()
        .map(|step| {
            let mut step = step.clone();
            for atom in step.operands.iter_mut().flat_map(|o| &mut o.atoms) {
                *atom = rules.counterpart(atom, false);
            }
            step
        })
        .collect();
    let plain = |steps: &[Step]| -> Vec<Step> {
        steps
            .iter()
            .map(|step| {
                let mut step = step.clone();
                for atom in step.operands.iter_mut().flat_map(|o| &mut o.atoms) {
                    if let Atom::Label(name) | Atom::Local(name) = atom {
                        *name = votes::unmarked(name);
                    }
                }
                step
            })
            .collect()
    };
    let score = |one: &Step, two: &Step| -> u32 {
        if one.operation != two.operation || one.operands.len() != two.operands.len() {
            return 0;
        }
        let points = atoms(one, two)
            .map(|(a, b)| match (a, b) {
                (Atom::Temporary, Atom::Temporary) => 1,
                (Atom::Device(x, i, _), Atom::Device(y, j, _)) if x == y => {
                    if i == j {
                        6
                    } else {
                        1
                    }
                }
                _ if a == b => 6,
                _ => 0,
            })
            .sum::<u32>();
        // Steps that share nothing are different steps, not one changed step.
        let same_form = u32::from(one.form == two.form);
        match (one.operands.is_empty(), points) {
            (true, _) => 1 + same_form,
            (false, 0) => 0,
            (false, points) => points + 1 + same_form,
        }
    };
    match align::align(&plain(&expected), &plain(&pair.two.steps), score) {
        Some(matched) => {
            pair.matched = matched;
            true
        }
        None => false,
    }
}

/// Area, number and, for one bit of a word, the bit.
pub(crate) type DeviceKey = (String, u32, Option<u8>);

/// The same operand of two steps that correspond between the units.
pub(crate) struct PairedDevices {
    pub devices: [DeviceKey; 2],
    pub places: Vec<Value>,
}

pub(crate) fn paired_devices(ir: &TrialIr, names: &Labels) -> Vec<PairedDevices> {
    let key = |atom: &Atom| match atom {
        Atom::Device(area, number, bit) => {
            let bit = match bit.strip_prefix('.') {
                Some(bit) => Some(u8::from_str_radix(bit, 16).ok()?),
                None => None,
            };
            Some((area.clone(), u32::try_from(*number).ok()?, bit))
        }
        _ => None,
    };
    let blocks = blocks(ir, names);
    let Ok((pairs, _, _)) = align_pairs(&blocks, &Settings::default()) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for pair in &pairs {
        for &(i, j) in &pair.matched {
            let (one, two) = (&pair.one.steps[i], &pair.two.steps[j]);
            for (a, b) in atoms(one, two) {
                let (Some(a), Some(b)) = (key(a), key(b)) else {
                    continue;
                };
                let place = |block: &Block, step: &Step| {
                    json!({
                        "program": block.name.program, "block": block.name.block,
                        "place": step.place, "text": step.text(),
                    })
                };
                found.push(PairedDevices {
                    devices: [a, b],
                    places: vec![place(pair.one, one), place(pair.two, two)],
                });
            }
        }
    }
    found
}

/// The unit that the names of a program and its block state clearly: `1号`,
/// or `_1` at the end. `ALARM2` may just be the second list of alarms.
pub(crate) fn unit_of_block(program: &str, block: &str) -> Option<u32> {
    let name = BlockName {
        program: program.to_owned(),
        block: block.to_owned(),
    };
    let unit = unit_of(&name).1?;
    let clear = [program, block]
        .iter()
        .any(|text| text.contains(&format!("{unit}号")) || text.ends_with(&format!("_{unit}")));
    clear.then(|| unit.to_digit(10)).flatten()
}

/// An operand as people read it.
pub(crate) fn operand_text(raw: &str, names: &Labels) -> String {
    operand::parse(raw, names).text
}

fn read_settings(path: Option<PathBuf>) -> Result<Settings, String> {
    let Some(path) = path else {
        return Ok(Settings::default());
    };
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("{} を読めません: {error}", path.display()))?;
    let settings: Settings =
        serde_json::from_str(&text).map_err(|error| format!("比較の設定が不正です: {error}"))?;
    if settings.version != 1 {
        return Err("比較の設定は version 1 を指定してください".into());
    }
    Ok(settings)
}

pub(crate) fn incomplete(ir: &TrialIr) -> Vec<&'static str> {
    let mut found = Vec::new();
    if ir
        .plan
        .sheets
        .iter()
        .any(|sheet| !matches!(sheet.language.as_str(), "LD" | "FBD"))
        || ir.sfc.is_some()
    {
        found.push("unsupported_languages");
    }
    if !ir.plan.not_run.is_empty() || !ir.plan.skipped_programs.is_empty() {
        found.push("programs_not_run");
    }
    if ir.rows.iter().any(|row| row.stop.is_some()) {
        found.push("unanalysed_ld_rows");
    }
    found
}

/// The paired blocks with their matched steps, and the blocks left alone.
fn align_pairs<'a>(
    blocks: &'a [Block],
    settings: &Settings,
) -> Result<(Vec<Pair<'a>>, Vec<Unpaired>, Rules), String> {
    let (mut pairs, mut unpaired) = pair_up(blocks, settings)?;
    // Names decide the first round; later rounds know how devices move.
    let mut rules = Rules::default();
    for _ in 0..3 {
        pairs.retain_mut(|pair| {
            let matched = match_steps(pair, &rules);
            if !matched {
                unpaired.push(Unpaired {
                    blocks: vec![pair.one.name.clone(), pair.two.name.clone()],
                    reason: "too_large",
                });
            }
            matched
        });
        // Circuits that hardly match must not teach the rules.
        pairs.retain(|pair| {
            let told = settings.pairs.iter().any(|(one, _)| *one == pair.one.name);
            let alike = told || pair.similarity() >= ALIKE;
            if !alike {
                unpaired.push(Unpaired {
                    blocks: vec![pair.one.name.clone(), pair.two.name.clone()],
                    reason: "different_circuits",
                });
            }
            alike
        });
        rules = Rules::learn(&pairs);
    }
    Ok((pairs, unpaired, rules))
}

/// The comparison with no settings, for other reports.
pub(crate) fn findings(ir: &TrialIr, names: &Labels) -> Result<Value, String> {
    compare(&blocks(ir, names), &Settings::default())
}

fn compare(blocks: &[Block], settings: &Settings) -> Result<Value, String> {
    let (pairs, unpaired, rules) = align_pairs(blocks, settings)?;
    let findings = judge::judge(blocks, &pairs, &rules, settings)?;
    let mut summary = BTreeMap::<_, usize>::new();
    for finding in &findings {
        *summary.entry(finding.category()).or_default() += 1;
    }
    Ok(json!({
        "version": 1,
        "summary": summary,
        "pairs": pairs.iter().map(|pair| json!({
            "one": pair.one.name,
            "two": pair.two.name,
            "steps": [pair.one.steps.len(), pair.two.steps.len()],
            "matched": pair.matched.len(),
        })).collect::<Vec<_>>(),
        "unpaired": unpaired,
        "findings": findings,
    }))
}

pub(crate) fn render_incomplete(report: &Value) -> String {
    let mut out = String::new();
    for reason in report["incomplete"].as_array().into_iter().flatten() {
        let reason = match reason.as_str() {
            Some("unsupported_languages") => "LD・FBD 以外の回路は比べていません",
            Some("programs_not_run") => "実行しないプログラムは比べていません",
            _ => "読めなかった LD の回路があります",
        };
        out += &format!("\n注意: {reason}\n");
    }
    out
}

fn render(report: &Value) -> String {
    let mut out = String::new();
    let list = |name: &str| report[name].as_array().cloned().unwrap_or_default();
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let block = |value: &Value| format!("{}／{}", text(&value["program"]), text(&value["block"]));
    out += &format!("対にした回路 {}\n", list("pairs").len());
    for (category, title) in judge::CATEGORIES {
        let found: Vec<_> = list("findings")
            .into_iter()
            .filter(|finding| finding["category"] == *category)
            .collect();
        out += &format!("\n【{title}】{} 件\n", found.len());
        for finding in found {
            out += &format!(
                "- {} ⇔ {}  [{}]\n",
                block(&finding["one"]),
                block(&finding["two"]),
                text(&finding["id"])
            );
            for side in ["one", "two"] {
                let unit = if side == "one" { "1号" } else { "2号" };
                let steps = finding[side]["steps"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                for step in steps.iter().take(SHOWN) {
                    out += &format!(
                        "    {unit} {}: {}\n",
                        text(&step["place"]),
                        text(&step["text"])
                    );
                }
                if steps.len() > SHOWN {
                    let rest = steps.len() - SHOWN;
                    out += &format!("    {unit} ほか {rest} 命令（JSON に全部）\n");
                }
            }
            out += &format!("    {}\n", text(&finding["message"]));
        }
    }
    let unpaired = list("unpaired");
    if !unpaired.is_empty() {
        out += &format!("\n【対を決められない回路】{} 件\n", unpaired.len());
        for item in unpaired {
            let names: Vec<_> = item["blocks"]
                .as_array()
                .into_iter()
                .flatten()
                .map(block)
                .collect();
            let reason = match item["reason"].as_str() {
                Some("no_counterpart") => "相手の号機に同じ名前の回路がない",
                Some("several_candidates") => "相手の候補が複数ある",
                Some("different_circuits") => "名前は対だが、回路が大きく違う",
                _ => "回路が大きすぎて比べられない",
            };
            out += &format!("- {}: {reason}\n", names.join(" ⇔ "));
        }
    }
    out += &render_incomplete(report);
    out
}

pub(crate) fn run(args: impl Iterator<Item = std::ffi::OsString>) -> Result<(), String> {
    let (mut project, mut tree, mut settings, mut json_path) = (None, None, None, None);
    let mut args = args;
    while let Some(arg) = args.next() {
        let target = match arg.to_str() {
            Some("--tree-from") => &mut tree,
            Some("--settings") => &mut settings,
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
    let settings = read_settings(settings)?;
    let options = Options {
        tree_from: tree,
        ..Options::default()
    };
    let (_, ir) = gx3sim_reader::convert(&project, &options)?;
    let names = gx3sim_reader::symbol_names(&project)?;
    let mut report = compare(&blocks(&ir, &names), &settings)?;
    report["incomplete"] = json!(incomplete(&ir));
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
