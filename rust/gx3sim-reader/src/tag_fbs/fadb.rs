//! Compare applied GX3 process tags with a GX Works3 FADB TAGMAP export.
use super::{read, scada, Tag};
use crate::archive::Archive;
use crate::project::parameters::{file_register_capacity, FileRegisterCapacity};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Serialize)]
pub struct Report {
    schema_version: u32,
    gx3_sha256: String,
    tagmap_sha256: String,
    pub compatible: bool,
    gx3_count: usize,
    fadb_count: usize,
    matched_count: usize,
    differences: Vec<Difference>,
    /// A catalog is usable only when the two inputs agree.
    tags: Option<Vec<Tag>>,
    #[serde(skip)]
    capacity: Option<Result<FileRegisterCapacity, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scada_read: Option<scada::Catalog>,
}

impl Report {
    pub fn select_scada_read(&mut self) -> bool {
        if let (Some(tags), Some(capacity)) = (self.tags.take(), self.capacity.take()) {
            self.scada_read = Some(scada::catalog(&tags, capacity));
        }
        self.scada_read.as_ref().is_some_and(scada::Catalog::ready)
    }
}

#[derive(Serialize)]
struct Assignment {
    block: u32,
    tag_type: String,
    start: Option<String>,
}

#[derive(Serialize)]
struct Difference {
    name: String,
    fields: Vec<&'static str>,
    gx3: Option<Assignment>,
    fadb: Option<Assignment>,
}

pub fn check(project: &Path, tagmap: &Path) -> Result<Report, String> {
    let bytes = std::fs::read(tagmap).map_err(|e| format!("TAGMAP.csv を開けません: {e}"))?;
    check_bytes(project, &bytes)
}

pub fn check_bytes(project: &Path, bytes: &[u8]) -> Result<Report, String> {
    let archive = Archive::open(project)?;
    archive.require_converted()?;
    let tags = read(&archive)?;
    let fadb = read_map(bytes)?;
    let mut gx3 = BTreeMap::new();
    for tag in &tags {
        let assignment = Assignment {
            block: tag.number,
            tag_type: tag.tag_type.clone(),
            start: tag.start.clone(),
        };
        if gx3.insert(tag.name.clone(), assignment).is_some() {
            return Err(format!("GX3の適用済みタグ名が重複しています: {}", tag.name));
        }
    }
    let names: BTreeSet<_> = gx3.keys().chain(fadb.keys()).cloned().collect();
    let gx3_count = gx3.len();
    let fadb_count = fadb.len();
    let mut matched_count = 0;
    let mut differences = Vec::new();
    let mut fadb = fadb;
    for name in names {
        let left = gx3.remove(&name);
        let right = fadb.remove(&name);
        let fields = match (&left, &right) {
            (Some(a), Some(b)) => {
                let mut fields = Vec::new();
                if a.tag_type != b.tag_type {
                    fields.push("tag_type");
                }
                if a.block != b.block {
                    fields.push("block");
                }
                if a.start != b.start {
                    fields.push("start");
                }
                fields
            }
            (None, Some(_)) => vec!["missing_in_gx3"],
            (Some(_), None) => vec!["missing_in_fadb"],
            (None, None) => unreachable!("the union contains only names from the two maps"),
        };
        if fields.is_empty() {
            matched_count += 1;
        } else {
            differences.push(Difference {
                name,
                fields,
                gx3: left,
                fadb: right,
            });
        }
    }
    let compatible = matched_count > 0 && differences.is_empty();
    Ok(Report {
        schema_version: 1,
        gx3_sha256: archive.sha256().to_owned(),
        tagmap_sha256: hex::encode(Sha256::digest(bytes)),
        compatible,
        gx3_count,
        fadb_count,
        matched_count,
        differences,
        tags: compatible.then_some(tags),
        capacity: compatible.then(|| file_register_capacity(&archive)),
        scada_read: None,
    })
}

fn read_map(bytes: &[u8]) -> Result<BTreeMap<String, Assignment>, String> {
    let text = decode(bytes)?;
    let mut rows = records(&text)?.into_iter().filter(|row| row != &[""]);
    let header = rows.next().ok_or("TAGMAP.csv のヘッダーがありません")?;
    let required = ["TagName", "TagTypeName", "BlockNo", "MappedWordDeviceNo"];
    let columns: Vec<_> = required
        .iter()
        .map(|name| {
            let matches: Vec<_> = header
                .iter()
                .enumerate()
                .filter(|(_, cell)| *cell == name)
                .collect();
            match matches.as_slice() {
                [(index, _)] => Ok(*index),
                _ => Err(format!("TAGMAP.csv の {name} 列が一意ではありません")),
            }
        })
        .collect::<Result<_, _>>()?;
    let mut tags = BTreeMap::new();
    let mut blocks = BTreeSet::new();
    for row in rows {
        if row.len() != header.len() {
            return Err("TAGMAP.csv の列数がヘッダーと一致しません".into());
        }
        let name = &row[columns[0]];
        let tag_type = &row[columns[1]];
        if name.trim().is_empty() || tag_type.trim().is_empty() {
            return Err("TAGMAP.csv のタグ名またはタグ型が空です".into());
        }
        let block = row[columns[2]]
            .parse::<u32>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(|| format!("TAGMAP.csv のブロック番号が不正です: {name}"))?;
        let number = row[columns[3]]
            .parse::<u32>()
            .map_err(|_| format!("TAGMAP.csv の先頭番地が不正です: {name}"))?;
        if !blocks.insert(block) {
            return Err(format!(
                "TAGMAP.csv のブロック番号が重複しています: {block}"
            ));
        }
        let assignment = Assignment {
            block,
            tag_type: tag_type.clone(),
            start: Some(format!("ZR{number}")),
        };
        if tags.insert(name.clone(), assignment).is_some() {
            return Err(format!("TAGMAP.csv のタグ名が重複しています: {name}"));
        }
    }
    Ok(tags)
}

fn decode(bytes: &[u8]) -> Result<String, String> {
    let utf16 = if let Some(content) = bytes.strip_prefix(&[0xff, 0xfe]) {
        Some((content, u16::from_le_bytes as fn([u8; 2]) -> u16))
    } else if let Some(content) = bytes.strip_prefix(&[0xfe, 0xff]) {
        Some((content, u16::from_be_bytes as fn([u8; 2]) -> u16))
    } else if bytes.starts_with(&[b'T', 0, b'a', 0]) {
        Some((bytes, u16::from_le_bytes as fn([u8; 2]) -> u16))
    } else {
        None
    };
    let decoded = if let Some((content, word)) = utf16 {
        let (words, remainder) = content.as_chunks::<2>();
        if !remainder.is_empty() {
            return Err("TAGMAP.csv のUTF-16が途中で切れています".into());
        }
        let words: Vec<_> = words.iter().copied().map(word).collect();
        String::from_utf16(&words).map_err(|e| e.to_string())?
    } else {
        let content = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
        std::str::from_utf8(content)
            .map_err(|e| format!("TAGMAP.csv の文字コードが不正です: {e}"))?
            .to_owned()
    };
    if decoded.contains('\0') {
        return Err("TAGMAP.csv にNUL文字があります".into());
    }
    Ok(decoded)
}

fn records(text: &str) -> Result<Vec<Vec<String>>, String> {
    let mut input = text.chars().peekable();
    let mut rows = Vec::new();
    while input.peek().is_some() {
        let mut row = Vec::new();
        loop {
            let mut field = String::new();
            if input.next_if_eq(&'"').is_some() {
                loop {
                    match input.next() {
                        Some('"') if input.next_if_eq(&'"').is_some() => field.push('"'),
                        Some('"') => break,
                        Some(c) => field.push(c),
                        None => return Err("TAGMAP.csv の引用符が閉じていません".into()),
                    }
                }
            } else {
                while let Some(c) = input.next_if(|c| !matches!(*c, ',' | '\r' | '\n' | '"')) {
                    field.push(c);
                }
            }
            row.push(field);
            match input.next() {
                Some(',') => continue,
                Some('\r') => {
                    input.next_if_eq(&'\n');
                }
                Some('\n') | None => {}
                _ => return Err("TAGMAP.csv の列区切りが不正です".into()),
            }
            break;
        }
        rows.push(row);
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = "TagName,TagTypeName,Comment,BlockNo,MappedWordDeviceNo,TagNameHex";

    #[test]
    fn reads_gx_works_unmarked_utf16_with_quoted_comment() {
        let csv = format!(
            "{HEADER}\r\n\"DEMO_VALVE_01\",\"SWM\",\"蒸気, \"\"開度\"\"\r\n2行目\",42,8330,\"42\"\r\n"
        );
        let encoded: Vec<_> = csv.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let map = read_map(&encoded).unwrap();
        assert_eq!(map.len(), 1);
        assert_eq!(map["DEMO_VALVE_01"].tag_type, "SWM");
        assert_eq!(map["DEMO_VALVE_01"].block, 42);
        assert_eq!(map["DEMO_VALVE_01"].start.as_deref(), Some("ZR8330"));
    }

    #[test]
    fn rejects_duplicate_and_incomplete_rows() {
        let duplicate = format!("{HEADER}\nTV,SWM,,1,3000,1\nTV,SWM,,2,3130,2\n");
        assert!(read_map(duplicate.as_bytes())
            .err()
            .unwrap()
            .contains("重複"));
        let incomplete = format!("{HEADER}\nTV,SWM,\"未完了\n");
        assert!(read_map(incomplete.as_bytes())
            .err()
            .unwrap()
            .contains("引用符"));
    }
}
