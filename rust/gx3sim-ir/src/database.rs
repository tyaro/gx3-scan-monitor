//! Detached WORD-column database fixtures for CPU trials.
use serde::Deserialize;
use std::collections::BTreeMap;
pub type Record = BTreeMap<String, Option<u16>>;
pub type Tables = BTreeMap<String, Table>;

#[derive(Clone, Debug, Default, Deserialize, serde::Serialize)]
#[serde(default)]
pub struct Table {
    pub fields: Vec<String>,
    pub rows: Vec<Record>,
}
#[derive(Clone, Debug, Default, Deserialize, serde::Serialize)]
#[serde(default)]
pub struct Database {
    pub databases: BTreeMap<String, Tables>,
    pub text_files: BTreeMap<String, (String, Tables)>,
    pub handles: BTreeMap<u16, String>,
    pub transaction: Option<(u16, Tables)>,
    pub check_startup_flag: bool,
}
