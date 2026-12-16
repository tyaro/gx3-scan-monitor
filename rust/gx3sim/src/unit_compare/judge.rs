//! Sorts the differences between paired circuits into mix-ups, steps that
//! only one unit has, and points that people must decide.
use super::operand::{device_text, Atom};
use super::votes::{self, DeviceView};
use super::{Block, BlockName, Pair, Rules, Settings, Step};
use gx3sim_reader::device;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const CATEGORIES: &[(&str, &str)] = &[
    ("mixup", "号機の取り違えの候補"),
    (
        "order",
        "番地の並びが近くと合わない（番地の誤りか、並べ順の違い）",
    ),
    (
        "missing",
        "片側だけにある回路（相手にも同じ機器があり、抜けの候補）",
    ),
    ("review", "要確認"),
    ("sequence", "命令の順番が違う回路"),
    ("one_unit", "片側だけの機器（相手の回路に見当たらない）"),
];

#[derive(Serialize)]
struct Place {
    place: String,
    text: String,
}

#[derive(Serialize)]
struct Side {
    #[serde(flatten)]
    name: BlockName,
    steps: Vec<Place>,
}

#[derive(Serialize)]
pub(super) struct Finding {
    /// Stays the same while every step of the finding does, so an answer can
    /// be kept. Any change, or one more place, gives another id.
    id: String,
    #[serde(skip)]
    detail: String,
    category: &'static str,
    reason: &'static str,
    message: String,
    one: Side,
    two: Side,
}

impl Finding {
    pub fn category(&self) -> &'static str {
        self.category
    }
}

struct Verdict {
    category: &'static str,
    reason: &'static str,
    message: String,
}

fn verdict(category: &'static str, reason: &'static str, message: String) -> Option<Verdict> {
    Some(Verdict {
        category,
        reason,
        message,
    })
}

enum Shared {
    Name(String),
    Range(String, i64, i64),
}

impl Shared {
    fn parse(text: &str) -> Result<Self, String> {
        let wrong = || format!("設定の shared の範囲が不正です: {text}");
        let Some((first, last)) = text.split_once("..") else {
            return Ok(match device::parse(text) {
                Some(found) => {
                    let number = i64::from(found.address);
                    Self::Range(found.area.into(), number, number)
                }
                None => Self::Name(text.into()),
            });
        };
        let (first, last) = (
            device::parse(first).ok_or_else(wrong)?,
            device::parse(last).ok_or_else(wrong)?,
        );
        if first.area != last.area || first.address > last.address {
            return Err(wrong());
        }
        Ok(Self::Range(
            first.area.into(),
            first.address.into(),
            last.address.into(),
        ))
    }

    fn covers(&self, atom: &Atom) -> bool {
        match (self, atom) {
            (Self::Name(shared), Atom::Label(name)) => name
                .strip_prefix(shared.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '['])),
            (Self::Range(a, first, last), Atom::Device(b, number, _)) => {
                a == b && (first..=last).contains(&number)
            }
            _ => false,
        }
    }
}

struct Judge<'a> {
    rules: &'a Rules,
    shared: Vec<Shared>,
    one_unit_only: &'a [String],
    /// Signals used anywhere in the project, and the equipment they name.
    used: BTreeSet<Atom>,
    equipment: BTreeSet<String>,
}

/// `EQ1.PUMP.STATE.RUN` names the equipment `EQ1.PUMP`.
fn equipment(name: &str) -> Option<&str> {
    let dots: Vec<_> = name.match_indices('.').map(|(at, _)| at).collect();
    match dots.len() {
        0 | 1 => None,
        2 => Some(&name[..dots[1]]),
        count => Some(&name[..dots[count - 2]]),
    }
}

fn special(area: &str) -> bool {
    matches!(area, "SM" | "SD" | "Z")
}

impl Judge<'_> {
    fn is_shared(&self, atom: &Atom) -> bool {
        self.shared.iter().any(|shared| shared.covers(atom))
    }

    /// `mutual` holds signals that both circuits use unchanged.
    fn signals(&self, one: &Atom, two: &Atom, mutual: &BTreeSet<&Atom>) -> Option<Verdict> {
        if self.is_shared(one) && self.is_shared(two) {
            return None;
        }
        match (one, two) {
            (Atom::Temporary, Atom::Temporary) => None,
            (Atom::Label(a), Atom::Label(b)) if a == b => {
                let other = self.rules.names.counterpart(a)?;
                // Circuits that watch both units use both names on both sides.
                if mutual.contains(&Atom::Label(other.clone())) {
                    return None;
                }
                let digit = a.chars().zip(other.chars()).find(|(x, y)| x != y)?.0;
                let (unit, own) = if matches!(digit, '1' | '１') {
                    ("2号", "1号")
                } else {
                    ("1号", "2号")
                };
                verdict(
                    "mixup",
                    "same_signal",
                    format!("{unit}の回路が{own}の信号 {a} を使っています。並びからは {other} のはずです"),
                )
            }
            (Atom::Label(a), Atom::Label(b)) => {
                let plain = |name: &str| -> String {
                    votes::unmarked(name)
                        .trim_end_matches(|ch: char| ch == '#' || ch == '_' || ch.is_numeric())
                        .replace('#', "")
                };
                let same = votes::unmarked(a) == votes::unmarked(b);
                if same && !self.rules.names.unusual(a, b) || !same && plain(a) == plain(b) {
                    return None;
                }
                verdict(
                    "review",
                    "different_signal",
                    format!("使う信号が違います: {a} と {b}"),
                )
            }
            (Atom::Device(x, a, p), Atom::Device(y, b, q)) if x == y && p == q => {
                if special(x) {
                    return (a != b).then_some(()).and_then(|()| {
                        let (a, b) = (device_text(x, *a), device_text(x, *b));
                        verdict(
                            "review",
                            "different_signal",
                            format!("使う信号が違います: {a} と {b}"),
                        )
                    });
                }
                let (first, second) = (device_text(x, *a), device_text(x, *b));
                let pair = format!("{first}{p} と {second}{q}");
                // Circuits that watch both units use both devices on both sides.
                let other = [false, true]
                    .into_iter()
                    .filter_map(|second| self.rules.devices.counterpart(x, *a, second))
                    .any(|other| {
                        other != *a && mutual.contains(&Atom::Device(x.clone(), other, p.clone()))
                    });
                if a == b && other {
                    return None;
                }
                match self.rules.devices.view(x, *a, *b) {
                    DeviceView::Usual => None,
                    DeviceView::Unlike(usual) => verdict(
                        if a == b { "mixup" } else { "order" },
                        if a == b { "same_signal" } else { "unlike_neighbours" },
                        format!(
                            "{pair}: 近くの番地の並びからは、{first} の相手は {} のはずです",
                            device_text(x, a + usual)
                        ),
                    ),
                    DeviceView::OtherSide(expected_one, expected_two) => {
                        let (unit, other, number) = match (expected_one, expected_two) {
                            (Some(number), _) => ("1号", "2号", number),
                            (_, number) => ("2号", "1号", number.unwrap_or(*b)),
                        };
                        verdict(
                            "mixup",
                            "other_unit_number",
                            format!(
                                "{pair}: {unit}の番地が、{other}の番地の並びに入っています。並びからは {} のはずです",
                                device_text(x, number)
                            ),
                        )
                    }
                    DeviceView::Elsewhere(other) => verdict(
                        "mixup",
                        "differs_elsewhere",
                        format!(
                            "{first} を両方の号機が使っていますが、ほかの箇所では {} と対になっています",
                            device_text(x, other)
                        ),
                    ),
                    DeviceView::Shared(usual) => verdict(
                        "review",
                        "shared_or_mixup",
                        format!(
                            "{first} を両方の号機が使っています。近くの番地は号機で分かれています（並びなら {}）。共用か取り違えかを確かめてください",
                            device_text(x, a + usual)
                        ),
                    ),
                    DeviceView::Unknown => verdict(
                        "review",
                        "few_examples",
                        format!("{pair}: 近くに手本が少なく、対応を確かめられません"),
                    ),
                }
            }
            (Atom::Constant(a), Atom::Constant(b)) => {
                let units = matches!((a.as_str(), b.as_str()), ("1" | "K1", "2" | "K2"));
                (a != b && !units).then_some(()).and_then(|()| {
                    verdict(
                        "review",
                        "different_constant",
                        format!("定数が違います: {a} と {b}"),
                    )
                })
            }
            (Atom::Local(_), Atom::Local(_)) => None,
            _ if one == two => None,
            _ => verdict(
                "review",
                "different_signal",
                format!("使う信号の種類が違います: {} と {}", one.text(), two.text()),
            ),
        }
    }

    /// Steps in a row that only one unit has.
    fn alone(&self, steps: &[&Step], second: bool, there: &BTreeSet<&Atom>) -> Option<Verdict> {
        let (own, other) = if second {
            ("2号", "1号")
        } else {
            ("1号", "2号")
        };
        let mut missing = Vec::new();
        let mut absent = Vec::new();
        let mut common = Vec::new();
        for atom in steps
            .iter()
            .flat_map(|s| &s.operands)
            .flat_map(|o| &o.atoms)
        {
            let name = match atom {
                Atom::Label(name) => name.clone(),
                Atom::Device(area, number, bit) if !special(area) => {
                    device_text(area, *number) + bit
                }
                _ => continue,
            };
            if self.one_unit_only.iter().any(|only| name.contains(only)) {
                return None;
            }
            let counterpart = self.rules.counterpart(atom, second);
            if counterpart == *atom {
                if !there.contains(atom) {
                    common.push(name);
                }
                continue;
            }
            let known = self.used.contains(&counterpart)
                || matches!(&counterpart, Atom::Label(name)
                    if equipment(name).is_some_and(|found| self.equipment.contains(found)));
            if known {
                missing.push(name);
            } else {
                absent.push(name);
            }
        }
        for list in [&mut missing, &mut absent, &mut common] {
            list.sort();
            list.dedup();
            list.truncate(6);
        }
        if !missing.is_empty() {
            return verdict(
                "missing",
                "counterpart_exists",
                format!(
                    "{own}にだけあります（{}）。相手の信号は{other}のどこかで使われています",
                    missing.join("、")
                ),
            );
        }
        if !absent.is_empty() {
            return verdict(
                "one_unit",
                "counterpart_unused",
                format!(
                    "{own}にだけあります（{}）。{other}の信号はどの回路にも見当たりません",
                    absent.join("、")
                ),
            );
        }
        if !common.is_empty() {
            return verdict(
                "review",
                "unit_unknown",
                format!(
                    "{own}にだけあります（{}）。号機を見分けられない信号で、共用の機器か抜けかを確かめてください",
                    common.join("、")
                ),
            );
        }
        None
    }
}

/// Instructions with corresponding signals that still behave differently.
fn instruction(one: &Step, two: &Step) -> Option<Verdict> {
    let (a, b) = (&one.form, &two.form);
    let what = if one.operation != two.operation {
        format!("命令が違います: {} と {}", one.operation, two.operation)
    } else if a.logic != b.logic {
        format!("接点のつなぎ方が違います: {} と {}", a.logic, b.logic)
    } else if a.condition != b.condition {
        format!("実行の条件が違います: {} と {}", a.condition, b.condition)
    } else if a.types != b.types {
        let (a, b) = (a.types.join(", "), b.types.join(", "));
        format!("データの型が違います: {a} と {b}")
    } else {
        return None;
    };
    let legend = "（l: 開始、a: 直列または ON の間、o: 並列、p: 立上り、f: 立下り）";
    let legend = if what.starts_with("接点") || what.starts_with("実行") {
        legend
    } else {
        ""
    };
    verdict("review", "different_instruction", what + legend)
}

fn place(step: &Step) -> Place {
    Place {
        place: step.place.clone(),
        text: step.text(),
    }
}

/// Everything about the steps that decides what they do, but not their place.
fn content(one: &[&Step], two: &[&Step]) -> String {
    let list = |steps: &[&Step]| -> Vec<String> {
        steps
            .iter()
            .map(|step| format!("{} {:?}", step.text(), step.form))
            .collect()
    };
    format!("{:?}\n{:?}\n", list(one), list(two))
}

/// Gives the findings of one pair their ids, when all places are known.
fn identify(pair: &Pair, findings: &mut [Finding]) {
    let mut repeated = BTreeMap::<String, usize>::new();
    for finding in findings {
        let text = format!(
            "{:?}\n{:?}\n{}\n{}",
            pair.one.name, pair.two.name, finding.reason, finding.detail
        );
        // The same missing steps at two places are two findings.
        let number = repeated.entry(text.clone()).or_default();
        let hash = Sha256::digest(format!("{text}\n{number}"));
        *number += 1;
        finding.id = hash[..6].iter().map(|byte| format!("{byte:02x}")).collect();
    }
}

fn finding(pair: &Pair, found: Verdict, one: &[&Step], two: &[&Step], detail: &str) -> Finding {
    Finding {
        id: String::new(),
        detail: format!("{detail}\n{}", content(one, two)),
        category: found.category,
        reason: found.reason,
        message: found.message,
        one: Side {
            name: pair.one.name.clone(),
            steps: one.iter().map(|step| place(step)).collect(),
        },
        two: Side {
            name: pair.two.name.clone(),
            steps: two.iter().map(|step| place(step)).collect(),
        },
    }
}

fn step_atoms(step: &Step) -> impl Iterator<Item = &Atom> {
    step.operands.iter().flat_map(|operand| &operand.atoms)
}

pub(super) fn judge(
    blocks: &[Block],
    pairs: &[Pair],
    rules: &Rules,
    settings: &Settings,
) -> Result<Vec<Finding>, String> {
    let used: BTreeSet<Atom> = blocks
        .iter()
        .flat_map(|block| &block.steps)
        .flat_map(step_atoms)
        .cloned()
        .collect();
    let judge = Judge {
        rules,
        shared: settings
            .shared
            .iter()
            .map(|text| Shared::parse(text))
            .collect::<Result<_, _>>()?,
        one_unit_only: &settings.one_unit_only,
        equipment: used
            .iter()
            .filter_map(|atom| match atom {
                Atom::Label(name) => equipment(name).map(str::to_owned),
                _ => None,
            })
            .collect(),
        used,
    };
    let mut findings = Vec::new();
    for pair in pairs {
        let start = findings.len();
        let (one, two) = (&pair.one.steps, &pair.two.steps);
        let mut matched = pair.matched.clone();
        let mut left: Vec<bool> = vec![true; one.len()];
        let mut right: Vec<bool> = vec![true; two.len()];
        for &(i, j) in &matched {
            left[i] = false;
            right[j] = false;
        }
        // A step found at another place is not missing, but its order may matter
        // (the last write wins). A step with the same signals but another
        // instruction is a changed step.
        let mut moves = Vec::new();
        for same_operation in [true, false] {
            for i in 0..one.len() {
                let named = step_atoms(&one[i])
                    .any(|atom| matches!(atom, Atom::Label(_) | Atom::Device(..)));
                if !left[i] || one[i].operands.is_empty() || !(same_operation || named) {
                    continue;
                }
                let expected: Vec<Atom> = step_atoms(&one[i])
                    .map(|atom| rules.counterpart(atom, false))
                    .collect();
                let moved = |same_form: bool| {
                    (0..two.len()).find(|&j| {
                        right[j]
                            && (!same_operation || one[i].operation == two[j].operation)
                            && (!same_form || one[i].form == two[j].form)
                            && expected.iter().eq(step_atoms(&two[j]))
                    })
                };
                if let Some(j) = moved(true).or_else(|| moved(false)) {
                    left[i] = false;
                    right[j] = false;
                    matched.push((i, j));
                    if same_operation {
                        moves.push((i, j));
                    }
                }
            }
        }
        // A long reordered circuit is one point to check, not many. It holds
        // the moved steps and every step they changed places with.
        let named = |i: usize| {
            step_atoms(&one[i]).any(|atom| match atom {
                Atom::Label(_) | Atom::Local(_) => true,
                Atom::Device(area, ..) => !special(area),
                _ => false,
            })
        };
        moves.retain(|&(i, _)| named(i));
        let moves: BTreeSet<(usize, usize)> = moves.into_iter().collect();
        let mut turned = BTreeSet::new();
        for &(p, q) in &moves {
            for &(i, j) in matched.iter().filter(|&&(i, _)| named(i)) {
                if (p < i && q > j) || (p > i && q < j) {
                    turned.extend([(p, q), (i, j)]);
                }
            }
        }
        if !turned.is_empty() {
            let mut first: Vec<usize> = turned.iter().map(|&(i, _)| i).collect();
            let mut second: Vec<usize> = turned.iter().map(|&(_, j)| j).collect();
            first.sort_unstable();
            second.sort_unstable();
            let a: Vec<&Step> = first.iter().map(|&i| &one[i]).collect();
            let b: Vec<&Step> = second.iter().map(|&j| &two[j]).collect();
            let found = Verdict {
                category: "sequence",
                reason: "different_order",
                message: format!(
                    "次の {} 命令は両方にありますが、互いの順番が違います。順番で結果が変わらないかを確かめてください",
                    turned.len()
                ),
            };
            findings.push(finding(pair, found, &a, &b, ""));
        }
        let mutual: BTreeSet<&Atom> = matched
            .iter()
            .flat_map(|&(i, j)| super::atoms(&one[i], &two[j]))
            .filter(|(a, b)| a == b)
            .map(|(a, _)| a)
            .collect();
        // The same pair of signals in one circuit is one finding.
        let mut seen = BTreeMap::<String, usize>::new();
        for &(i, j) in &matched {
            let (a, b) = (&one[i], &two[j]);
            let mut note = |found: Verdict, detail: String| {
                let key = format!("{}\n{detail}", found.reason);
                if let Some(&at) = seen.get(&key) {
                    let known: &mut Finding = &mut findings[at];
                    known.one.steps.push(place(a));
                    known.two.steps.push(place(b));
                    known.detail += &content(&[a], &[b]);
                    return;
                }
                seen.insert(key, findings.len());
                findings.push(finding(pair, found, &[a], &[b], &detail));
            };
            if let Some(found) = instruction(a, b) {
                note(found, content(&[a], &[b]));
            }
            for (x, y) in a.operands.iter().zip(&b.operands) {
                if x.atoms.len() != y.atoms.len() {
                    let found = verdict(
                        "review",
                        "different_signal",
                        format!("使う信号の形が違います: {} と {}", x.text, y.text),
                    );
                    note(found.expect("a verdict"), format!("{}\n{}", x.text, y.text));
                    continue;
                }
                for (p, q) in x.atoms.iter().zip(&y.atoms) {
                    if let Some(found) = judge.signals(p, q, &mutual) {
                        note(found, format!("{p:?}\n{q:?}"));
                    }
                }
            }
        }
        for (steps, alone, other, second) in [(one, &left, two, false), (two, &right, one, true)] {
            let there: BTreeSet<&Atom> = other.iter().flat_map(step_atoms).collect();
            let mut at = 0;
            while at < steps.len() {
                let end = (at..steps.len())
                    .find(|&index| !alone[index])
                    .unwrap_or(steps.len());
                if end == at {
                    at += 1;
                    continue;
                }
                let chunk: Vec<&Step> = steps[at..end].iter().collect();
                at = end;
                if let Some(found) = judge.alone(&chunk, second, &there) {
                    let texts: Vec<_> = chunk.iter().map(|step| step.text()).collect();
                    let detail = format!("{second}\n{}", texts.join("\n"));
                    findings.push(if second {
                        finding(pair, found, &[], &chunk, &detail)
                    } else {
                        finding(pair, found, &chunk, &[], &detail)
                    });
                }
            }
        }
        identify(pair, &mut findings[start..]);
        let fresh = findings
            .split_off(start)
            .into_iter()
            .filter(|found| !settings.accepted.contains(&found.id));
        findings.extend(fresh);
    }
    Ok(findings)
}
