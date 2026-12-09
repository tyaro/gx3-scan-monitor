//! Read station drawings outside the execution loop and retain the saved source identity.
use super::{circuits::Circuits, device_monitor, read_circuits};
use gx3sim_reader::device;
use serde_json::{json, Value};
use std::{collections::BTreeMap, path::PathBuf, sync::OnceLock};

#[derive(Default)]
pub(super) struct Catalog {
    pub stations: BTreeMap<String, Station>,
    pub uploads: Option<tempfile::TempDir>,
}

pub(super) struct Station {
    path: PathBuf,
    tree: Option<PathBuf>,
    content: OnceLock<Result<(Value, Circuits), String>>,
    ir: gx3sim_ir::TrialIr,
    pub limits: BTreeMap<String, u32>,
}

impl Station {
    pub fn new(path: PathBuf, tree: Option<PathBuf>, ir: gx3sim_ir::TrialIr) -> Self {
        let limits = device_monitor::limits(&path, &ir.source.sha256);
        Self {
            path,
            tree,
            content: OnceLock::new(),
            ir,
            limits,
        }
    }

    pub fn open(&self) -> Result<&(Value, Circuits), &str> {
        self.content
            .get_or_init(|| {
                let mut project =
                    json!({"diagnostics":[],"blocks":[],"sha256":self.ir.source.sha256});
                let circuits =
                    read_circuits(&self.path, self.tree.as_deref(), &self.ir, &mut project, None)?;
                Ok((project, circuits))
            })
            .as_ref()
            .map_err(String::as_str)
    }
}

pub(super) fn device_base(name: &str) -> Option<String> {
    let upper = name.to_ascii_uppercase();
    let base = upper
        .split_once(':')
        .map_or(upper.as_str(), |(base, _)| base);
    if let Some(device) = device::parse(base) {
        return Some(device.name());
    }
    let (unit, address) = base.strip_prefix('U')?.split_once("\\G")?;
    let unit = u32::from_str_radix(unit, 16).ok()?;
    let address = address.parse::<u32>().ok()?;
    Some(format!("U{unit:X}\\G{address}"))
}

pub(super) fn references(circuits: &Circuits, name: &str) -> Vec<Value> {
    let Some(target) = device_base(name) else {
        return vec![];
    };
    circuits
        .sheets
        .values()
        .filter_map(|sheet| {
            let matched = sheet["devices"]
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .filter(|device| device_base(device).as_ref() == Some(&target))
                .collect::<Vec<_>>();
            (!matched.is_empty()).then(|| json!({
            "id":sheet["id"],"title":sheet["title"],"language":sheet["language"],"devices":matched
        }))
        })
        .collect()
}
