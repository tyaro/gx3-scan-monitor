//! Shows the parts, the bodies and the labels of a GX Works2 project (`.gxw`).
use gx3sim_reader::gxw::{self, Content, Kind, Label, Language, Part, Project};
use std::fmt::Write;
use std::io::Write as _;
use std::path::{Path, PathBuf};

const USAGE: &str = "gx3sim --read-gxw <GXW> [--part <部品>] [--json <出力.json>]";

pub(crate) fn run(args: impl Iterator<Item = std::ffi::OsString>) -> Result<(), String> {
    let (mut project, mut part, mut json_path) = (None, None, None);
    let mut args = args;
    while let Some(arg) = args.next() {
        let target = match arg.to_str() {
            Some("--part") => &mut part,
            Some("--json") => &mut json_path,
            Some(option) if option.starts_with("--") => return Err(USAGE.into()),
            _ if project.is_none() => {
                project = Some(PathBuf::from(arg));
                continue;
            }
            _ => return Err(USAGE.into()),
        };
        if target.replace(args.next().ok_or(USAGE)?).is_some() {
            return Err(USAGE.into());
        }
    }
    let path = project.ok_or(USAGE)?;
    let project = gxw::open(&path)?;
    let text = match part {
        Some(name) => {
            let name = name.to_str().ok_or(USAGE)?;
            let part = project.parts.iter().find(|part| part.name == name);
            show(
                &project,
                part.ok_or_else(|| format!("部品 {name} がありません。"))?,
            )
        }
        None => list(&project),
    };
    if let Some(output) = json_path {
        save(Path::new(&output), &project)?;
    }
    print!("{text}");
    Ok(())
}

/// Only a new file is written, so no other name of the project can be written over.
fn save(output: &Path, project: &Project) -> Result<(), String> {
    let text = serde_json::to_string_pretty(project).map_err(|error| error.to_string())?;
    let error = |error| format!("{} に書けません: {error}", output.display());
    let mut file = std::fs::File::create_new(output).map_err(error)?;
    file.write_all(text.as_bytes()).map_err(error)
}

fn language(part: &Part) -> &'static str {
    match part.language {
        Some(Language::St) => "ST",
        Some(Language::Ladder) => "ラダー",
        None => "読めません",
    }
}

fn list(project: &Project) -> String {
    let mut out = format!("SHA-256: {}\n", project.sha256);
    if project.user_management {
        out.push_str("ユーザ管理: あり（部品の中身・グローバルラベル・構造体は表示しません）\n");
    }
    if project.security_check {
        out.push_str("セキュリティチェック: 有効にして保存\n");
    }
    let _ = writeln!(out, "部品: {} 件", project.parts.len());
    for part in &project.parts {
        let _ = match (part.hidden, &part.labels) {
            (Some(hidden), _) => writeln!(out, "  {}: {}", part.name, hidden.reason()),
            (None, labels) => {
                let labels = match labels {
                    Some(labels) => format!("ラベル {} 件", labels.len()),
                    None => "ラベルは読めません".into(),
                };
                let used = if part.used_as_fb {
                    "、FB として使用"
                } else {
                    ""
                };
                let kind = match part.kind {
                    Some(Kind::Program) => "プログラム、",
                    Some(Kind::FunctionBlock) => "FB、",
                    None => "",
                };
                let language = language(part);
                writeln!(out, "  {}: {kind}{language}、{labels}{used}", part.name)
            }
        };
    }
    for group in &project.global_labels {
        let _ = writeln!(
            out,
            "グローバルラベル {}: {} 件",
            group.name,
            group.labels.len()
        );
    }
    for structure in &project.structures {
        let _ = writeln!(
            out,
            "構造体 {}: メンバー {} 件",
            structure.name,
            structure.members.len()
        );
    }
    if !project.problems.is_empty() {
        let _ = writeln!(out, "読めなかった項目: {} 件", project.problems.len());
        for problem in &project.problems {
            let _ = writeln!(
                out,
                "  {}（項目 {}）: {}",
                problem.item, problem.id, problem.message
            );
        }
    }
    out
}

fn show(project: &Project, part: &Part) -> String {
    if let Some(hidden) = part.hidden {
        return format!("{}: {}\n", part.name, hidden.reason());
    }
    let mut out = format!("{}: {}\n", part.name, language(part));
    let mut problems = project.problems_of(part).peekable();
    if problems.peek().is_some() {
        out.push_str("【注意】読めなかった所があります。下の内容は、この部品の全部ではないことがあります。\n");
        for problem in problems {
            let _ = writeln!(out, "  {}: {}", problem.item, problem.message);
        }
    }
    match &part.labels {
        Some(labels) => {
            let _ = writeln!(out, "ラベル: {} 件", labels.len());
            for label in labels {
                let _ = writeln!(out, "  {}", line(label));
            }
        }
        None => out.push_str("ラベルは読めません。\n"),
    }
    match (&part.ladder, &part.st) {
        (_, Some(text)) => {
            let _ = writeln!(out, "本文:\n{}", text.trim_end());
        }
        (Some(rows), None) => {
            let _ = writeln!(out, "本文: {} 行", rows.len());
            for row in rows {
                let step = row.step.map(|step| step.to_string()).unwrap_or_default();
                let _ = writeln!(out, "{step:>6}  {}", ladder_row(&row.content));
            }
        }
        _ => out.push_str("本文は読めません。\n"),
    }
    out
}

fn ladder_row(content: &Content) -> String {
    let (name, operands) = match content {
        Content::Statement { text } => return format!("（文）{text}"),
        Content::Note { text } => return format!("（ノート）{text}"),
        Content::Instruction { name, operands } => (name.clone(), operands),
        Content::Unknown {
            bytes, operands, ..
        } => (format!("?{bytes}"), operands),
    };
    let words = std::iter::once(&name).chain(operands);
    words.map(String::as_str).collect::<Vec<_>>().join(" ")
}

fn line(label: &Label) -> String {
    let mut out = format!("{} {}: {}", label.class, label.name, label.data_type);
    if !label.initial.is_empty() {
        let _ = write!(out, " := {}", label.initial);
    }
    if !label.device.is_empty() {
        let _ = write!(out, " [{}]", label.device);
    }
    if !label.comment.is_empty() {
        let _ = write!(out, " // {}", label.comment);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    fn sample(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../samples")
            .join(name)
    }

    #[test]
    fn lists_the_parts_and_shows_one() {
        let project = gxw::open(&sample("gxw-struct-fb.gxw")).unwrap();
        let text = list(&project);
        assert!(
            text.contains("  FbCount: FB、ST、ラベル 7 件、FB として使用\n"),
            "{text}"
        );
        assert!(text.contains("構造体 stItem: メンバー 6 件\n"), "{text}");
        assert!(!text.contains("読めなかった項目"), "{text}");
        let text = show(&project, &project.parts[1]);
        assert!(text.contains("  VAR_INPUT iStep: INT := 0\n"), "{text}");
        assert!(
            text.contains("本文:\n") && text.contains("oDone := oCnt >= 50;"),
            "{text}"
        );

        let ladder = gxw::open(&sample("gxw-ladder-forms.gxw")).unwrap();
        let text = show(&ladder, &ladder.parts[0]);
        assert!(
            text.contains("本文: 89 行\n     0  （文）ブロック1 STATEMENT\n    12  LD X0\n"),
            "{text}"
        );
    }

    #[test]
    fn tells_that_a_part_was_not_read_to_the_end() {
        // The length after `LD X0` of the ladder is broken, 43 rows are after it.
        let mut bytes = std::fs::read(sample("gxw-ladder-basic.gxw")).unwrap();
        let row = [3, 0x20, 3, 4, 0x90, 100, 4];
        let places = bytes.windows(row.len()).enumerate();
        let places = places.filter(|(_, bytes)| *bytes == row);
        let places = places.map(|(at, _)| at).collect::<Vec<_>>();
        assert!(!places.is_empty());
        bytes[places[0] + 2] = 9;
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("broken.gxw");
        std::fs::write(&path, bytes).unwrap();
        let project = gxw::open(&path).unwrap();
        let text = show(&project, &project.parts[0]);
        assert!(text.contains("【注意】読めなかった所があります"), "{text}");
        assert!(text.contains("バイト目から先を読めません"), "{text}");
        assert!(text.contains("\n     0  LD "), "{text}");

        // A part that was read whole has no such line, whatever is wrong with others.
        let mut project = gxw::open(&sample("gxw-struct-fb.gxw")).unwrap();
        project.problems.push(gxw::Problem {
            item: "FbCount.Program.pou".into(),
            id: "1".into(),
            message: "読めません".into(),
        });
        assert!(!show(&project, &project.parts[0]).contains("【注意】"));
        assert!(show(&project, &project.parts[1]).contains("FbCount.Program.pou: 読めません"));
        project.parts[1].hidden = Some(gxw::Hidden::BlockPassword);
        assert!(!show(&project, &project.parts[1]).contains("読めません"));
    }

    #[test]
    fn shows_only_the_name_of_a_hidden_part() {
        let mut project = gxw::open(&sample("gxw-struct-fb.gxw")).unwrap();
        // The reader leaves the contents out. If they were here, they would not be shown.
        project.parts[1].hidden = Some(gxw::Hidden::BlockPassword);
        let reason = "FbCount: 保護されています（ブロックパスワード）\n";
        assert_eq!(show(&project, &project.parts[1]), reason);
        assert!(list(&project).contains(&format!("  {reason}")));
    }

    #[test]
    fn never_writes_over_a_project() {
        let folder = tempfile::tempdir().unwrap();
        let source = folder.path().join("copy.bin");
        std::fs::copy(sample("gxw-ladder-forms.gxw"), &source).unwrap();
        let before = std::fs::read(&source).unwrap();
        let arguments = |output: &Path| {
            let output = output.as_os_str().to_owned();
            [
                source.clone().into_os_string(),
                OsString::from("--json"),
                output,
            ]
            .into_iter()
        };
        // Another name of the same file has a path of its own.
        let linked = folder.path().join("linked.json");
        std::fs::hard_link(&source, &linked).unwrap();
        for output in [&source, &linked] {
            assert!(run(arguments(output)).unwrap_err().contains("書けません"));
        }
        assert_eq!(std::fs::read(&source).unwrap(), before);

        let output = folder.path().join("out.json");
        run(arguments(&output)).unwrap();
        let report: serde_json::Value =
            serde_json::from_slice(&std::fs::read(output).unwrap()).unwrap();
        assert_eq!(report["parts"][0]["language"], "ladder");
    }
}
