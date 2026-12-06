//! Linear normal-step diagram already joined to its saved MIL Zoom rows.
use crate::Key;
use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Diagram {
    pub auto_start_block0: bool,
    pub blocks: Vec<Block>,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Block {
    pub number: u32,
    pub steps: Vec<Step>,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub number: u32,
    pub initial: bool,
    pub action: Vec<Key>,
    pub condition: Condition,
    pub target: Option<u32>,
}
#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum Condition {
    Direct(String),
    Zoom(Vec<Key>),
}
