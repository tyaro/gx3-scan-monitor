//! List the instructions, functions and FBs of the GX Works3 libraries and
//! say which of them the simulator has registered.
use gx3sim_reader::library_catalog::{entries, Entry};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};

const NOTE: &str = "「仮登録」は、試走で動かせる形が 1 つ以上あることだけを表します。GX Works3 や実機と同じ動きかは確かめていません。登録は CPU によらず、CPU 番号は、その CPU で使える名前を選ぶだけです。";

/// The registered operand types, by language.
type Forms = BTreeMap<&'static str, BTreeSet<String>>;

struct Row {
    kind: &'static str,
    name: String,
    /// The forms that belong to the name itself.
    forms: Forms,
    variants: Vec<Variant>,
}

/// The forms found by a library name count only for the CPUs that have it.
struct Variant {
    name: String,
    cpus: BTreeSet<i64>,
    forms: Forms,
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
        let none = || BTreeSet::from([String::new()]);
        let mut forms = Forms::new();
        if standard && entry.fb {
            if gx3sim_engine::support::library_fb(&entry.name) {
                forms.insert("FB", none());
            }
        } else if standard {
            let st = gx3sim_engine::support::st_function(&entry.name).into_iter();
            forms.insert("ST", st.map(|(inputs, result)| format!("{}→{result}", inputs.join(","))).collect());
            forms.insert("FBD", gx3sim_reader::support::fbd_function(&entry.name));
        } else {
            forms.insert("LD", gx3sim_reader::support::ld(&entry.name));
            if gx3sim_reader::support::sfc(&entry.name) {
                forms.insert("SFC", none());
            }
        }
        let variants = entry
            .library_names
            .into_iter()
            .map(|(name, cpus)| {
                let mut forms = Forms::new();
                if !standard {
                    if gx3sim_engine::support::st_instruction(&name) {
                        forms.insert("ST", [name.clone()].into());
                    }
                    forms.insert("FBD", gx3sim_reader::support::fbd_instruction(&entry.name, &name));
                }
                Variant { name, cpus, forms }
            })
            .collect();
        Self { kind, name: entry.name, forms, variants }
    }

    /// What a CPU has of this row, or nothing.
    fn on(&self, cpu: i64) -> Option<View<'_>> {
        let variants: Vec<_> = self.variants.iter().filter(|variant| variant.cpus.contains(&cpu)).collect();
        if variants.is_empty() {
            return None;
        }
        let mut forms = self.forms.clone();
        for variant in &variants {
            for (language, types) in &variant.forms {
                forms.entry(language).or_default().extend(types.iter().cloned());
            }
        }
        forms.retain(|_, types| !types.is_empty());
        let library_names = variants.iter().map(|variant| variant.name.as_str()).collect();
        Some(View { row: self, library_names, forms })
    }
}

struct View<'a> {
    row: &'a Row,
    library_names: Vec<&'a str>,
    forms: Forms,
}

impl View<'_> {
    fn state(&self) -> &'static str {
        if self.forms.is_empty() { "未登録" } else { "仮登録" }
    }

    fn json(&self) -> Value {
        json!({
            "kind": self.row.kind, "name": self.row.name, "library_names": self.library_names,
            "state": self.state(), "forms": self.forms,
        })
    }

    fn line(&self) -> String {
        let forms: Vec<_> = self
            .forms
            .iter()
            .map(|(language, types)| {
                let types: Vec<_> = types.iter().filter(|types| !types.is_empty()).map(String::as_str).collect();
                if types.is_empty() { (*language).to_owned() } else { format!("{language}: {}", types.join(" / ")) }
            })
            .collect();
        format!("{}\t{}\t{}\t{}", self.row.kind, self.row.name, self.state(), forms.join("; "))
    }
}

/// The registered and the total number of each kind.
fn count(views: &[View]) -> BTreeMap<&'static str, (usize, usize)> {
    let mut counts = BTreeMap::new();
    for view in views {
        let (registered, total) = counts.entry(view.row.kind).or_insert((0, 0));
        *registered += usize::from(!view.forms.is_empty());
        *total += 1;
    }
    counts
}

/// Write a new file. An existing one stays, as it may be a library.
fn write_new(path: &Path, text: &str) -> Result<(), String> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .and_then(|mut file| file.write_all(text.as_bytes()))
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::AlreadyExists => {
                format!("{} は既にあります。上書きしないので、新しい名前を指定してください", path.display())
            }
            _ => format!("{} に書けません: {error}", path.display()),
        })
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
    if output.is_some() && cpu.is_none() {
        return Err("--json には --cpu も指定してください".into());
    }
    let mut rows = Vec::new();
    for (index, library) in libraries.iter().enumerate() {
        rows.extend(entries(library, index == 1)?.into_iter().map(|entry| Row::new(entry, index == 1)));
    }
    let known: BTreeSet<i64> =
        rows.iter().flat_map(|row| &row.variants).flat_map(|variant| variant.cpus.iter().copied()).collect();
    if let Some(cpu) = cpu {
        if !known.contains(&cpu) {
            return Err(format!("CPU 番号 {cpu} はライブラリにありません（あるもの: {known:?}）"));
        }
        let views: Vec<_> = rows.iter().filter_map(|row| row.on(cpu)).collect();
        if let Some(output) = output {
            let document = json!({ "note": NOTE, "cpu_id": cpu, "rows": views.iter().map(View::json).collect::<Vec<_>>() });
            let text = serde_json::to_string_pretty(&document).map_err(|error| error.to_string())?;
            write_new(&output, &(text + "\n"))?;
        }
        println!("種類\t名前\t状態\t言語と型");
        for view in &views {
            println!("{}", view.line());
        }
        println!();
    }
    println!("CPU番号\t種類\t仮登録\t未登録\t合計");
    for id in cpu.map_or(known, |cpu| [cpu].into()) {
        let views: Vec<_> = rows.iter().filter_map(|row| row.on(id)).collect();
        for (kind, (registered, total)) in count(&views) {
            println!("{id}\t{kind}\t{registered}\t{}\t{total}", total - registered);
        }
    }
    println!("{NOTE}");
    Ok(())
}
