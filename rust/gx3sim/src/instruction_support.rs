//! List the instructions, functions and FBs of the GX Works3 libraries and
//! say which of them the simulator has registered.
use gx3sim_reader::library_catalog::{entries, Entry};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::PathBuf;

const NOTE: &str = "「仮登録」は、試走で動かせる形が 1 つ以上あることだけを表します。GX Works3 や実機と同じ動きかは確かめていません。";

struct Row {
    kind: &'static str,
    entry: Entry,
    /// The registered operand types, by language.
    forms: BTreeMap<&'static str, BTreeSet<String>>,
}

impl Row {
    fn new(entry: Entry, standard: bool) -> Self {
        let kind = match (standard, entry.fb) {
            (true, true) => "汎用FB",
            (true, false) => "汎用FUN",
            // S. and SP. are the process control instructions of the CPU.
            (false, _) => match entry.name.split_once('.') {
                Some((prefix, _)) if !matches!(prefix, "S" | "SP") => "専用命令",
                _ => "命令",
            },
        };
        let mut forms = BTreeMap::new();
        if standard && entry.fb {
            if gx3sim_engine::support::library_fb(&entry.name) {
                forms.insert("FB", BTreeSet::from([String::new()]));
            }
        } else {
            let st = if standard {
                gx3sim_engine::support::st_function(&entry.name)
                    .into_iter()
                    .map(|(inputs, result)| format!("{}→{result}", inputs.join(",")))
                    .collect()
            } else {
                entry.library_names.iter().filter(|name| gx3sim_engine::support::st_instruction(name)).cloned().collect()
            };
            forms.insert("ST", st);
            let fbd = if standard {
                gx3sim_reader::support::fbd_function(&entry.name)
            } else {
                let names = entry.library_names.iter();
                names.flat_map(|name| gx3sim_reader::support::fbd_instruction(&entry.name, name)).collect()
            };
            forms.insert("FBD", fbd);
            if !standard {
                forms.insert("LD", gx3sim_reader::support::ld(&entry.name));
                if gx3sim_reader::support::sfc(&entry.name) {
                    forms.insert("SFC", BTreeSet::from([String::new()]));
                }
            }
            forms.retain(|_, types: &mut BTreeSet<String>| !types.is_empty());
        }
        Self { kind, entry, forms }
    }

    fn state(&self) -> &'static str {
        if self.forms.is_empty() { "未登録" } else { "仮登録" }
    }

    fn json(&self) -> Value {
        json!({
            "kind": self.kind, "name": self.entry.name, "library_names": self.entry.library_names,
            "cpu_ids": self.entry.cpus, "state": self.state(), "forms": self.forms,
        })
    }
}

/// The registered and the total number of each kind.
fn count<'a>(rows: impl Iterator<Item = &'a Row>) -> BTreeMap<&'static str, (usize, usize)> {
    let mut counts = BTreeMap::new();
    for row in rows {
        let (registered, total) = counts.entry(row.kind).or_insert((0, 0));
        *registered += usize::from(!row.forms.is_empty());
        *total += 1;
    }
    counts
}

pub fn run(mut args: impl Iterator<Item = OsString>) -> Result<(), String> {
    let mut libraries = Vec::new();
    let (mut cpu, mut output) = (None, None);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--cpu") => {
                let text = crate::project_input::argument("--cpu", &mut args)?;
                cpu = Some(text.parse::<i64>().map_err(|_| "--cpu には、ライブラリの CPU 番号を指定してください")?);
            }
            Some("--json") => {
                output = Some(PathBuf::from(args.next().ok_or("--json の出力先を指定してください")?));
            }
            Some(flag) if flag.starts_with("--") => return Err(format!("不明な指定です: {flag}")),
            _ => libraries.push(PathBuf::from(arg)),
        }
    }
    if !(1..=2).contains(&libraries.len()) {
        return Err("MlibDB.db と、要るときは SlibDB.db を、この順に指定してください".into());
    }
    let mut rows = Vec::new();
    for (index, library) in libraries.iter().enumerate() {
        rows.extend(entries(library, index == 1)?.into_iter().map(|entry| Row::new(entry, index == 1)));
    }
    let known: BTreeSet<i64> = rows.iter().flat_map(|row| row.entry.cpus.iter().copied()).collect();
    if let Some(cpu) = cpu {
        if !known.contains(&cpu) {
            return Err(format!("CPU 番号 {cpu} はライブラリにありません（あるもの: {known:?}）"));
        }
        rows.retain(|row| row.entry.cpus.contains(&cpu));
    }
    if let Some(output) = output {
        let document = json!({ "note": NOTE, "cpu_id": cpu, "rows": rows.iter().map(Row::json).collect::<Vec<_>>() });
        let text = serde_json::to_string_pretty(&document).map_err(|error| error.to_string())?;
        std::fs::write(&output, text + "\n").map_err(|error| format!("{} に書けません: {error}", output.display()))?;
    }
    if cpu.is_some() {
        println!("種類\t名前\t状態\t言語と型");
        for row in &rows {
            let forms: Vec<_> = row
                .forms
                .iter()
                .map(|(language, types)| {
                    let types: Vec<_> = types.iter().filter(|types| !types.is_empty()).map(String::as_str).collect();
                    if types.is_empty() { (*language).to_owned() } else { format!("{language}: {}", types.join(" / ")) }
                })
                .collect();
            println!("{}\t{}\t{}\t{}", row.kind, row.entry.name, row.state(), forms.join("; "));
        }
        println!();
    }
    println!("CPU番号\t種類\t仮登録\t未登録\t合計");
    for id in cpu.map_or(known, |cpu| [cpu].into()) {
        for (kind, (registered, total)) in count(rows.iter().filter(|row| row.entry.cpus.contains(&id))) {
            println!("{id}\t{kind}\t{registered}\t{}\t{total}", total - registered);
        }
    }
    println!("{NOTE}");
    Ok(())
}
