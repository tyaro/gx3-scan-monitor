//! List the instructions, functions and FBs of the GX Works3 libraries and
//! say which of them the simulator has registered.
use gx3sim_reader::library_catalog::{entries, Entry};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const NOTE: &str = "「仮登録」は、試走で動かせる形が 1 つ以上あることだけを表します。GX Works3 や実機と同じ動きかは確かめていません。登録は CPU によらず、CPU 番号は、その CPU で使える名前を選ぶだけです。\n「照合あり」は、印（* は GX Works3 の CPU シミュレータ、** は実機）を付けた形だけを、根拠の見本の CPU と値で比べたことを表します。ほかの形・入力・CPU では確かめていません。";

/// Results compared with GX Works3 or a PLC. A row is here only when the
/// compared values change if that form is broken.
#[derive(Deserialize)]
struct Evidence {
    records: BTreeMap<String, Record>,
    rows: Vec<EvidenceRow>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    method: Method,
    cpu: String,
    /// Not every record says which version it was.
    gx_works3: Option<String>,
    projects: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tree_from: Option<String>,
    check: String,
    /// The compared values, where the check reads them from a file.
    #[serde(skip_serializing_if = "Option::is_none")]
    expected: Option<String>,
    /// The files as they were when the forms were broken. A change means that
    /// the comparison has to be made again (`check_instruction_evidence.mjs`).
    sha256: BTreeMap<String, String>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Method {
    #[serde(rename = "gxworks3-simulator")]
    GxWorks3Simulator,
    Plc,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EvidenceRow {
    library: Library,
    name: String,
    language: String,
    types: String,
    /// The operand types compared, where `types` is only the name (`BMOV` in ST).
    operands: Option<String>,
    /// The records, each with a compared device that is wrong if the form is broken.
    records: BTreeMap<String, String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Library {
    Instruction,
    Standard,
}

fn evidence() -> &'static Evidence {
    static EVIDENCE: OnceLock<Evidence> = OnceLock::new();
    EVIDENCE.get_or_init(|| {
        serde_json::from_str(include_str!("instruction_evidence.json")).expect("valid instruction evidence")
    })
}

/// The registered operand types, by language.
type Forms = BTreeMap<&'static str, BTreeSet<String>>;

struct Row {
    kind: &'static str,
    library: Library,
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
        let library = if standard { Library::Standard } else { Library::Instruction };
        Self { kind, library, name: entry.name, forms, variants }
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
        let compared = evidence()
            .rows
            .iter()
            .filter(|row| row.library == self.library && row.name == self.name)
            .filter(|row| forms.get(row.language.as_str()).is_some_and(|types| types.contains(&row.types)))
            .collect();
        Some(View { row: self, library_names, forms, compared })
    }
}

struct View<'a> {
    row: &'a Row,
    library_names: Vec<&'a str>,
    forms: Forms,
    /// The forms that were compared, with their records.
    compared: Vec<&'static EvidenceRow>,
}

impl View<'_> {
    fn state(&self) -> &'static str {
        match (self.forms.is_empty(), self.compared.is_empty()) {
            (true, _) => "未登録",
            (false, true) => "仮登録",
            (false, false) => "照合あり",
        }
    }

    /// The strongest comparison of one form.
    fn method(&self, language: &str, types: &str) -> Option<Method> {
        self.compared_rows(language, types)
            .flat_map(|row| row.records.keys())
            .map(|id| evidence().records[id].method)
            .max()
    }

    fn compared_rows<'b>(&'b self, language: &'b str, types: &'b str) -> impl Iterator<Item = &'static EvidenceRow> + 'b {
        self.compared.iter().copied().filter(move |row| row.language == language && row.types == types)
    }

    /// One form as text, with the mark of its comparison.
    fn marked(&self, language: &str, types: &str) -> String {
        let mark = match self.method(language, types) {
            Some(Method::Plc) => "**",
            Some(Method::GxWorks3Simulator) => "*",
            None => return types.to_owned(),
        };
        let operands: Vec<_> =
            self.compared_rows(language, types).filter_map(|row| row.operands.as_deref()).collect();
        if operands.is_empty() { format!("{types}{mark}") } else { format!("{types}[{}]{mark}", operands.join(" / ")) }
    }

    fn json(&self) -> Value {
        json!({
            "kind": self.row.kind, "name": self.row.name, "library_names": self.library_names,
            "state": self.state(), "forms": self.forms,
            "compared": self.compared.iter().map(|row| json!({
                "language": row.language, "types": row.types, "operands": row.operands, "records": row.records,
            })).collect::<Vec<_>>(),
        })
    }

    fn line(&self) -> String {
        let forms: Vec<_> = self
            .forms
            .iter()
            .map(|(language, types)| {
                let types: Vec<_> = types
                    .iter()
                    .filter(|types| !types.is_empty())
                    .map(|types| self.marked(language, types))
                    .collect();
                if types.is_empty() { (*language).to_owned() } else { format!("{language}: {}", types.join(" / ")) }
            })
            .collect();
        format!("{}\t{}\t{}\t{}", self.row.kind, self.row.name, self.state(), forms.join("; "))
    }
}

/// The number of each kind in each state.
fn count(views: &[View]) -> BTreeMap<&'static str, BTreeMap<&'static str, usize>> {
    let mut counts = BTreeMap::<_, BTreeMap<_, _>>::new();
    for view in views {
        *counts.entry(view.row.kind).or_default().entry(view.state()).or_default() += 1;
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
            let document = json!({ "note": NOTE, "cpu_id": cpu, "records": evidence().records, "rows": views.iter().map(View::json).collect::<Vec<_>>() });
            let text = serde_json::to_string_pretty(&document).map_err(|error| error.to_string())?;
            write_new(&output, &(text + "\n"))?;
        }
        println!("種類\t名前\t状態\t言語と型");
        for view in &views {
            println!("{}", view.line());
        }
        println!();
    }
    println!("CPU番号\t種類\t照合あり\t仮登録\t未登録\t合計");
    for id in cpu.map_or(known, |cpu| [cpu].into()) {
        let views: Vec<_> = rows.iter().filter_map(|row| row.on(id)).collect();
        for (kind, states) in count(&views) {
            let [compared, registered, missing] =
                ["照合あり", "仮登録", "未登録"].map(|state| states.get(state).copied().unwrap_or_default());
            println!("{id}\t{kind}\t{compared}\t{registered}\t{missing}\t{}", compared + registered + missing);
        }
    }
    println!("{NOTE}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compared_forms_are_registered_and_have_records() {
        for evidence in &evidence().rows {
            let entry = Entry {
                name: evidence.name.clone(),
                library_names: [(evidence.name.clone(), BTreeSet::from([1]))].into(),
                fb: evidence.language == "FB",
            };
            let row = Row::new(entry, evidence.library == Library::Standard);
            let found = row.on(1).unwrap();
            let method = found.method(&evidence.language, &evidence.types);
            assert!(method.is_some(), "{} {} {}", evidence.name, evidence.language, evidence.types);
            assert_eq!(found.state(), "照合あり");
        }
        let used: BTreeSet<_> = evidence().rows.iter().flat_map(|row| row.records.keys()).collect();
        assert_eq!(used, evidence().records.keys().collect());
    }
}
