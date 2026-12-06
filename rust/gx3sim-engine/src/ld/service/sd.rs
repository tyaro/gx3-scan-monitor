//! Operations on the configured in-memory SD directory tree.
use super::{range, require, Memory, Result, Service, ServiceImage};
use std::collections::{BTreeMap, BTreeSet};

fn parents(path: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(path.rsplit_once('/').map(|(parent, _)| parent), |entry| {
        entry.rsplit_once('/').map(|(parent, _)| parent)
    })
}

fn path(name: &str, folder: bool) -> Result<String> {
    if name == "/" && folder {
        return Ok("2:".into());
    }
    let normalized = name.trim_matches('/');
    let parts = normalized.split('/');
    require(
        parts.clone().all(|part| {
            !part.is_empty()
                && !part.ends_with(['.', ' '])
                && !part.chars().any(|c| c < ' ' || "<>:\"|?*".contains(c))
        }) && !name.contains("//")
            && (folder || !name.ends_with('/')),
        "service_sd_path",
        name,
    )?;
    let path = format!("2:/{normalized}");
    require(
        parts
            .clone()
            .next()
            .is_some_and(|p| !p.eq_ignore_ascii_case("$MELPRJ$"))
            && fits(&path, folder),
        "service_sd_path",
        name,
    )?;
    Ok(path)
}

fn fits(path: &str, folder: bool) -> bool {
    let name = &path[2..];
    let (length, paths) = if folder { (244, 10) } else { (253, 11) };
    name.encode_utf16().count() <= length
        && name.bytes().filter(|&byte| byte == b'/').count() <= paths
}

pub(super) fn operate(
    command: &Service,
    mem: &mut Memory,
    image: &mut ServiceImage,
) -> Result<u16> {
    let op = command.operation.as_str();
    let transfer = matches!(op, "FCOPY" | "FMOVE");
    if transfer {
        require(
            command.number(mem, 2)? == 2 && command.number(mem, 4)? == 2,
            "service_sd_drive",
            op,
        )?;
    } else {
        require(command.number(mem, 1)? == 2, "service_sd_drive", op)?;
    }
    let control = if transfer { 1 } else { 2 };
    let flags = range(
        command.number(mem, control)?,
        0,
        if transfer {
            7
        } else if op == "FDELETE" {
            3
        } else {
            1
        },
        "service_sd_flags",
    )?;
    let folder = flags & 1 != 0;
    let source = path(&command.filename(mem, 3)?, folder)?;
    require(source != "2:", "service_sd_path", &source)?;
    let files = &mut image.sd_files;
    let metadata = &mut image.sd_metadata;
    let mut dirs = image.sd_directories.clone();
    let implicit = dirs
        .iter()
        .chain(files.keys())
        .flat_map(|name| parents(name))
        .map(str::to_owned)
        .collect::<BTreeSet<_>>();
    dirs.extend(implicit);
    if (folder && !dirs.contains(&source)) || (!folder && !files.contains_key(&source)) {
        return Ok(0x8002);
    }
    let mut entries = BTreeSet::from([source.clone()]);
    if folder {
        let prefix = format!("{source}/");
        entries.extend(
            dirs.iter()
                .chain(files.keys())
                .filter(|p| p.starts_with(&prefix))
                .cloned(),
        );
    }
    if op == "FSTATUS" {
        let meta = metadata.get(&source).copied().unwrap_or([
            if folder { 16 } else { 32 },
            0,
            0,
            0,
            0,
            0,
            0,
        ]);
        let size = if folder { 0 } else { files[&source].len() };
        let mut values = vec![meta[0], 0, size as u16, (size >> 16) as u16];
        values.extend_from_slice(&meta[1..]);
        command.write(mem, 4, 0, &values)?;
        return Ok(0);
    }
    let readonly = |name: &str| metadata.get(name).is_some_and(|record| record[0] & 1 != 0);
    if op != "FCOPY" && entries.iter().any(|entry| readonly(entry)) {
        return Ok(0x8001);
    }
    if op == "FDELETE" {
        if folder && flags & 2 != 0 && entries.len() > 1 {
            return Ok(0x8004);
        }
    } else {
        let contents_only = folder && flags & 4 != 0;
        let base = if op == "FRENAME" {
            let name = command.filename(mem, 4)?;
            require(!name.contains('/'), "service_sd_basename", &name)?;
            format!(
                "{}/{}",
                source.rsplit_once('/').unwrap().0,
                &path(&name, folder)?[3..]
            )
        } else {
            let destination = path(&command.filename(mem, 5)?, true)?;
            if destination == source || is_under(&destination, &source) {
                return Ok(0x8006);
            }
            if contents_only {
                destination
            } else {
                format!("{}/{}", destination, source.rsplit_once('/').unwrap().1)
            }
        };
        if base == source {
            return Ok(0x8005);
        }
        if contents_only {
            entries.remove(&source);
        }
        let mut targets = BTreeMap::new();
        let mut skipped = BTreeSet::new();
        for entry in &entries {
            let target = format!("{base}{}", &entry[source.len()..]);
            let is_dir = dirs.contains(entry);
            if target == source || is_under(&target, &source) || !fits(&target, is_dir) {
                return Ok(0x8006);
            }
            if parents(entry).any(|parent| skipped.contains(parent)) {
                continue;
            }
            let existing_dir = dirs.contains(&target);
            if files.contains_key(&target) || existing_dir {
                if op == "FCOPY" && folder && flags & 2 == 0 {
                    skipped.insert(entry.clone());
                    continue;
                }
                if flags & 2 == 0 || is_dir != existing_dir {
                    return Ok(0x8005);
                }
                if readonly(&target) {
                    return Ok(0x8001);
                }
            }
            if parents(&target).any(|p| files.contains_key(p)) {
                return Ok(0x8005);
            }
            targets.insert(entry.clone(), target);
        }
        if contents_only {
            if files.contains_key(&base) || parents(&base).any(|p| files.contains_key(p)) {
                return Ok(0x8005);
            }
            dirs.insert(base);
        }
        for (entry, target) in targets {
            dirs.extend(parents(&target).map(str::to_owned));
            if dirs.contains(&entry) {
                dirs.insert(target.clone());
            } else {
                files.insert(target.clone(), files[&entry].clone());
            }
            metadata.remove(&target);
            if let Some(&meta) = metadata.get(&entry) {
                metadata.insert(target, meta);
            }
        }
    }
    if op != "FCOPY" {
        for entry in entries {
            dirs.remove(&entry);
            files.remove(&entry);
            metadata.remove(&entry);
        }
    }
    dirs.remove("2:");
    image.sd_directories = dirs;
    Ok(0)
}

fn is_under(path: &str, parent: &str) -> bool {
    path.strip_prefix(parent)
        .is_some_and(|suffix| suffix.starts_with('/'))
}
