//! Writes a GX Works2 project in one file (`.gxw`) without GX Works2.
//!
//! The programs, the FBs, the labels and the structures are written new. The CPU and
//! its parameters come from an empty project that GX Works2 made: the format of the
//! parameters is different for each CPU, and its list of users is not ours to make up.
//!
//! What is written is not compiled. GX Works2 says so when it opens the project, and
//! its "compile all" makes the code for the CPU.
use super::compound::Compound;
use super::ladder_write::{Counting, Labels};
use super::{catalog, compound_write, ladder_write, rows, Content, Kind, Result};
use super::{BODY, GLOBALS, LABELS, STRUCTURE};
use crate::archive::read_snapshot;
use md5::{Digest, Md5};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::Path;

/// The parts of a project, in the form that the reader gives them.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    #[serde(default, rename = "sha256")]
    _sha256: Option<String>,
    #[serde(default, rename = "user_management")]
    _user_management: bool,
    #[serde(default, rename = "security_check")]
    _security_check: bool,
    /// What the reader could not read. A project with any is not whole.
    #[serde(default)]
    problems: Vec<serde::de::IgnoredAny>,
    parts: Vec<InputPart>,
    #[serde(default)]
    global_labels: Vec<InputLabels>,
    #[serde(default)]
    structures: Vec<InputStructure>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct InputPart {
    name: String,
    #[serde(default)]
    kind: Kind,
    #[serde(default)]
    hidden: Option<serde::de::IgnoredAny>,
    #[serde(default, rename = "language")]
    _language: Option<serde::de::IgnoredAny>,
    #[serde(default)]
    st: Option<String>,
    #[serde(default)]
    ladder: Option<Vec<InputRow>>,
    #[serde(default)]
    labels: Vec<InputLabel>,
    #[serde(default, rename = "used_as_fb")]
    _used_as_fb: bool,
}

/// `"MOV K5 D0"`, or the row that the reader gives.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum InputRow {
    Line(String),
    Row(Content),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct InputLabels {
    name: String,
    labels: Vec<InputLabel>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct InputLabel {
    name: String,
    data_type: String,
    #[serde(default)]
    class: Option<String>,
    #[serde(default)]
    device: String,
    #[serde(default)]
    address: String,
    #[serde(default)]
    member_devices: Vec<String>,
    #[serde(default)]
    initial: Option<String>,
    #[serde(default)]
    comment: String,
    #[serde(default)]
    remark: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct InputStructure {
    name: String,
    members: Vec<InputMember>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct InputMember {
    name: String,
    data_type: String,
    #[serde(default)]
    initial: Option<String>,
    #[serde(default)]
    comment: String,
}

fn number(value: u32) -> [u8; 4] {
    value.to_le_bytes()
}

/// The length counts the end mark.
fn text(value: &str) -> Vec<u8> {
    let units = value.encode_utf16().chain([0]).collect::<Vec<_>>();
    let mut bytes = number(units.len() as u32).to_vec();
    bytes.extend(units.iter().flat_map(|unit| unit.to_le_bytes()));
    bytes
}

/// The time of an item: the year, the month, the day of the week, the day, the
/// time of the day and the milliseconds.
struct Time {
    iso: String,
    bytes: [u8; 16],
}

impl Time {
    /// From `2027-01-03T04:20:00.1+09:00`.
    fn new(iso: &str) -> Result<Self> {
        let bad = || format!("空のプロジェクトの日時を読めません（{iso}）。");
        let fields = iso
            .get(..19)
            .ok_or_else(bad)?
            .split(['-', 'T', ':'])
            .map(|field| field.parse::<u16>().ok())
            .collect::<Option<Vec<_>>>()
            .ok_or_else(bad)?;
        let &[year, month @ 1..=12, day @ 1..=31, hour, minute, second] = &fields[..] else {
            return Err(bad());
        };
        // Sakamoto's way to the day of the week. Sunday is 0.
        let shift = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4][usize::from(month) - 1];
        let from = u32::from(year) - u32::from(month < 3);
        let week = (from + from / 4 - from / 100 + from / 400 + shift + u32::from(day)) % 7;
        let mut bytes = [0; 16];
        let fields = [year, month, week as u16, day, hour, minute, second, 0];
        for (place, field) in bytes.chunks_exact_mut(2).zip(fields) {
            place.copy_from_slice(&field.to_le_bytes());
        }
        Ok(Self {
            iso: iso.into(),
            bytes,
        })
    }

    fn head(&self) -> Vec<u8> {
        let mut bytes = [text(""), text("")].concat();
        bytes.extend([1, 0, 10, 0, 0, 0, 0, 0]);
        bytes.extend([number(2), number(1), number(1)].concat());
        bytes.extend([0, 0]);
        bytes.extend(self.bytes);
        bytes.extend(number(0));
        bytes
    }
}

/// The names that a type can have, and the ones that are declared.
struct Names<'a> {
    structures: BTreeMap<&'a str, usize>,
    fbs: BTreeSet<&'a str>,
}

const LIBRARY_FBS: [&str; 3] = ["CTU", "R_TRIG", "TON"];

/// `ARRAY [0..1,0..2] OF INT` as the number of its elements and the element.
fn array(data_type: &str) -> Result<(Option<u32>, &str)> {
    let Some(rest) = data_type.strip_prefix("ARRAY") else {
        return Ok((None, data_type));
    };
    let bad = || format!("配列の型 {data_type} を読めません");
    let (ranges, element) = rest
        .trim_start()
        .strip_prefix('[')
        .and_then(|rest| rest.split_once("] OF "))
        .ok_or_else(bad)?;
    let mut count = 1_u32;
    for range in ranges.split(',') {
        let (low, high) = range.split_once("..").ok_or_else(bad)?;
        let low = low.trim().parse::<i32>().map_err(|_| bad())?;
        let high = high.trim().parse::<i32>().map_err(|_| bad())?;
        let size = high.checked_sub(low).and_then(|size| size.checked_add(1));
        let size = size.filter(|size| *size > 0).ok_or_else(bad)?;
        count = count.checked_mul(size as u32).ok_or_else(bad)?;
    }
    Ok((Some(count), element))
}

const STRUCTURE_TYPE: u32 = 9;
const FB_TYPE: u32 = 15;

impl Names<'_> {
    /// The number of the type, and the value it begins with.
    fn plain(&self, name: &str) -> Result<(u32, &'static str)> {
        Ok(match name {
            "BOOL" => (1, "FALSE"),
            "INT" => (2, "0"),
            "DINT" => (3, "0"),
            "WORD" => (4, "0"),
            "DWORD" => (5, "0"),
            "REAL" => (6, "0.0"),
            "TIME" => (7, "T#0s"),
            "TIMER" => (11, ""),
            "COUNTER" => (13, ""),
            "LREAL" => (16, "0.0"),
            _ if name
                .strip_prefix("STRING[")
                .and_then(|rest| rest.strip_suffix(']'))
                .is_some_and(|size| size.parse::<u8>().is_ok_and(|size| size > 0)) =>
            {
                (8, "''")
            }
            _ if self.structures.contains_key(name) => (STRUCTURE_TYPE, ""),
            _ if self.fbs.contains(name) || LIBRARY_FBS.contains(&name) => (FB_TYPE, ""),
            _ => return Err(format!("型 {name} は書けません")),
        })
    }

    fn kind(&self, data_type: &str) -> Result<Vec<u8>> {
        let (count, element) = array(data_type)?;
        let (code, _) = self.plain(element)?;
        let named = matches!(code, STRUCTURE_TYPE | FB_TYPE);
        Ok([
            number(u32::from(count.is_some())).to_vec(),
            number(code).to_vec(),
            text(if named { element } else { "" }),
        ]
        .concat())
    }

    fn initial(&self, data_type: &str) -> Result<String> {
        let (count, element) = array(data_type)?;
        let (_, value) = self.plain(element)?;
        Ok(match count {
            Some(count) if !value.is_empty() => format!("[{count}({value})]"),
            _ => value.into(),
        })
    }

    fn label(&self, label: &InputLabel, place: u32, global: bool) -> Result<Vec<u8>> {
        let bad = |message: String| format!("ラベル {}: {message}", label.name);
        identifier(&label.name)?;
        let class = match (label.class.as_deref(), global) {
            (None | Some("VAR"), false) => 1,
            (Some("VAR_CONSTANT"), false) => 2,
            (Some("VAR_INPUT"), false) => 3,
            (Some("VAR_OUTPUT"), false) => 4,
            (Some("VAR_IN_OUT"), false) => 5,
            (Some("VAR_RETAIN"), false) => 10,
            (None | Some("VAR_GLOBAL"), true) => 8,
            (Some("VAR_GLOBAL_CONSTANT"), true) => 9,
            (Some(other), _) => return Err(bad(format!("クラス {other} は、ここに書けません"))),
        };
        if !label.member_devices.iter().all(String::is_empty) {
            return Err(bad("メンバーごとのデバイスは書けません".into()));
        }
        if !global && !(label.device.is_empty() && label.address.is_empty()) {
            return Err(bad("デバイスは、グローバルラベルだけに書けます".into()));
        }
        let (count, element) = array(&label.data_type).map_err(bad)?;
        let address = match (&label.device[..], &label.address[..]) {
            ("", "") => String::new(),
            ("", _) => return Err(bad("アドレスだけは書けません。デバイスが要ります".into())),
            (_, "") => address(&label.device, element).ok_or_else(|| {
                bad(format!(
                    "{} の IEC のアドレスが分かりません。address に書いてください",
                    label.device
                ))
            })?,
            (_, address) => address.into(),
        };
        let mut bytes = [text(&label.name), text(&label.data_type)].concat();
        bytes.extend(number(class));
        bytes.extend([text(&label.device), text(&address)].concat());
        match (self.structures.get(element), count) {
            (None, _) => bytes.extend(number(0)),
            (Some(_), _) if !label.device.is_empty() => {
                return Err(bad("構造体にデバイスは書けません".into()));
            }
            (Some(&members), None) => {
                bytes.extend([number(1), number(members as u32)].concat());
                bytes.extend(text("").repeat(members * 2));
            }
            (Some(_), Some(_)) => {
                bytes.extend(number(2));
                bytes.extend(text("").repeat(2));
                bytes.extend(number(0));
                bytes.extend(text("").repeat(2));
            }
        }
        let initial = match &label.initial {
            Some(initial) => initial.clone(),
            None => self.initial(&label.data_type).map_err(bad)?,
        };
        bytes.extend([text(&initial), text(&label.remark)].concat());
        bytes.extend(number(place));
        bytes.extend(text(&label.comment));
        bytes.extend(self.kind(&label.data_type).map_err(bad)?);
        Ok(bytes)
    }

    fn labels(&self, labels: &[InputLabel], global: bool) -> Result<Vec<u8>> {
        let mut bytes = number(labels.len() as u32).to_vec();
        for (place, label) in labels.iter().enumerate() {
            bytes.extend(self.label(label, place as u32 + 1, global)?);
        }
        Ok(bytes)
    }

    fn structure(&self, structure: &InputStructure) -> Result<Vec<u8>> {
        let mut bytes = number(structure.members.len() as u32).to_vec();
        for (place, member) in structure.members.iter().enumerate() {
            let bad = |message: String| format!("メンバー {}: {message}", member.name);
            identifier(&member.name)?;
            let (_, element) = array(&member.data_type).map_err(bad)?;
            if self.plain(element).map_err(bad)?.0 >= STRUCTURE_TYPE && element != "LREAL" {
                return Err(bad(format!("型 {element} は、構造体の中に書けません")));
            }
            let initial = match &member.initial {
                Some(initial) => initial.clone(),
                None => self.initial(&member.data_type).map_err(bad)?,
            };
            bytes.extend([text(&member.name), text(&member.data_type), text(&initial)].concat());
            bytes.extend(text(""));
            bytes.extend(number(place as u32 + 1));
            bytes.extend(text(&member.comment));
            bytes.extend(self.kind(&member.data_type).map_err(bad)?);
        }
        Ok([bytes, number(0).to_vec()].concat())
    }
}

/// The IEC address of the forms that have been seen: `%IX16` is `X10`, and `%MW0.500`
/// is a word at `D500`.
fn address(device: &str, data_type: &str) -> Option<String> {
    let bit = data_type == "BOOL";
    if let (true, Some(rest)) = (bit, device.strip_prefix(['X', 'Y'])) {
        let number = u32::from_str_radix(rest, 16).ok()?;
        let area = if device.starts_with('X') { 'I' } else { 'Q' };
        return Some(format!("%{area}X{number}"));
    }
    let decimal = |value: &str| value.parse::<u32>().ok();
    if let (true, Some(rest)) = (bit, device.strip_prefix('M')) {
        return Some(format!("%MX0.{}", decimal(rest)?));
    }
    let rest = device.strip_prefix('D')?;
    match data_type {
        "BOOL" => {
            let (word, bit) = rest.split_once('.')?;
            let bit = u32::from_str_radix(bit, 16).ok().filter(|bit| *bit < 16)?;
            Some(format!("%MX0.{}.{bit}", decimal(word)?))
        }
        "INT" | "WORD" => Some(format!("%MW0.{}", decimal(rest)?)),
        "DINT" | "DWORD" | "REAL" => Some(format!("%MD0.{}", decimal(rest)?)),
        _ => None,
    }
}

fn identifier(name: &str) -> Result<()> {
    let good = name.chars().count() <= 32
        && name.starts_with(|first: char| first.is_alphabetic() || first == '_')
        && name
            .chars()
            .all(|letter| letter.is_alphanumeric() || letter == '_');
    good.then_some(())
        .ok_or_else(|| format!("名前「{name}」は使えません。"))
}

/// The name of a program is also the name of a file in the CPU.
fn program_name(name: &str) -> Result<()> {
    let good = name.len() <= 8
        && name.starts_with(|first: char| first.is_ascii_alphabetic())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
    good.then_some(()).ok_or_else(|| {
        format!("プログラムの名前「{name}」は使えません。英字で始まる 8 文字までの英数字にしてください。")
    })
}

/// A line of a ladder. What is between quotes is one operand.
fn line(line: &str) -> Result<Content> {
    let (mut words, mut word, mut quoted) = (Vec::new(), String::new(), false);
    for letter in line.chars() {
        quoted ^= letter == '"';
        if letter.is_whitespace() && !quoted {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
        } else {
            word.push(letter);
        }
    }
    if quoted {
        return Err(format!("「{line}」の \" が閉じていません"));
    }
    words.extend((!word.is_empty()).then_some(word));
    if words.is_empty() {
        return Err("空の行があります".into());
    }
    Ok(Content::Instruction {
        name: words.remove(0),
        operands: words,
    })
}

fn body(part: &InputPart, base: &Base, labels: Labels) -> Result<Vec<u8>> {
    /// What the size of a body counts before it: itself twice and the words after.
    const BEFORE_ST: usize = 12;
    const BEFORE_LADDER: usize = 20;
    let head = base.time.head();
    let sizes = |size: usize| [number(size as u32), number(size as u32), number(1)].concat();
    match (&part.st, &part.ladder) {
        (Some(st), None) => {
            let st = text(st);
            let sizes = sizes(st.len() + BEFORE_ST);
            Ok([head, vec![0xc1], sizes, st, vec![0; 28]].concat())
        }
        (None, Some(rows)) => {
            let rows = rows
                .iter()
                .map(|row| match row {
                    InputRow::Line(text) => line(text),
                    InputRow::Row(content) => Ok(content.clone()),
                })
                .collect::<Result<Vec<_>>>()?;
            let end = Content::Instruction {
                name: "END".into(),
                operands: Vec::new(),
            };
            if (rows.last() == Some(&end)) != (part.kind == Kind::Program) {
                return Err(
                    "プログラムの回路は END で終わります。FB の回路には END を書きません".into(),
                );
            }
            let rows = ladder_write::write(&rows, labels, base.counting)?;
            let sizes = [
                sizes(rows.len() + BEFORE_LADDER),
                [number(12), number(0), number(u32::MAX)].concat(),
            ]
            .concat();
            Ok([head, vec![0x01], sizes, rows, vec![0; 24]].concat())
        }
        _ => Err("本文は、st か ladder のどちらか 1 つです".into()),
    }
}

/// The table of the calls of a project that has not been compiled.
fn call_tree() -> Vec<u8> {
    const GROUPS: [(u32, u32, &str); 10] = [
        (2, 4, "Task_Pool"),
        (1, 3, "Resource_Pool"),
        (3, 2, "Library_Pool"),
        (2, 6, "GVL_Pool"),
        (0, 10, "Global_Vars"),
        (2, 7, "SDT_Pool"),
        (1, 8, "Unreferenced Task's"),
        (1, 9, "Unreferenced POU's"),
        (2, 5, "POU_Pool"),
        (3, 0, "Project"),
    ];
    let short = |value: String| [vec![value.len() as u8], value.into_bytes()].concat();
    let mut bytes = number(GROUPS.len() as u32).to_vec();
    for (index, (kind, place, name)) in GROUPS.into_iter().enumerate() {
        if index > 0 {
            bytes.extend(number(0));
        }
        bytes.extend([number(kind), number(place)].concat());
        bytes.extend([0, 0]);
        bytes.extend(short(format!("[{name}]")));
        bytes.push(0);
    }
    bytes.extend(number(GROUPS.len() as u32 - 1));
    for (_, place, name) in &GROUPS[..GROUPS.len() - 1] {
        bytes.extend(short(format!("{place}, , , [{name}]")));
    }
    bytes.extend([0; 8]);
    bytes
}

/// No part has a password. The sixteen bytes are only different for each part.
fn block_passwords(parts: &[InputPart]) -> Vec<u8> {
    let mut bytes = [number(u32::MAX), number(1), number(parts.len() as u32)].concat();
    for part in parts {
        let name = part
            .name
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .chain([0])
            .collect::<Vec<_>>();
        bytes.extend(number(1));
        bytes.push(0);
        bytes.extend(Md5::digest(&name));
        bytes.extend(number(name.len() as u32));
        bytes.extend(name);
        bytes.extend([100, 0, 1, 0, 1, 0, 1, 0]);
        bytes.extend([0; 8]);
    }
    bytes
}

fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for group in bytes.chunks(3) {
        let whole = group
            .iter()
            .fold(0, |sum, &byte| sum << 8 | u32::from(byte));
        let whole = whole << (8 * (3 - group.len()));
        for place in 0..4 {
            out.push(if place <= group.len() {
                char::from(LETTERS[(whole >> (18 - 6 * place)) as usize & 63])
            } else {
                '='
            });
        }
    }
    out
}

/// A table in the XML that .NET saves its tables in.
fn table(set: &str, name: &str, rows: &[Vec<(&str, String)>]) -> Vec<u8> {
    let mut out = format!(
        "<diffgr:diffgram xmlns:msdata=\"urn:schemas-microsoft-com:xml-msdata\" \
         xmlns:diffgr=\"urn:schemas-microsoft-com:xml-diffgram-v1\">\r\n  <{set}>\r\n"
    );
    let version = ["iSupportVersion", "iCreateVersion"].map(|name| (name, "1".to_owned()));
    let all = rows
        .iter()
        .enumerate()
        .map(|(index, row)| (name, index, &row[..]))
        .chain([("D_DBVersion", 0, &version[..])]);
    for (place, (name, index, row)) in all.enumerate() {
        let _ = write!(
            out,
            "    <{name} diffgr:id=\"{name}{}\" msdata:rowOrder=\"{index}\" \
             diffgr:hasChanges=\"inserted\">\r\n",
            place + 1
        );
        for (field, value) in row {
            let value = value
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            let _ = match value.is_empty() {
                true => write!(out, "      <{field} />\r\n"),
                false => write!(out, "      <{field}>{value}</{field}>\r\n"),
            };
        }
        let _ = write!(out, "    </{name}>\r\n");
    }
    let _ = write!(out, "  </{set}>\r\n</diffgr:diffgram>");
    out.into_bytes()
}

/// An item of the project. One without bytes is a stream of the file itself.
struct Item {
    name: String,
    bytes: Option<Vec<u8>>,
    /// Its fields in the list, without the number, the name and the times.
    fields: [String; 7],
}

const FIELDS: [&str; 7] = [
    "bStructuredStorage",
    "iCreaterID",
    "ucProductType",
    "ucFolderType",
    "uiFolderNo",
    "ucReserve",
    "ucFileType",
];

impl Item {
    fn new(name: String, bytes: Vec<u8>, folder: u32, number: usize, file: i32) -> Self {
        let fields = [
            "true".into(),
            "0".into(),
            "1".into(),
            folder.to_string(),
            number.to_string(),
            "0".into(),
            file.to_string(),
        ];
        Self {
            name,
            bytes: Some(bytes),
            fields,
        }
    }

    /// What the compiler makes, before it has made anything.
    fn compiled(name: &str, bytes: Vec<u8>) -> Self {
        let fields = ["true", "3", "0", "0", "16842752", "0", "-64"].map(String::from);
        Self {
            name: name.into(),
            bytes: Some(bytes),
            fields,
        }
    }
}

/// The items of the empty project that are made new, or that are of its programs.
fn replaced(name: &str) -> bool {
    const NAMES: [&str; 9] = [
        "BlockPassword.bpw",
        "DeviceAssignment.dat",
        "ProgramAnalysis.dat",
        "DebugInformation.dat",
        "DebugInformation2.dat",
        "CallTree.dat",
        "CGTable.dat",
        "ESCompiler.stg",
        "ProjectStatusFlag.dat",
    ];
    const KINDS: [&str; 7] = [BODY, LABELS, GLOBALS, STRUCTURE, ".res", ".tsk", ".gpj"];
    NAMES.contains(&name) || KINDS.iter().any(|kind| name.ends_with(kind))
}

struct Base {
    /// The streams of the file that stay as they are.
    outer: BTreeMap<String, Vec<u8>>,
    items: Vec<Item>,
    time: Time,
    counting: Counting,
}

/// Takes the CPU, the parameters and the lists of users from an empty project.
fn base(bytes: &[u8]) -> Result<Base> {
    let file = Compound::new(bytes)?;
    let projects = rows(&file.stream("projectlist.xml")?, "D_Project")?;
    let [project] = &projects[..] else {
        return Err("空のプロジェクトの目録を読めません。".into());
    };
    if project.get("bUserManage").map(String::as_str) != Some("false") {
        return Err(
            "空のプロジェクトにユーザ管理が付いています。付いていないものを渡してください。".into(),
        );
    }
    if !file.stream("Project.gd2")?.is_empty() {
        return Err("空のプロジェクトがセキュリティチェックを有効にして保存されています。無効にして保存したものを渡してください。".into());
    }
    let time = Time::new(project.get("dtCreateDate").map_or("", String::as_str))?;
    let mut outer = BTreeMap::new();
    for name in [
        "user.xml",
        "securitylevel.xml",
        "projectlist.xml",
        "Project.gd2",
    ] {
        let bytes = file
            .stream(name)
            .map_err(|_| format!("空のプロジェクトに {name} がありません。GX Works2 で保存したプロジェクトを渡してください。"))?;
        outer.insert(name.to_owned(), bytes);
    }
    let list = file.stream("projectdatalist.xml")?;
    let ids = catalog(&list)?.into_iter().collect::<BTreeMap<_, _>>();
    let data = file.stream("_hdb")?;
    let inner = Compound::new(&data)?;
    let (mut items, mut settings) = (Vec::new(), None);
    for row in rows(&list, "D_Projectdata")? {
        let Some((name, id)) = row
            .get("szName")
            .and_then(|name| ids.get_key_value(name))
            .filter(|(_, id)| row.get("iID") == Some(id))
        else {
            continue;
        };
        if replaced(name) {
            continue;
        }
        let mut fields = FIELDS.map(|field| row.get(field).cloned().unwrap_or_default());
        if fields.iter().any(String::is_empty) {
            return Err(format!("空のプロジェクトの目録の {name} を読めません。"));
        }
        let bytes = if fields[0] == "true" {
            Some(inner.stream(id)?)
        } else {
            fields[0] = "false".into();
            None
        };
        if let (true, Some(bytes)) = (name.ends_with(".pji"), &bytes) {
            settings = Some(read_settings(bytes)?);
        }
        items.push(Item {
            name: name.clone(),
            bytes,
            fields,
        });
    }
    let counting = match settings {
        Some((cpu, true)) => counting(&cpu),
        Some((_, false)) => {
            return Err("空のプロジェクトは、シンプルプロジェクトで「ラベルを使用する」にチェックを入れて作ってください。".into());
        }
        None => return Err("空のプロジェクトの設定（.pji）がありません。".into()),
    };
    Ok(Base {
        outer,
        items,
        time,
        counting,
    })
}

/// `Q04UDH`, `Q06UDEH`, `Q03UD`: the Universal models but the high-speed ones.
fn counting(cpu: &str) -> Counting {
    let model = cpu.strip_prefix('Q').unwrap_or_default();
    let model = model.trim_start_matches(|letter: char| letter.is_ascii_digit());
    match model {
        "UD" | "UDH" | "UDE" | "UDEH" => Counting::Known,
        _ => Counting::Unknown,
    }
}

/// The CPU of a simple project, and whether it has labels.
fn read_settings(bytes: &[u8]) -> Result<(String, bool)> {
    let word = |at: usize| {
        let bytes = bytes.get(at..at + 4)?;
        Some(u32::from_le_bytes(bytes.try_into().ok()?))
    };
    let bad = || "空のプロジェクトの設定（.pji）を読めません。".to_owned();
    let length = word(6).ok_or_else(bad)? as usize;
    let kind = length.checked_mul(2).and_then(|size| size.checked_add(10));
    let kind = kind.filter(|_| length < 64).ok_or_else(bad)?;
    match (word(kind), word(kind + 4)) {
        (Some(1), Some(labels @ 0..=1)) => {
            let units = bytes[10..kind].chunks_exact(2);
            let units = units.map(|unit| u16::from_le_bytes([unit[0], unit[1]]));
            let cpu = String::from_utf16(&units.take_while(|unit| *unit != 0).collect::<Vec<_>>());
            Ok((cpu.map_err(|_| bad())?, labels == 1))
        }
        (Some(2), _) => Err(
            "空のプロジェクトが構造化プロジェクトです。シンプルプロジェクトを渡してください。"
                .into(),
        ),
        _ => Err(bad()),
    }
}

impl Input {
    fn check(&self) -> Result<()> {
        if !self.problems.is_empty() {
            return Err(
                "入力に「読めなかった項目」があります。全部を読めたものだけを書けます。".into(),
            );
        }
        if !self.parts.iter().any(|part| part.kind == Kind::Program) {
            return Err("プログラムが 1 つもありません。".into());
        }
        let mut names = BTreeSet::new();
        let structures = self.structures.iter().map(|structure| &structure.name);
        for name in self.parts.iter().map(|part| &part.name).chain(structures) {
            identifier(name)?;
            if !names.insert(name.to_uppercase()) {
                return Err(format!("名前「{name}」が重なっています。"));
            }
        }
        for part in &self.parts {
            if part.hidden.is_some() {
                return Err(format!(
                    "{} は中身が伏せられているので書けません。",
                    part.name
                ));
            }
            if part.kind == Kind::Program {
                program_name(&part.name)?;
            }
            unique(&part.name, &part.labels)?;
        }
        if self.global_labels.len() > 1 {
            return Err("グローバルラベルの組は 1 つだけ書けます。".into());
        }
        self.global_labels
            .iter()
            .try_for_each(|group| identifier(&group.name).and(unique(&group.name, &group.labels)))
    }

    fn items(&self, base: &Base) -> Result<Vec<Item>> {
        let time = &base.time;
        let fbs = || {
            self.parts
                .iter()
                .filter(|part| part.kind == Kind::FunctionBlock)
        };
        let names = Names {
            structures: self
                .structures
                .iter()
                .map(|structure| (&structure.name[..], structure.members.len()))
                .collect(),
            fbs: fbs().map(|part| &part.name[..]).collect(),
        };
        // An FB in a ladder is a block of rows that name its labels with `_` before.
        let ports = fbs()
            .flat_map(|part| &part.labels)
            .map(|label| format!("_{}", label.name))
            .chain(["_TRUE".into(), "_FALSE".into()])
            .collect::<BTreeSet<_>>();
        let globals = self.global_labels.iter().flat_map(|group| &group.labels);
        let globals = globals
            .map(|label| (&label.name[..], &label.device[..]))
            .collect::<BTreeMap<_, _>>();

        let mut items = Vec::new();
        let (programs, blocks): (Vec<_>, Vec<_>) = self
            .parts
            .iter()
            .partition(|part| part.kind == Kind::Program);
        for (index, part) in programs.iter().enumerate() {
            let name = &part.name;
            let end = [3, 0x34, 3];
            let code = [
                time.head(),
                number(end.len() as u32).to_vec(),
                end.to_vec(),
                vec![0; 20],
                number(1).to_vec(),
                text(name),
                [number(4), number(1)].concat(),
            ];
            items.push(Item::new(
                format!("{name}.res"),
                code.concat(),
                3,
                index + 1,
                1,
            ));
            let task = [
                time.head(),
                text("TRUE"),
                text("0"),
                [number(31), number(0), number(1)].concat(),
                text(name),
                [number(1), number(1)].concat(),
                vec![0, 0],
            ];
            items.push(Item::new(
                format!("{name}.tsk"),
                task.concat(),
                3,
                index + 1,
                2,
            ));
        }
        for structure in &self.structures {
            let bytes = names.structure(structure);
            let bytes = bytes.map_err(|error| format!("構造体 {}: {error}", structure.name))?;
            let bytes = [time.head(), bytes].concat();
            let count = items
                .iter()
                .filter(|item| item.name.ends_with(STRUCTURE))
                .count();
            let name = format!("{}{STRUCTURE}", structure.name);
            items.push(Item::new(name, bytes, 4, count, 1));
        }
        let (group, labels) = match &self.global_labels[..] {
            [group, ..] => (&group.name[..], &group.labels[..]),
            [] => ("Global1", &[][..]),
        };
        let bytes = names.labels(labels, true);
        let bytes = bytes.map_err(|error| format!("グローバルラベル {group}: {error}"))?;
        let bytes = [time.head(), bytes].concat();
        items.push(Item::new(format!("{group}{GLOBALS}"), bytes, 5, 0, 1));
        for (index, part) in programs.iter().chain(&blocks).enumerate() {
            let name = &part.name;
            let bad = |error| format!("{name}: {error}");
            let is_fb = part.kind == Kind::FunctionBlock;
            let list = names.labels(&part.labels, false).map_err(bad)?;
            let labels = [
                time.head(),
                text(name),
                vec![if is_fb { 2 } else { 0 }, 0, 0, 1],
                number(u32::from(is_fb)).to_vec(),
                text("").repeat(2),
                list,
                time.bytes.to_vec(),
                [number(0xff), number(0)].concat(),
            ];
            items.push(Item::new(
                format!("{name}{LABELS}"),
                labels.concat(),
                7,
                index + 1,
                1,
            ));
            let declared = |name: &str| {
                let local = part.labels.iter().find(|label| label.name == name);
                let global = || globals.get(name).copied();
                let port = || ports.contains(name).then_some("");
                local
                    .map(|label| &label.device[..])
                    .or_else(global)
                    .or_else(port)
            };
            let bytes = body(part, base, &declared).map_err(bad)?;
            items.push(Item::new(format!("{name}{BODY}"), bytes, 7, index + 1, 2));
        }
        items.push(Item::new(
            "BlockPassword.bpw".into(),
            block_passwords(&self.parts),
            112,
            0,
            1,
        ));
        for name in [
            "DeviceAssignment.dat",
            "ProgramAnalysis.dat",
            "DebugInformation.dat",
        ] {
            items.push(Item::compiled(name, Vec::new()));
        }
        items.push(Item::compiled("CallTree.dat", call_tree()));
        items.push(Item::compiled("CGTable.dat", vec![0; 56]));
        // Which windows are open: none.
        let view = "[App]\n\tFileVersion:\n\t\tProjectDataVersion\tTYPE_DWORD\t8\n\
                    \t\tProjectDataMinorVersion\tTYPE_DWORD\t0\n";
        let view = view.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let mut view = Item::new("Gppw2.gpj".into(), view, 0, 0, 0);
        view.fields[2] = "0".into();
        items.push(view);
        Ok(items)
    }
}

/// Labels are the same whatever the case of their letters.
fn unique(part: &str, labels: &[InputLabel]) -> Result<()> {
    let mut names = BTreeSet::new();
    match labels
        .iter()
        .find(|label| !names.insert(label.name.to_uppercase()))
    {
        Some(label) => Err(format!("{part}: ラベル {} が重なっています。", label.name)),
        None => Ok(()),
    }
}

/// The project as the bytes of a `.gxw`.
pub fn write(base_path: &Path, input: &Input) -> Result<Vec<u8>> {
    write_bytes(&read_snapshot(base_path)?, input)
}

pub(super) fn write_bytes(base_bytes: &[u8], input: &Input) -> Result<Vec<u8>> {
    input.check()?;
    let base = base(base_bytes)?;
    let mut items = input.items(&base)?;
    let Base {
        mut outer,
        items: kept,
        time,
        ..
    } = base;
    items.extend(kept);

    let (mut inner, mut list, mut history, mut rights) =
        (BTreeMap::new(), Vec::new(), Vec::new(), Vec::new());
    for (index, item) in items.into_iter().enumerate() {
        let id = (index + 1).to_string();
        let now = || time.iso.clone();
        let mut row = vec![
            ("iID", id.clone()),
            ("szName", item.name.clone()),
            ("dtCreateDate", now()),
            ("dtUpdateDate", now()),
            ("bScrapFlag", "false".into()),
        ];
        row.extend(FIELDS.into_iter().zip(item.fields));
        list.push(row);

        let mut row = vec![
            ("iID", id.clone()),
            ("iProjectdataID", id.clone()),
            ("szComment", String::new()),
            ("iEditor", "0".into()),
        ];
        match &item.bytes {
            Some(bytes) => row.extend([
                ("dtUpdateDate", now()),
                ("dtFileTimeStamp", now()),
                ("dtFileUpdateDate", now()),
                ("iFileSize", bytes.len().to_string()),
                ("szMD5val", base64(&Md5::digest(bytes))),
            ]),
            None => row.extend([("dtFileTimeStamp", now()), ("szMD5val", String::new())]),
        }
        row.push(("szProjectdataName", item.name));
        history.push(row);

        for level in ["1", "2"] {
            let mut row = vec![
                ("iID", (rights.len() + 1).to_string()),
                ("iSecuritylevelID", level.into()),
                ("iProjectdataID", id.clone()),
            ];
            let yes = |name| (name, "true".to_owned());
            row.extend(["bDataView", "bDataEdit", "bDataSave"].map(yes));
            row.push(("bScrapFlag", "false".into()));
            row.extend(["bListViewPermission", "bReadPermission", "bWritePermission"].map(yes));
            rights.push(row);
        }
        if let Some(bytes) = item.bytes {
            inner.insert(id, bytes);
        }
    }
    let tables: [(&str, &str, &str, &[_]); 7] = [
        ("projectdatalist", "DSPROJECTDATA", "D_Projectdata", &list),
        ("history", "DSHISTORY", "D_History", &history),
        (
            "dataprotection",
            "DSPROJECTDATAPROTECTION",
            "L_ProjectdataProtection",
            &rights,
        ),
        ("storedhistory", "DSHISTORY", "", &[]),
        ("checkout", "DSCHECKOUT", "", &[]),
        ("label", "DSLABEL", "", &[]),
        ("labellink", "DSLINKLABELHISTORY", "", &[]),
    ];
    for (name, set, row, rows) in tables {
        outer.insert(format!("{name}.xml"), table(set, row, rows));
    }
    outer.insert("_hdb".into(), compound_write::write(&inner)?);
    compound_write::write(&outer)
}
