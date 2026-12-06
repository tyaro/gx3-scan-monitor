//! Explicit offline CPU peripherals for trials that exercise service commands.
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Services {
    pub device_file: Option<Vec<u16>>,
    pub sd_files: BTreeMap<String, Vec<u8>>,
    pub ftp_files: BTreeMap<String, Vec<u8>>,
    pub routes: BTreeMap<u16, (u16, u16)>,
    pub loggers: BTreeMap<u16, bool>,
    pub sockets: BTreeMap<u16, Socket>,
    pub peers: BTreeMap<u16, BTreeMap<u32, u16>>,
    pub refresh: BTreeMap<u16, Refresh>,
    pub protocol_packets: Vec<(u16, u16, u16)>,
    pub slmp_replies: Vec<SlmpReply>,
    pub completion_errors: BTreeMap<String, u16>,
    pub sd_directories: Vec<String>,
    pub sd_metadata: BTreeMap<String, [u16; 7]>,
    pub comment_file: Option<Vec<(String, u32, String)>>,
    pub recordings: BTreeMap<u16, bool>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Socket {
    pub info: [u16; 5],
    pub opened: bool,
    pub received: Vec<Vec<u8>>,
}

#[derive(Clone, Debug, Default, Deserialize, serde::Serialize)]
#[serde(default)]
pub struct Refresh {
    pub inbound: BTreeMap<String, u16>,
    pub outbound: BTreeMap<String, u16>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct SlmpReply {
    pub ip: u32,
    pub port: u16,
    pub unit: u16,
    pub request: Vec<u8>,
    pub reply: Vec<u8>,
}
