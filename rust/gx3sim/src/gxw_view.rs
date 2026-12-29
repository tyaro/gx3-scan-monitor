//! Shows the parts, the ST bodies and the labels of a GX Works2 project (`.gxw`).
use gx3sim_reader::gxw::{self, Label, Language, Part, Project};
use std::fmt::Write;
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
            show(part.ok_or_else(|| format!("部品 {name} がありません。"))?)
        }
        None => list(&project),
    };
    if let Some(output) = json_path {
        save(&path, Path::new(&output), &project)?;
    }
    print!("{text}");
    Ok(())
}

/// The project itself must stay as it is, however its path is written.
fn save(source: &Path, output: &Path, project: &Project) -> Result<(), String> {
    let is_project = output
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("gxw"));
    let same = match (source.canonicalize(), output.canonicalize()) {
        (Ok(source), Ok(output)) => source == output,
        _ => false,
    };
    if is_project || same {
        return Err("JSON の出力先に、GX Works2 のプロジェクトは選べません。".into());
    }
    let text = serde_json::to_string_pretty(project).map_err(|error| error.to_string())?;
    std::fs::write(output, text)
        .map_err(|error| format!("{} に書けません: {error}", output.display()))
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
                writeln!(out, "  {}: {}、{labels}{used}", part.name, language(part))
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

fn show(part: &Part) -> String {
    if let Some(hidden) = part.hidden {
        return format!("{}: {}\n", part.name, hidden.reason());
    }
    let mut out = format!("{}: {}\n", part.name, language(part));
    match &part.labels {
        Some(labels) => {
            let _ = writeln!(out, "ラベル: {} 件", labels.len());
            for label in labels {
                let _ = writeln!(out, "  {}", line(label));
            }
        }
        None => out.push_str("ラベルは読めません。\n"),
    }
    match (part.language, &part.st) {
        (_, Some(text)) => {
            let _ = writeln!(out, "本文:\n{}", text.trim_end());
        }
        (Some(Language::Ladder), None) => out.push_str("本文: ラダーの中身はまだ読めません。\n"),
        _ => out.push_str("本文は読めません。\n"),
    }
    out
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
            text.contains("  FbCount: ST、ラベル 7 件、FB として使用\n"),
            "{text}"
        );
        assert!(text.contains("構造体 stItem: メンバー 6 件\n"), "{text}");
        assert!(!text.contains("読めなかった項目"), "{text}");
        let text = show(&project.parts[1]);
        assert!(text.contains("  VAR_INPUT iStep: INT := 0\n"), "{text}");
        assert!(
            text.contains("本文:\n") && text.contains("oDone := oCnt >= 50;"),
            "{text}"
        );

        let ladder = gxw::open(&sample("gxw-ladder.gxw")).unwrap();
        assert!(show(&ladder.parts[0]).contains("ラダーの中身はまだ読めません"));
    }

    #[test]
    fn shows_only_the_name_of_a_hidden_part() {
        let mut project = gxw::open(&sample("gxw-struct-fb.gxw")).unwrap();
        // The reader leaves the contents out. If they were here, they would not be shown.
        project.parts[1].hidden = Some(gxw::Hidden::BlockPassword);
        let reason = "FbCount: 保護されています（ブロックパスワード）\n";
        assert_eq!(show(&project.parts[1]), reason);
        assert!(list(&project).contains(&format!("  {reason}")));
    }

    #[test]
    fn never_writes_over_a_project() {
        let folder = tempfile::tempdir().unwrap();
        let source = folder.path().join("copy.bin");
        std::fs::copy(sample("gxw-ladder.gxw"), &source).unwrap();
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
        for output in [source.clone(), folder.path().join("other.GXW")] {
            assert!(run(arguments(&output)).unwrap_err().contains("選べません"));
        }
        assert_eq!(std::fs::read(&source).unwrap(), before);
        assert!(!folder.path().join("other.GXW").exists());

        let output = folder.path().join("out.json");
        run(arguments(&output)).unwrap();
        let report: serde_json::Value =
            serde_json::from_slice(&std::fs::read(output).unwrap()).unwrap();
        assert_eq!(report["parts"][0]["language"], "ladder");
    }
}
