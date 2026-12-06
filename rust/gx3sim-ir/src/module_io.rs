//! Observed module identification, status and detached physical I/O signals.
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Deserialize, Default, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Image {
    pub model_names: BTreeMap<u16, Option<ModelName>>,
    pub unit_status: BTreeMap<u16, [u16; 2]>,
    pub inputs: BTreeMap<String, bool>,
    pub outputs: BTreeMap<String, bool>,
    /// Explicit X inputs copied by a configured COM service to destination bits.
    pub com_input_copies: Option<Vec<(String, String)>>,
}
#[derive(Debug, Clone, Deserialize, serde::Serialize)]
#[serde(untagged)]
pub enum ModelName {
    Stored(String),
    Fallback((u16, String)),
}
