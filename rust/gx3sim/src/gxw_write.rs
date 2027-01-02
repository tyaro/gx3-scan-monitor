//! Makes a GX Works2 project (`.gxw`) from a description of its parts.
use gx3sim_reader::gxw::{self, Input};
use std::io::Write;
use std::path::PathBuf;

const USAGE: &str = "gx3sim --write-gxw <入力.json> --from <空のプロジェクト.gxw> <出力.gxw>";

pub(crate) fn run(args: impl Iterator<Item = std::ffi::OsString>) -> Result<(), String> {
    let (mut paths, mut base) = (Vec::new(), None);
    let mut args = args;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--from") if base.is_none() => {
                base = Some(PathBuf::from(args.next().ok_or(USAGE)?));
            }
            Some(option) if option.starts_with("--") => return Err(USAGE.into()),
            _ => paths.push(PathBuf::from(arg)),
        }
    }
    let ([input, output], Some(base)) = (&paths[..], base) else {
        return Err(USAGE.into());
    };
    // Before the work, and again when the file is made.
    if output.exists() {
        return Err(format!("{} は既にあります。", output.display()));
    }
    let text = std::fs::read_to_string(input)
        .map_err(|error| format!("{} を読めません: {error}", input.display()))?;
    let project = serde_json::from_str::<Input>(text.trim_start_matches('\u{feff}'))
        .map_err(|error| format!("{} の形が違います: {error}", input.display()))?;
    let bytes = gxw::write(&base, &project)?;
    // Only a new file is written, so neither of the inputs can be written over.
    let error = |error| format!("{} に書けません: {error}", output.display());
    let mut file = std::fs::File::create_new(output).map_err(error)?;
    file.write_all(&bytes).map_err(error)?;
    println!(
        "{} を書きました。まだコンパイルしていません。GX Works2 で開いて「全コンパイル」をしてください。",
        output.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(args: &[&std::ffi::OsStr]) -> String {
        run(args.iter().map(|arg| arg.to_os_string())).unwrap_err()
    }

    #[test]
    fn needs_a_base_and_a_new_file() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name);
        std::fs::write(path("in.json"), r#"{"parts": []}"#).unwrap();
        std::fs::write(path("old.gxw"), "old").unwrap();
        let (input, old, new) = (path("in.json"), path("old.gxw"), path("new.gxw"));
        let from = std::ffi::OsStr::new("--from");
        let usage = refused(&[input.as_ref(), new.as_ref()]);
        assert!(usage.contains("--from"), "{usage}");
        let error = refused(&[input.as_ref(), from, old.as_ref(), old.as_ref()]);
        assert!(error.contains("既にあります"), "{error}");
        // The base is not a project, so nothing is made.
        refused(&[input.as_ref(), from, old.as_ref(), new.as_ref()]);
        assert_eq!(std::fs::read(&old).unwrap(), b"old");
        assert!(!new.exists());
    }
}
