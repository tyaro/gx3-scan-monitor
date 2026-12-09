use super::device_monitor;
use gx3sim_reader::{archive::Archive, original_info, tree::Tree};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::OnceLock;

pub(super) const PAGE_SIZE: usize = 100;

pub(super) struct OriginalInfo {
    archive: Archive,
    companion: Result<Option<Tree>, String>,
    sections: BTreeMap<&'static str, OnceLock<Value>>,
    assignment_db: OnceLock<Result<Option<Vec<u8>>, String>>,
}

impl OriginalInfo {
    pub(super) fn new(archive: Archive, companion: Result<Option<Tree>, String>) -> Self {
        Self {
            archive,
            companion,
            sections: original_info::SECTIONS
                .iter()
                .copied()
                .chain(["device_limits"])
                .map(|name| (name, OnceLock::new()))
                .collect(),
            assignment_db: OnceLock::new(),
        }
    }

    pub(super) fn contains(&self, section: &str) -> bool {
        self.sections.contains_key(section) || section == "device_assignments"
    }

    pub(super) fn page(&self, section: &str, offset: usize, filter: &str) -> Value {
        let filter = filter.trim().to_lowercase();
        if section == "device_assignments" {
            let data = self.assignment_db.get_or_init(|| original_info::assignment_data(&self.archive));
            return match data.as_ref().map_err(Clone::clone).and_then(|data| {
                original_info::assignment_page(data.as_deref(), &filter, offset, PAGE_SIZE)
            }) {
                Ok((rows, total)) => page(rows, total, offset, None),
                Err(diagnostic) => page(Vec::<Value>::new(), 0, offset, Some(&diagnostic)),
            };
        }

        let result = self.sections[section].get_or_init(|| {
            if section == "device_limits" {
                match Some(device_monitor::limits_from_archive(&self.archive)).filter(|limits| !limits.is_empty()) {
                    Some(limits) => json!({ "rows": limits.into_iter().map(|(area, points)| {
                        json!({ "area": area, "points": points })
                    }).collect::<Vec<_>>() }),
                    None => json!({ "rows": [], "diagnostic": "CPU.PRM と W3PA からデバイス点数を照合できませんでした。" }),
                }
            } else {
                original_info::read_section(
                    &self.archive,
                    self.companion.as_ref().map(Option::as_ref).map_err(String::as_str),
                    section,
                )
            }
        });
        let rows = result["rows"].as_array().expect("original rows");
        let diagnostic = result["diagnostic"].as_str();
        if filter.is_empty() {
            return page(rows.iter().skip(offset).take(PAGE_SIZE).collect(), rows.len(), offset, diagnostic);
        }
        let mut total = 0;
        let mut visible = Vec::new();
        for row in rows.iter().filter(|row| row.to_string().to_lowercase().contains(&filter)) {
            if total >= offset && visible.len() < PAGE_SIZE {
                visible.push(row);
            }
            total += 1;
        }
        page(visible, total, offset, diagnostic)
    }
}

fn page<T: serde::Serialize>(rows: Vec<T>, total: usize, offset: usize, diagnostic: Option<&str>) -> Value {
    json!({ "rows": rows, "total": total, "offset": offset, "page_size": PAGE_SIZE, "diagnostic": diagnostic })
}
