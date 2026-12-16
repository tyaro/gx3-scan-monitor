//! Holds the device comments against the circuits that use the devices.
//!
//! Listed for people to judge: a device that is read although nothing writes
//! it and nobody described it, or although only its counterpart in the other
//! unit is written; a device described as spare that is used; a comment that
//! names another unit than the circuit; and devices that correspond between
//! units 1 and 2 but are described differently.
pub(crate) mod uses;

use crate::unit_compare;
use gx3sim_ir::TrialIr;
use gx3sim_reader::{
    device,
    device_comments::{device_comments, DeviceComments},
    Options,
};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use uses::{Access, Index, Use};

const USAGE: &str =
    "gx3sim --check-comments <標準GX3> [--tree-from <圧縮GX3>] [--json <出力.json>]";

/// Places of one device in the printed list. The JSON has them all.
const SHOWN: usize = 3;

const CATEGORIES: [(&str, &str); 6] = [
    ("no_source", "読むのに、書く回路もコメントも無い番地"),
    (
        "no_source_external",
        "同上。ただし入力・リンクの番地なので、相手の局や入力ユニットが書く可能性がある",
    ),
    (
        "one_unit_unwritten",
        "1号と2号で対になる番地のうち、片方だけ書く回路が無い（コメントはある）",
    ),
    (
        "reserved_used",
        "コメントは予備・使用禁止なのに、回路で使っている",
    ),
    (
        "unit_mismatch",
        "コメントの号機と、使っている回路の号機が違う",
    ),
    (
        "pair_comments_differ",
        "1号と2号の回路で対になる番地なのに、コメントの意味が違う",
    ),
];

#[derive(Serialize)]
struct Finding {
    category: &'static str,
    devices: Vec<String>,
    comments: Vec<String>,
    /// Something in the circuits may write the device in a way not followed.
    #[serde(skip_serializing_if = "Option::is_none")]
    doubt: Option<&'static str>,
    places: Vec<Value>,
}

/// Filled by an input unit, a network or the CPU itself.
pub(crate) fn outside(area: &str) -> bool {
    matches!(area, "X" | "B" | "W")
}

fn system(area: &str) -> bool {
    matches!(area, "SM" | "SD" | "SB" | "SW")
}

pub(crate) fn name(area: &str, number: u32) -> String {
    device::parse(&format!("{area}0"))
        .map_or_else(|| format!("{area}{number}"), |found| found.name_at(number))
}

/// The unit numbers a text states as `1号`. `No.1号` counts machines.
fn units(text: &str) -> BTreeSet<u32> {
    let chars: Vec<char> = text.chars().collect();
    let digit = |ch: char| match ch {
        '０'..='９' => Some(u32::from(ch) - u32::from('０')),
        _ => ch.to_digit(10),
    };
    let mut found = BTreeSet::new();
    for at in 1..chars.len() {
        let Some(unit) = digit(chars[at - 1]).filter(|_| chars[at] == '号') else {
            continue;
        };
        let before: String = chars[..at - 1].iter().collect();
        let before = before.trim_end();
        let longer = before.chars().last().is_some_and(|ch| digit(ch).is_some());
        if !longer && !before.ends_with("No.") && !before.ends_with("No") {
            found.insert(unit);
        }
    }
    found
}

/// `予備`, `1号予備19` and `使用禁止I/O`, but not a spare machine (`予備ポンプ`).
fn reserved(comment: &str) -> bool {
    if ["使用禁止", "未使用"]
        .iter()
        .any(|word| comment.contains(word))
    {
        return true;
    }
    ["予備", "予約"].iter().any(|word| {
        comment.match_indices(word).any(|(at, _)| {
            comment[at + word.len()..]
                .chars()
                .all(|ch| ch.is_numeric() || ch.is_whitespace() || "()（）-_.".contains(ch))
        })
    })
}

/// The comment without its unit, spaces and ornaments, to compare meanings.
fn meaning(comment: &str) -> Vec<char> {
    unit_compare::unmarked(comment)
        .replace("#号", "")
        .chars()
        .filter(|ch| !ch.is_whitespace() && !"□■◆◇●○★☆".contains(*ch))
        .collect()
}

/// Where the fronts of two comments differ while the rest is the same:
/// `設定` and `画面` of `設定温度上限` and `画面温度上限`.
fn fronts(one: &[char], two: &[char]) -> Option<(String, String)> {
    let same = one.iter().rev().zip(two.iter().rev());
    let rest = same.take_while(|(a, b)| a == b).count();
    (rest >= SAME_END).then(|| {
        let front = |text: &[char]| text[..text.len() - rest].iter().collect();
        (front(one), front(two))
    })
}

/// Characters at the end that must agree before fronts are looked at.
const SAME_END: usize = 3;

/// Pairs that must differ by the same fronts before it is a writing habit.
const HABIT: usize = 3;

/// The heading of a category, for other reports.
pub(crate) fn title(category: &str) -> &'static str {
    let found = CATEGORIES.iter().find(|(name, _)| *name == category);
    found.map_or("候補", |(_, title)| title)
}

pub(crate) struct Comments(pub DeviceComments);

impl Comments {
    pub fn of(&self, area: &str, number: u32, bit: Option<u8>) -> Option<&str> {
        let key = (area.to_owned(), number);
        let bit = bit.and_then(|bit| self.0.bits.get(&(key.0.clone(), key.1, bit)));
        bit.or_else(|| self.0.devices.get(&key)).map(String::as_str)
    }

    /// Whether anybody described what is used: the bit or its word, or for a
    /// whole word also one of its bits.
    fn any(&self, area: &str, number: u32, bit: Option<u8>) -> bool {
        let bits = (area.to_owned(), number, 0)..=(area.to_owned(), number, 15);
        self.of(area, number, bit).is_some()
            || bit.is_none() && self.0.bits.range(bits).next().is_some()
    }
}

fn place(index: &Index, usage: &Use) -> Value {
    let site = &index.sites[usage.site];
    json!({
        "program": site.program, "block": site.block, "place": usage.place,
        "text": usage.text, "access": usage.access,
    })
}

/// `names` of the devices and the places, for uses of one device each.
type Found = BTreeMap<(String, u32, Option<u8>), Vec<Value>>;

pub(crate) fn check(
    ir: &TrialIr,
    raw: &Value,
    comments: Comments,
    names: &unit_compare::Labels,
) -> Value {
    let index = Index::build(ir, raw, names);
    let spelled = |(area, number, bit): &(String, u32, Option<u8>)| {
        let base = name(area, *number);
        bit.map_or(base.clone(), |bit| format!("{base}.{bit:X}"))
    };
    let mut findings = Vec::new();

    let mut unsourced = Found::new();
    let mut described = BTreeSet::new();
    let mut undescribed = BTreeSet::new();
    let (mut reserved_uses, mut mismatched) = (Found::new(), Found::new());
    for usage in &index.uses {
        if system(&usage.area) {
            continue;
        }
        for number in (usage.start..usage.end).step_by(usage.width as usize) {
            let key = (usage.area.clone(), number, usage.bit);
            let mut value = number..number.saturating_add(usage.width);
            let comment = value
                .clone()
                .find_map(|number| comments.of(&usage.area, number, usage.bit));
            let written = value
                .clone()
                .any(|number| index.written(&usage.area, number, usage.bit));
            if usage.access == Access::Read && !written {
                if value.any(|number| comments.any(&usage.area, number, usage.bit)) {
                    described.insert(spelled(&key));
                } else {
                    let found = unsourced.entry(key.clone()).or_default();
                    found.push(place(&index, usage));
                }
            }
            let Some(comment) = comment else {
                undescribed.insert(key);
                continue;
            };
            if reserved(comment) {
                let found = reserved_uses.entry(key.clone()).or_default();
                found.push(place(&index, usage));
            }
            let stated = units(comment);
            let unit = index.sites[usage.site].unit;
            if stated.len() == 1 && unit.is_some_and(|unit| !stated.contains(&unit)) {
                mismatched
                    .entry(key)
                    .or_default()
                    .push(place(&index, usage));
            }
        }
    }
    for (key, places) in unsourced {
        findings.push(Finding {
            category: if outside(&key.0) {
                "no_source_external"
            } else {
                "no_source"
            },
            devices: vec![spelled(&key)],
            comments: Vec::new(),
            doubt: index.doubt(&key.0, key.1),
            places,
        });
    }
    for (category, found) in [
        ("reserved_used", reserved_uses),
        ("unit_mismatch", mismatched),
    ] {
        for (key, places) in found {
            let comment = comments.of(&key.0, key.1, key.2).unwrap_or_default();
            findings.push(Finding {
                category,
                devices: vec![spelled(&key)],
                comments: vec![comment.to_owned()],
                doubt: None,
                places,
            });
        }
    }
    let mut pairs = BTreeMap::<_, Vec<Value>>::new();
    let mut habits = BTreeMap::<_, usize>::new();
    let mut lone = BTreeMap::<_, Vec<Value>>::new();
    for pair in unit_compare::paired_devices(ir, names) {
        let [one, two] = &pair.devices;
        let texts = [one, two].map(|(area, number, bit)| comments.of(area, *number, *bit));
        let [Some(a), Some(b)] = texts else {
            continue;
        };
        // The first device is the one that nothing writes.
        for (dry, wet, dry_text, wet_text) in [(one, two, a, b), (two, one, b, a)] {
            let unwritten = described.contains(&spelled(dry));
            if unwritten && !system(&dry.0) && index.written(&wet.0, wet.1, wet.2) {
                let key = (
                    [spelled(dry), spelled(wet)],
                    [dry_text.to_owned(), wet_text.to_owned()],
                    index.doubt(&dry.0, dry.1),
                );
                lone.entry(key).or_default().extend(pair.places.clone());
            }
        }
        let (first, second) = (meaning(a), meaning(b));
        if one == two || first == second || system(&one.0) {
            continue;
        }
        let key = ([spelled(one), spelled(two)], [a.to_owned(), b.to_owned()]);
        let places = pairs.entry(key).or_insert_with(|| {
            if let Some(fronts) = fronts(&first, &second) {
                *habits.entry(fronts).or_default() += 1;
            }
            Vec::new()
        });
        places.extend(pair.places);
    }
    for ((devices, texts, doubt), places) in lone {
        findings.push(Finding {
            category: "one_unit_unwritten",
            devices: devices.into(),
            comments: texts.into(),
            doubt,
            places,
        });
    }
    // `運転SW` and `HMI2号運転SW` differ only in how one unit was described.
    let habit = |texts: &[String; 2]| {
        fronts(&meaning(&texts[0]), &meaning(&texts[1]))
            .is_some_and(|fronts| habits[&fronts] >= HABIT)
    };
    let (usual, pairs): (Vec<_>, Vec<_>) = pairs.into_iter().partition(|((_, t), _)| habit(t));
    for ((devices, texts), places) in pairs {
        findings.push(Finding {
            category: "pair_comments_differ",
            devices: devices.into(),
            comments: texts.into(),
            doubt: None,
            places,
        });
    }
    let mut summary: BTreeMap<_, usize> = CATEGORIES.map(|(category, _)| (category, 0)).into();
    for finding in &findings {
        *summary.entry(finding.category).or_default() += 1;
    }
    json!({
        "version": 1,
        "summary": summary,
        "comments": {
            "devices": comments.0.devices.len(), "bits": comments.0.bits.len(),
            "unread": comments.0.unread,
        },
        // Not warnings: settings from a screen look like this too.
        "described_without_writer": described,
        "used_without_comment": undescribed.len(),
        "pairs_worded_differently": usual.len(),
        "pointer_writes": index.pointer_writes,
        "incomplete": unit_compare::incomplete(ir),
        "findings": findings,
    })
}

/// Whether the next finding goes on the same printed line: the neighbour
/// device without a comment, used in the same block.
fn together(one: &Value, two: &Value) -> bool {
    let number = |finding: &Value| {
        let name = finding["devices"][0].as_str()?;
        let found = device::parse(name)?;
        Some((found.area.to_owned(), found.address))
    };
    let block = |finding: &Value| {
        let place = &finding["places"][0];
        (place["program"].clone(), place["block"].clone())
    };
    let near = match (number(one), number(two)) {
        (Some(a), Some(b)) => a.0 == b.0 && (1..=2).contains(&b.1.saturating_sub(a.1)),
        _ => false,
    };
    near && one["comments"] == json!([])
        && one["comments"] == two["comments"]
        && one["doubt"] == two["doubt"]
        && block(one) == block(two)
}

fn render(report: &Value) -> String {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let count = |value: &Value| value.as_array().map_or(0, Vec::len);
    let comments = &report["comments"];
    let mut out = format!(
        "デバイスコメント {} 件（ビット {} 件、照らしていない種類 {} 件）\n",
        comments["devices"], comments["bits"], comments["unread"]
    );
    for (category, title) in CATEGORIES {
        out += &format!("\n【{title}】{} 件\n", report["summary"][category]);
        let found = report["findings"].as_array().into_iter().flatten();
        let found: Vec<_> = found
            .filter(|finding| finding["category"] == category)
            .collect();
        for group in found.chunk_by(|one, two| together(one, two)) {
            let finding = group[0];
            let list = |name: &str| -> Vec<String> {
                finding[name]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(text)
                    .collect()
            };
            let (devices, comments) = (list("devices"), list("comments"));
            let heads: Vec<_> = devices
                .iter()
                .enumerate()
                .map(|(at, device)| match comments.get(at) {
                    Some(comment) => format!("{device}「{comment}」"),
                    None => device.clone(),
                })
                .collect();
            let doubt = match finding["doubt"].as_str() {
                Some("indexed_write") => {
                    "（要確認: この種類の番地に、インデックス付きの書込みがある）"
                }
                Some(_) => "（要確認: 近くの番地に、範囲の分からない書込みがある）",
                None => "",
            };
            let last = match group {
                [_, .., last] => {
                    let last = text(&last["devices"][0]);
                    format!(" 〜 {last}（{} 点。下は最初の 1 点）", group.len())
                }
                _ => String::new(),
            };
            out += &format!("- {}{last}{doubt}\n", heads.join(" ⇔ "));
            for place in finding["places"]
                .as_array()
                .into_iter()
                .flatten()
                .take(SHOWN)
            {
                let access = match place["access"].as_str() {
                    Some("read") => "読む",
                    Some("write") => "書く",
                    _ => "使う",
                };
                out += &format!(
                    "    {access} {}／{} {}: {}\n",
                    text(&place["program"]),
                    text(&place["block"]),
                    text(&place["place"]),
                    text(&place["text"])
                );
            }
            let places = count(&finding["places"]);
            if places > SHOWN {
                out += &format!("    ほか {} か所（JSON に全部）\n", places - SHOWN);
            }
        }
    }
    out += &format!(
        "\n参考: コメントはあるが書く回路が無い番地 {} 点（画面などから書く設定値も入る。JSON に一覧）、\
         コメントの無い使用番地 {} 点\n",
        count(&report["described_without_writer"]),
        report["used_without_comment"]
    );
    if report["pointer_writes"].as_u64().unwrap_or(0) > 0 {
        out += &format!(
            "\n注意: 間接指定（@）の書込みが {} か所あります。書き先は、番地を取り出した命令（ADRSET）の番地だけを数えています\n",
            report["pointer_writes"]
        );
    }
    out += &unit_compare::render_incomplete(report);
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
    if comments.0.devices.is_empty() && comments.0.bits.is_empty() {
        return Err("このプロジェクトにはデバイスコメントがありません".into());
    }
    let (raw, ir) = gx3sim_reader::convert(&project, &options)?;
    let names = gx3sim_reader::symbol_names(&project)?;
    let report = check(&ir, &raw, comments, &names);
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
