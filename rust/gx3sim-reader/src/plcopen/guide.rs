//! The order of work from a PLCopen XML project to a converted GX3 that was compared with it.
//! Everything is kept in one folder under fixed names, so the state of each step comes from the
//! files themselves and the same command shows what is left.
use super::{
    build_skeleton,
    gx3_write::{check_bodies, pair_cpu, readback_files},
    read_xml, read_xml_for_gx3, schedule, skeleton,
    structs::parse_pous_for_gx3,
    write_standard, Node, ReadbackHashes,
};
use crate::{archive::Archive, tree::Tree, Result};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// The screens were followed with this version and these CPUs.
const SCREEN_VERSION: &str = "1.130L";
const CPUS: [(&str, &str); 2] = [("R04CPU", "R04"), ("R08ENCPU", "R08EN")];

pub const TITLE: &str = "# PLCopen XMLからGX3を作る手順\n";
const TEMPLATE: [&str; 2] = ["template-standard.gx3", "template-compressed.gx3"];
const FORMAT: [&str; 2] = ["format-standard.gx3", "format-compressed.gx3"];
const SKELETON: [&str; 2] = ["skeleton-standard.gx3", "skeleton-compressed.gx3"];
const BODIES: &str = "bodies.gx3";
const CONVERTED: &str = "converted.gx3";
const CASE: &str = "compare-case.json";
const COMPARISON: &str = "comparison.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    NotDone,
    /// Written by this tool; a project saved by GX Works3 has not shown it yet.
    Written,
    /// Read back from the files, and as asked.
    Verified,
    Different,
    /// Cannot be read from the files, so it stays open until someone looks.
    CheckOnScreen,
}

impl State {
    fn label(self) -> &'static str {
        match self {
            Self::NotDone => "未設定",
            Self::Written => "書込み済み（GX Works3での確認待ち）",
            Self::Verified => "照合済み",
            Self::Different => "違う",
            Self::CheckOnScreen => "画面で確認",
        }
    }
}

#[derive(Debug, Serialize)]
pub struct File {
    pub name: &'static str,
    /// None while the file is not there.
    pub sha256: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Step {
    pub title: &'static str,
    /// Whether it is done on the screens of GX Works3, by a person or by an AI.
    pub on_screen: bool,
    pub actions: Vec<String>,
    pub files: Vec<File>,
    pub state: State,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Route {
    /// This tool writes the project tree and the ST, LD and FBD bodies.
    Skeleton,
    /// GX Works3 imports the XML itself.
    Import,
}

#[derive(Debug, Serialize)]
pub struct Guide {
    pub cpu: &'static str,
    pub xml: PathBuf,
    pub xml_sha256: String,
    pub folder: PathBuf,
    pub screen_names_from: &'static str,
    pub route: Route,
    /// Why this tool cannot write the project, when GX Works3 has to import it.
    pub route_reason: Option<String>,
    pub steps: Vec<Step>,
}

/// What a check found: a state, and why it is not a better one.
type Found = (State, Option<String>);

fn different(reason: impl Into<String>) -> Found {
    (State::Different, Some(reason.into()))
}

struct Folder<'a>(&'a Path);

impl Folder<'_> {
    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
    fn has(&self, names: &[&str]) -> bool {
        names.iter().all(|name| self.path(name).is_file())
    }
    fn files(&self, names: &[&'static str]) -> Result<Vec<File>> {
        names.iter().map(|&name| Ok(File { name, sha256: self.sha256(name)? })).collect()
    }
    fn sha256(&self, name: &str) -> Result<Option<String>> {
        match std::fs::read(self.path(name)) {
            Ok(bytes) => Ok(Some(hex::encode(Sha256::digest(bytes)))),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!("{name}: {error}")),
        }
    }
    /// The two saves of one project, for the CPU that was asked for.
    fn pair(&self, [standard, compressed]: [&str; 2], cpu: &str) -> Result<Tree> {
        let tree = Tree::open(&self.path(compressed)).map_err(|error| format!("{compressed}: {error}"))?;
        let archive = Archive::open(&self.path(standard)).map_err(|error| format!("{standard}: {error}"))?;
        same_cpu(pair_cpu(&archive, &tree)?, cpu)?;
        Ok(tree)
    }
    /// Whether a file of this tool is what it writes now from the files before it.
    fn generated(&self, name: &str, bytes: Result<Vec<u8>>) -> Found {
        match (bytes, std::fs::read(self.path(name))) {
            (Err(reason), _) => different(reason),
            (Ok(_), Err(_)) => (State::NotDone, None),
            (Ok(new), Ok(old)) if new == old => (State::Written, None),
            _ => different("今のXMLと入力のGX3から作るものと違います。消してから作り直してください"),
        }
    }
}

fn same_cpu(own: &str, cpu: &str) -> Result<()> {
    if own != cpu {
        return Err(format!("CPUが{own}です（指定は{cpu}）"));
    }
    Ok(())
}

pub fn guide(xml: &Path, folder: &Path, cpu: &str) -> Result<Guide> {
    let &(cpu, unit) = CPUS
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(cpu))
        .ok_or("CPUには R04CPU か R08ENCPU を指定してください")?;
    if !folder.is_dir() {
        return Err(format!("作業フォルダーがありません: {}", folder.display()));
    }
    // The steps are followed from other folders, and in the dialogs of GX Works3.
    let (xml, folder) = (&absolute(xml)?, &absolute(folder)?);
    let (root, raw) = read_xml(xml)?;
    let unsupported = (|| {
        read_xml_for_gx3(xml)?;
        let pous = parse_pous_for_gx3(&root, true)?;
        schedule(&root)?;
        skeleton::check(&root, &pous)?;
        check_bodies(&root, &pous)
    })()
    .err();
    let work = Folder(folder);
    let (route, steps) = match unsupported {
        None => (Route::Skeleton, skeleton_steps(xml, &work, cpu, unit)?),
        Some(_) => (Route::Import, import_steps(xml, &root, &work, cpu, unit)?),
    };
    Ok(Guide {
        cpu,
        xml: xml.to_owned(),
        xml_sha256: hex::encode(Sha256::digest(raw)),
        folder: folder.to_owned(),
        screen_names_from: SCREEN_VERSION,
        route,
        route_reason: unsupported,
        steps,
    })
}

fn absolute(path: &Path) -> Result<PathBuf> {
    std::path::absolute(path).map_err(|error| format!("{}: {error}", path.display()))
}

/// A path as an argument in PowerShell, which reads nothing inside single quotes. It takes the
/// curly ones for the same mark, and two of them for one that belongs to the text.
fn argument(path: &Path) -> String {
    let mut text = String::from("'");
    for character in path.display().to_string().chars() {
        text.push(character);
        if matches!(character, '\'' | '\u{2018}'..='\u{201b}') {
            text.push(character);
        }
    }
    text + "'"
}

/// A path as it is typed or pasted into a dialog.
fn quoted(path: &Path) -> String {
    let path = path.display().to_string();
    format!("\"{}\"", if cfg!(windows) { path.replace('/', "\\") } else { path })
}

fn command(name: &str, paths: &[PathBuf]) -> String {
    let paths: Vec<_> = paths.iter().map(|path| argument(path)).collect();
    format!("次を実行します。\n\n   ```powershell\n   {} {name} {}\n   ```\n", program(), paths.join(" "))
}

/// The program that shows the steps is the one to run, whether it is on the PATH or not.
fn program() -> String {
    std::env::current_exe().map_or_else(|_| "gx3sim".to_owned(), |path| format!("& {}", argument(&path)))
}

fn save_as(work: &Folder, name: &str) -> String {
    format!("「プロジェクト」→「名前を付けて保存」で {} に保存します。", quoted(&work.path(name)))
}

fn file_size(size: &str) -> String {
    format!(
        "ナビゲーションの一番上の「プロジェクト」を選びます。「プロジェクト」→「データ操作」→「プロパティ」の「ファイルサイズ」を「{size}」にして「OK」を押し、確認に「はい」と答えます。その場で保存されます。"
    )
}

fn new_project(unit: &str) -> String {
    format!("「プロジェクト」→「新規作成」で、シリーズ「RCPU」、機種「{unit}」、プログラム言語「ラダー」を選び、「OK」を押します。「ユニットを追加します。」と出たら、「ユニットラベル：使用しない」になっていることを見て「OK」を押します（違うときは「設定変更」で変えます）。")
}

const CONVERT: &str = "「変換」→「全変換」を選んで「OK」を押します。全変換（再割付）が要ると表示されたら「はい」を押します。";
const ERRORS: &str = "出力の画面の「Error」と「Warning」の件数を見ます。";

fn skeleton_steps(xml: &Path, work: &Folder, cpu: &str, unit: &str) -> Result<Vec<Step>> {
    let mut steps = Vec::new();
    let mut add = |title, on_screen, actions, files: &[&'static str], (state, reason): Found| -> Result<State> {
        steps.push(Step { title, on_screen, actions, files: work.files(files)?, state, reason });
        Ok(state)
    };
    // A step is only looked at once the ones it builds on are right.
    let after = |ready: bool, look: &dyn Fn() -> Found| if ready { look() } else { (State::NotDone, None) };

    let template = after(work.has(&TEMPLATE), &|| match work.pair(TEMPLATE, cpu) {
        Err(reason) => different(reason),
        Ok(tree) if !tree.programs.is_empty() => {
            different("プログラムが残っています。ナビゲーションの「プログラム」の下を消して保存し直してください")
        }
        Ok(_) => (State::Verified, None),
    });
    let template = add("空のひな形を作る", true, vec![
        "同じCPUと構成のひな形が既にあれば、この2つの名前で写して、次の手順へ進みます。".into(),
        new_project(unit),
        "ナビゲーションの「プログラム」→「スキャン」の下の「MAIN」を右クリックし、「データ削除」で消します。確認には「はい」と答えます。".into(),
        "ユニットの構成とCPUパラメータが決まっていれば、ここで設定します。CPUパラメータの一部は `--write-cpu-settings` で書くか、`--cpu-settings-guide` で手順を出せます。".into(),
        save_as(work, TEMPLATE[0]),
        save_as(work, TEMPLATE[1]),
        file_size("圧縮"),
    ], &TEMPLATE, template)?;

    let format = after(work.has(&FORMAT), &|| match work.pair(FORMAT, cpu) {
        Err(reason) => different(reason),
        Ok(_) => (State::Verified, None),
    });
    let format = add("書式見本を用意する", true, vec![
        format!("書式見本は、ST・ラダー・FBD/LDのプログラム・FB・ファンクションが1つずつある{cpu}のプロジェクトです。既にあれば、この2つの名前で写します。"),
        "別のCPUの見本しか無ければ、その写しをGX Works3で開き、「プロジェクト」→「機種/動作モード変更」でCPUを変えます。元のファイルには上書きしません。".into(),
        save_as(work, FORMAT[0]),
        save_as(work, FORMAT[1]),
        file_size("圧縮"),
    ], &FORMAT, format)?;

    let paths = [TEMPLATE[0], TEMPLATE[1], FORMAT[0], FORMAT[1]].map(|name| work.path(name));
    let build = after(template == State::Verified && format == State::Verified, &|| {
        let bytes = build_skeleton(xml, &paths[0], &paths[1], &paths[2], &paths[3]).map(|(bytes, _)| bytes);
        work.generated(SKELETON[1], bytes)
    });
    let build = saved_later(build, work, SKELETON[0]);
    let mut arguments = vec![xml.to_owned()];
    arguments.extend(paths);
    arguments.push(work.path(SKELETON[1]));
    let has_skeleton = matches!(build.0, State::Written | State::Verified);
    // GX Works3 saved the skeleton when its standard save has the sheets and the order of the XML.
    let bodies = (has_skeleton && work.has(&[SKELETON[0]]))
        .then(|| write_standard(xml, &work.path(SKELETON[0]), &work.path(SKELETON[1])).map(|(bytes, _)| bytes));
    let saved = matches!(bodies, Some(Ok(_)));
    let build = if saved { (State::Verified, None) } else { build };
    add("プロジェクトの骨組みを作る", false, vec![command("--build-plcopen-skeleton", &arguments)], &[SKELETON[1]], build)?;

    let standard = match &bodies {
        None => (State::NotDone, None),
        Some(Ok(_)) => (State::Verified, None),
        Some(Err(reason)) => different(reason.clone()),
    };
    add("骨組みを標準形式で保存する", true, vec![
        format!("GX Works3で {} を開きます。", quoted(&work.path(SKELETON[1]))),
        "ナビゲーションの「プログラム」と「FB/FUN」を開き、XMLのプログラム・FB・ファンクションが並んでいることを見ます。".into(),
        save_as(work, SKELETON[0]),
        file_size("標準"),
    ], &[SKELETON[0]], standard)?;

    let written = match bodies {
        Some(Ok(bytes)) => work.generated(BODIES, Ok(bytes)),
        _ => (State::NotDone, None),
    };
    let pair = [work.path(CONVERTED), work.path(SKELETON[1])];
    // The bodies are easily saved over in GX Works3 after the conversion. The converted project is
    // read back against the XML itself, so it does not need the file it came from any more.
    let converted = after(saved && work.has(&[CONVERTED]), &|| {
        let read = Archive::open(&pair[0])
            .and_then(|archive| archive.require_converted())
            .and_then(|()| readback_files(xml, &pair[0], &pair[1]).map_err(|error| match error.pou {
                Some(pou) => format!("{pou}: {}", error.reason),
                None => error.reason,
            }));
        match read {
            Err(reason) => different(reason),
            Ok(_) => (State::Verified, None),
        }
    });
    let (written, converted) = match (written.0, converted.0) {
        (_, State::Verified) => ((State::Verified, None), converted),
        (State::Written, _) => (written, converted),
        // What the conversion got wrong is only of use once the bodies are right.
        _ => (written, (State::NotDone, None)),
    };
    add("本文を書き込む", false, vec![command("--write-plcopen-bodies", &[
        xml.to_owned(), work.path(SKELETON[0]), work.path(SKELETON[1]), work.path(BODIES),
    ])], &[BODIES], written)?;

    let is_converted = converted.0 == State::Verified;
    add("全変換して保存する", true, vec![
        format!("GX Works3で {} を開きます。", quoted(&work.path(BODIES))),
        CONVERT.into(),
        format!("{}上書き保存ではなく、この名前で保存します。", save_as(work, CONVERTED)),
    ], &[CONVERTED], converted)?;
    add("全変換の結果を見る", true, vec![
        ERRORS.into(),
        "エラーが0件でないときは、XMLを直して骨組みからやり直します。警告は1件ずつ内容を確かめます。GX3の回路は手で直しません。".into(),
    ], &[], (State::CheckOnScreen, Some("件数はGX3に残りません".into())))?;

    let hashes = match (work.sha256(CONVERTED)?, work.sha256(SKELETON[1])?) {
        (Some(standard), Some(compressed)) if is_converted => Some(ReadbackHashes {
            xml: hex::encode(Sha256::digest(std::fs::read(xml).map_err(|error| error.to_string())?)),
            standard,
            compressed,
        }),
        _ => None,
    };
    let compared = match &hashes {
        Some(hashes) if work.has(&[COMPARISON]) => comparison(work, hashes),
        _ => (State::NotDone, None),
    };
    let case = quoted(&work.path(CASE));
    add("XMLの試走と比べる", false, vec![
        if work.has(&[CASE]) {
            format!("試験定義 {case} はもうあります。入力・スキャン数・見る番地・期待値が、試したい内容になっていることを見ます。")
        } else {
            format!("入力・スキャン数・見る番地・期待値を書いた試験定義を {case} に置きます。`\"sha256\": {{}}` も書いておきます（値は次のコマンドが入れます）。")
        },
        format!("今のファイルのSHA-256を、試験定義の `sha256` に入れます。GX3を作り直したときも、もう一度行います。{}", command("--set-compare-hashes", &[
            xml.to_owned(), work.path(CONVERTED), work.path(SKELETON[1]), work.path(CASE),
        ])),
        command("--compare-plcopen", &[
            xml.to_owned(), work.path(CONVERTED), work.path(SKELETON[1]), work.path(CASE), work.path(COMPARISON),
        ]),
        "「照合済み」は、XMLとGX3の試走が期待値と一致したことです。どちらも同じ実行器なので、PLCと同じ動きかは、GX Works3のシミュレータか実機で確かめます。".into(),
    ], &[CASE, COMPARISON], compared)?;
    Ok(steps)
}

/// A skeleton that is already saved in the standard form stays `Written` until that save is read.
fn saved_later(found: Found, work: &Folder, standard: &str) -> Found {
    match found {
        (State::Written, None) if !work.has(&[standard]) => {
            (State::Written, Some("標準形式で保存したGX3を読むと、照合済みになります".into()))
        }
        found => found,
    }
}

/// The recorded comparison, when it belongs to the files that are here now.
fn comparison(work: &Folder, hashes: &ReadbackHashes) -> Found {
    let read = || -> Result<serde_json::Value> {
        let bytes = std::fs::read(work.path(COMPARISON)).map_err(|error| error.to_string())?;
        serde_json::from_slice(&bytes).map_err(|error| format!("{COMPARISON}: {error}"))
    };
    let report = match read() {
        Ok(report) => report,
        Err(reason) => return different(reason),
    };
    let current = serde_json::json!(hashes);
    let case = work.sha256(CASE).ok().flatten();
    if report["readback"]["sha256"] != current || case.is_none() || report["definition_sha256"].as_str() != case.as_deref() {
        return different("今のファイルを比べた結果ではありません。手順の2から、もう一度行ってください");
    }
    if report["status"] != "matched" {
        return different(format!("一致していません: {}", report["first_failure"]));
    }
    (State::Verified, Some("一致（実行器内）".into()))
}

fn languages(node: &Node, found: &mut Vec<String>) {
    if node.tag == "BodyContent" {
        found.extend(node.attrs.get("type").cloned());
    }
    node.children.iter().for_each(|child| languages(child, found));
}

fn import_steps(xml: &Path, root: &Node, work: &Folder, cpu: &str, unit: &str) -> Result<Vec<Step>> {
    let mut found = Vec::new();
    languages(root, &mut found);
    let drawn = found.iter().any(|language| language != "ST");
    let converted = if !work.has(&[CONVERTED]) {
        (State::NotDone, None)
    } else {
        let read = Archive::open(&work.path(CONVERTED)).and_then(|archive| {
            same_cpu(&format!("{}CPU", archive.unit), cpu)?;
            archive.require_converted()
        });
        match read {
            Err(reason) => different(reason),
            Ok(()) => (State::CheckOnScreen, Some("取り込んだ内容がXMLと同じかは、GX3からは確かめていません".into())),
        }
    };
    let mut import = vec![
        "「プロジェクト」→「ファイルをインポート」→「IEC61131-10 XML形式」を選びます。".into(),
        format!("{} を選びます。確認の画面で、新しいプロジェクトなら「プロジェクト上のデータ名重複時処理」はそのまま、同じ名前のデータがあるときは「置換」にして、「はい」を押します。XMLから消したラベルやプログラムは、取り込んでも消えないので手で消します。", quoted(xml)),
        "ナビゲーションの「プログラム」「FB/FUN」と、「ラベル」の下の「グローバルラベル」「構造体」を開き、XMLの内容が並んでいることを見ます。".into(),
    ];
    if drawn {
        import.push("**XMLにラダーかFBDの本文があります。** GX Works3のインポートでは「読み込めないXML要素'BodyContent'があります。」と警告が出て、そのプログラム・FB・ファンクションは入らないので、画面で作ります。".into());
    }
    let step = |title, actions, files: &[&'static str], (state, reason): Found| -> Result<Step> {
        Ok(Step { title, on_screen: true, actions, files: work.files(files)?, state, reason })
    };
    let look = |reason: &str| (State::CheckOnScreen, Some(reason.to_owned()));
    Ok(vec![
        step("プロジェクトを作る", vec![
            "同じCPUと構成のプロジェクトがあれば、その写しを開きます。無ければ、次のとおり作ります。".into(),
            new_project(unit),
            "新しく作ったときは、ナビゲーションの「プログラム」→「スキャン」の下の「MAIN」を右クリックし、「データ削除」で消します。確認には「はい」と答えます。".into(),
            "ユニットの構成とCPUパラメータが決まっていれば、ここで設定します。".into(),
        ], &[], look("保存したGX3では、次の手順とまとめて確かめます"))?,
        step("XMLを取り込む", import, &[], look("取り込んだ内容は画面で見ます"))?,
        step("実行の種類と順番を合わせる", vec![
            format!("「パラメータ」→「{cpu}」→「CPUパラメータ」→「プログラム設定」で、実行種別と実行順がXMLと同じことを見ます。"),
        ], &[], look("XMLの実行順と見比べます"))?,
        step("全変換して保存する", vec![CONVERT.into(), ERRORS.into(), save_as(work, CONVERTED)], &[CONVERTED], converted)?,
        step("試走で比べる", vec![
            format!("XMLと、保存した {} を同じ条件で試走し、見る番地の値を比べます。このXMLは `--compare-plcopen` に対応していません。", quoted(&work.path(CONVERTED))),
        ], &[], look("自動では比べられません"))?,
    ])
}

impl Guide {
    /// The steps as they are kept in `file`, with the command that brings them up to date.
    pub fn markdown(&self, file: &Path) -> String {
        let mut text = format!(
            "{TITLE}\n- CPU: {}\n- XML: `{}`\n- XMLのSHA-256: `{}`\n- 作業フォルダー: `{}`\n- 画面の名前: GX Works3 {} で確かめたもの\n",
            self.cpu, self.xml.display(), self.xml_sha256, self.folder.display(), self.screen_names_from
        );
        if let Some(reason) = &self.route_reason {
            text += &format!(
                "- 進め方: GX Works3にXMLを取り込みます。骨組みと本文の書込みは、このXMLに対応していません（{}）\n",
                reason.replace('\n', " ")
            );
        } else {
            text += "- 進め方: 骨組みと本文をgx3simが書き、GX Works3では保存と全変換だけをします\n";
        }
        text += "\n「アプリ」はgx3simのコマンド、「画面」はGX Works3での操作です。手順を1つ終えるごとに、次でこの手順を出し直すと、状態が変わります。\n\n```powershell\n";
        text += &format!(
            "{} --plcopen-guide {} {} {} {}\n```\n",
            program(), argument(&self.xml), argument(&self.folder), self.cpu, argument(&absolute(file).unwrap_or_else(|_| file.to_owned()))
        );
        text += "\n| 番号 | 手順 | どこで | 状態 |\n|---|---|---|---|\n";
        for (at, step) in self.steps.iter().enumerate() {
            let place = if step.on_screen { "画面" } else { "アプリ" };
            text += &format!("| {} | {} | {place} | {} |\n", at + 1, step.title, step.state.label());
        }
        let next = self.steps.iter().position(|step| matches!(step.state, State::NotDone | State::Different));
        text += &match next {
            Some(at) => format!("\n**次にすること: {}. {}**\n", at + 1, self.steps[at].title),
            None => "\n**残っているのは、「画面で確認」の手順だけです。**\n".into(),
        };
        for (at, step) in self.steps.iter().enumerate() {
            text += &format!("\n## {}. {}\n\n状態: {}", at + 1, step.title, step.state.label());
            if let Some(reason) = &step.reason {
                text += &format!("（{}）", reason.replace('\n', " "));
            }
            text += "\n\n";
            for (at, action) in step.actions.iter().enumerate() {
                text += &format!("{}. {action}\n", at + 1);
            }
            if !step.files.is_empty() {
                text += "\n| ファイル | SHA-256 |\n|---|---|\n";
                for file in &step.files {
                    match &file.sha256 {
                        Some(hash) => text += &format!("| {} | `{hash}` |\n", file.name),
                        None => text += &format!("| {} | まだありません |\n", file.name),
                    }
                }
            }
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ST: &str = "D100 := D101 / 4;";

    fn xml(st: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
<Project xmlns="www.iec.ch/public/TC65SC65BWG7TF10" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" schemaVersion="1.000">
<Types><GlobalNamespace><Program name="Main1"><MainBody><BodyContent xsi:type="ST"><ST>{st}</ST></BodyContent></MainBody></Program></GlobalNamespace></Types>
<Instances><Configuration name="C"><Resource name="FileA" resourceTypeName="prgFile"><AddData><Data name="http://www.mitsubishielectric.com/xml/ResourceExecutionType" handleUnknown="implementation"><ResourceExecutionType type="scan" /></Data></AddData><ProgramInstance name="Main1" typeName="pou" evaluationOrder="1" /></Resource></Configuration></Instances>
</Project>"#
        )
    }

    fn in_folder(name: &str, st: &str, look: impl Fn(&Path, &Path)) {
        let folder = std::env::temp_dir().join(format!("gx3-guide-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let source = folder.join("source.xml");
        std::fs::write(&source, xml(st)).unwrap();
        look(&source, &folder);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn an_empty_folder_has_every_step_left() {
        in_folder("empty", ST, |source, folder| {
            let shown = guide(source, folder, "r04cpu").unwrap();
            assert_eq!((shown.cpu, shown.route, shown.steps.len()), ("R04CPU", Route::Skeleton, 8));
            assert!(shown.steps.iter().all(|step| step.state != State::Verified && step.state != State::Written));
            assert_eq!(shown.steps[0].state, State::NotDone);
            assert!(shown.markdown(&folder.join("steps.md")).starts_with(TITLE));
            assert!(guide(source, folder, "R04ENCPU").is_err());
            assert!(guide(source, &folder.join("missing"), "R04CPU").is_err());
        });
    }

    #[test]
    fn a_wrong_file_is_different_and_holds_back_the_steps_after_it() {
        in_folder("wrong", ST, |source, folder| {
            for name in TEMPLATE.iter().chain(&SKELETON).chain(&[BODIES, CONVERTED]) {
                std::fs::write(folder.join(name), "not a project").unwrap();
            }
            let shown = guide(source, folder, "R04CPU").unwrap();
            assert_eq!(shown.steps[0].state, State::Different);
            assert!(shown.steps[0].reason.is_some());
            assert!(shown.steps[1..].iter().all(|step| !matches!(step.state, State::Verified | State::Written)));
        });
    }

    #[test]
    fn a_drawing_this_tool_cannot_write_is_found_before_the_templates_are_made() {
        let source = |name: &str, id: u32| {
            format!(r#"<FbdObject xsi:type="DataSource" identifier="{name}"><ConnectionPointOut connectionPointOutId="{id}"/></FbdObject>"#)
        };
        let link = |id: u32| format!(r#"<ConnectionPointIn><Connection refConnectionPointOutId="{id}"/></ConnectionPointIn>"#);
        let drawing = |block: &str| {
            format!(
                r#"<BodyContent xsi:type="FBD"><Network evaluationOrder="1">{}{}<FbdObject xsi:type="Block" typeName="{block}"><InputVariables><InputVariable parameterName="IN1">{}</InputVariable><InputVariable parameterName="IN2">{}</InputVariable></InputVariables><OutputVariables><OutputVariable parameterName="{block}"><ConnectionPointOut connectionPointOutId="3"/></OutputVariable></OutputVariables></FbdObject><FbdObject xsi:type="DataSink" identifier="D102">{}</FbdObject></Network></BodyContent>"#,
                source("D100", 1), source("D101", 2), link(1), link(2), link(3)
            )
        };
        in_folder("drawing", ST, |path, folder| {
            let st = format!(r#"<BodyContent xsi:type="ST"><ST>{ST}</ST></BodyContent>"#);
            std::fs::write(path, xml(ST).replace(&st, &drawing("ADD"))).unwrap();
            assert_eq!(guide(path, folder, "R04CPU").unwrap().route, Route::Skeleton);
            std::fs::write(path, xml(ST).replace(&st, &drawing("SUB"))).unwrap();
            let shown = guide(path, folder, "R04CPU").unwrap();
            assert_eq!(shown.route, Route::Import);
            assert!(shown.route_reason.unwrap().contains("SUB"));
        });
    }

    const ODD: &str = "a b 日本 $test `n 'one' \u{2019}two";

    #[test]
    fn the_commands_hold_whole_paths_as_plain_text() {
        in_folder(ODD, ST, |source, folder| {
            let text = guide(source, folder, "R04CPU").unwrap().markdown(&folder.join("steps.md"));
            let folder = folder.display().to_string().replace('\'', "''").replace('\u{2019}', "\u{2019}\u{2019}");
            for name in ["source.xml", "skeleton-compressed.gx3", "bodies.gx3", "steps.md"] {
                let whole = format!("'{folder}{}{name}'", std::path::MAIN_SEPARATOR);
                assert!(text.contains(&whole), "{whole}");
            }
        });
        let relative = guide(Path::new("Cargo.toml"), Path::new("."), "R04CPU").unwrap_err();
        assert!(!relative.contains("作業フォルダー"), "{relative}");
        assert!(absolute(Path::new("Cargo.toml")).unwrap().is_absolute());
    }

    #[cfg(windows)]
    #[test]
    fn powershell_reads_the_same_path() {
        in_folder(&format!("{ODD} shell"), ST, |source, _| {
            // Only .NET, because Windows PowerShell started from PowerShell 7 may not find its own modules.
            let command = format!("[Console]::Out.Write([IO.File]::ReadAllText({}))", argument(source));
            let output = std::process::Command::new("powershell").args(["-NoProfile", "-Command", &command]).output().unwrap();
            assert_eq!(output.stdout, std::fs::read(source).unwrap(), "{}", String::from_utf8_lossy(&output.stderr));
        });
    }

    #[test]
    fn a_program_this_tool_cannot_write_is_imported_by_gx_works3() {
        in_folder("import", "D100 := D101 MOD 4;", |source, folder| {
            let shown = guide(source, folder, "R08ENCPU").unwrap();
            assert_eq!(shown.route, Route::Import);
            assert!(shown.route_reason.is_some());
            assert!(shown.markdown(&folder.join("steps.md")).contains("IEC61131-10 XML形式"));
            assert!(shown.steps.iter().all(|step| step.state != State::Verified));
        });
    }
}
