//! Loader for the portable trial exported by gx3reader.
use flate2::read::MultiGzDecoder;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

pub fn valid_word_array_device_alias((first, count): (i64, i64), address: u32) -> bool {
    count > 0
        && i32::try_from(first).is_ok()
        && first.checked_add(count - 1).is_some_and(|last| i32::try_from(last).is_ok())
        && u32::try_from(count - 1).is_ok_and(|offset| address.checked_add(offset).is_some())
}

/// A one-dimensional global array directly assigned to a plain device occupies
/// consecutive devices: one bit or word per element, or two or four words for
/// the wider types. The kinds and areas match `valid_scalar_device_alias`.
pub fn valid_array_device_alias(area: &str, kind: Option<i64>, (first, count): (i64, i64), address: u32) -> bool {
    kind != Some(9)
        && valid_word_array_device_alias((first, count), address)
        && u32::try_from(count - 1)
            .ok()
            .and_then(|last| last.checked_mul(alias_stride(kind)))
            .and_then(|offset| address.checked_add(offset))
            .is_some_and(|last| valid_scalar_device_alias(area, kind, last))
}

/// An array of any rank takes its elements in order, the last index moving fastest.
pub fn valid_dimensions_device_alias(area: &str, kind: Option<i64>, dims: &[(i64, i64)], address: u32) -> bool {
    match dims {
        [] => valid_scalar_device_alias(area, kind, address),
        [bounds] => valid_array_device_alias(area, kind, *bounds, address),
        _ => {
            dims.iter().all(|bounds| valid_word_array_device_alias(*bounds, 0))
                && dims
                    .iter()
                    .try_fold(1_i64, |total, (_, count)| total.checked_mul(*count))
                    .is_some_and(|total| valid_array_device_alias(area, kind, (0, total), address))
        }
    }
}

/// Devices one element of an assigned label takes, by declared kind.
pub fn alias_stride(kind: Option<i64>) -> u32 {
    match kind {
        Some(3 | 5 | 6) => 2,
        Some(7) => 4,
        _ => 1,
    }
}

/// A scalar global label directly assigned to a plain device is that device.
/// Kind codes: 1 BOOL, 2 WORD, 3 DWORD, 4 INT, 5 DINT, 6 REAL, 7 LREAL, 9 STRING.
/// Bits go to bit areas and words to word areas, special relays (SM) and
/// special registers (SD) included; index registers (Z) and direct I/O (DX, DY)
/// stay apart.
/// A STRING lies in the words from its device on, with NUL after its last byte. Its
/// size is in `TrialIr::assigned_string_sizes`. An array of STRING is not taken.
/// A multi-word value must fit below the end of the address space.
pub fn valid_scalar_device_alias(area: &str, kind: Option<i64>, address: u32) -> bool {
    let words = match kind {
        Some(1) => return matches!(area, "X" | "Y" | "M" | "L" | "F" | "V" | "B" | "SB" | "SM"),
        Some(2 | 4 | 9) => 1,
        Some(3 | 5 | 6) => 2,
        Some(7) => 4,
        _ => return false,
    };
    matches!(area, "D" | "W" | "R" | "ZR" | "SW" | "SD") && address.checked_add(words - 1).is_some()
}

/// Whether a STRING of so many bytes and its NUL fit below the end of the address space.
pub fn valid_string_device_alias(address: u32, size: u32) -> bool {
    (1..=255).contains(&size) && address.checked_add(size / 2).is_some()
}

#[cfg(test)]
#[test]
fn array_assignments_must_fit_the_device_area() {
    assert!(valid_array_device_alias("ZR", Some(4), (0, 8), 40));
    assert!(valid_array_device_alias("M", Some(1), (0, 8), 100));
    assert!(!valid_array_device_alias("M", Some(4), (0, 8), 100));
    assert!(valid_dimensions_device_alias("D", Some(5), &[(0, 2), (-1, 3)], u32::MAX - 11));
    assert!(!valid_dimensions_device_alias("D", Some(5), &[(0, 2), (-1, 3)], u32::MAX - 10));
    assert!(!valid_dimensions_device_alias("D", Some(4), &[(0, 2), (0, 0)], 0));
    assert!(!valid_array_device_alias("D", Some(1), (0, 8), 100));
    assert!(valid_scalar_device_alias("D", Some(9), 100));
    // Ten bytes and NUL take six words.
    assert!(valid_string_device_alias(u32::MAX - 5, 10));
    assert!(!valid_string_device_alias(u32::MAX - 4, 10));
    assert!(!valid_string_device_alias(0, 0) && !valid_string_device_alias(0, 256));
    assert!(!valid_array_device_alias("D", Some(9), (0, 2), 100));
    assert!(!valid_array_device_alias("D", Some(6), (1, 2), u32::MAX - 2));
}

pub mod alias;
pub mod database;
pub mod fbd;
pub mod module_io;
pub mod plcopen;
pub mod services;
pub mod sfc;
pub mod st;
mod real_constant;
pub use real_constant::{long_real_constant, real_constant};
mod validate;

pub type Key = (String, String);

/// A STRING of this many bytes holds the 11 bytes that STRING_TO_DINT reads.
pub const SHORT_STRING: u32 = 10;

#[derive(Debug, Deserialize)]
pub struct TrialIr {
    pub format: String,
    pub version: u32,
    pub model_versions: Vec<String>,
    pub source: Source,
    pub trial: Trial,
    pub plan: Plan,
    pub rows: Vec<Row>,
    pub subroutines: Option<Subroutines>,
    pub timer_limits: Option<TimerLimits>,
    pub units: Option<Vec<(u32, String)>>,
    pub database: Option<database::Database>,
    pub services: Option<services::Services>,
    pub register_file: Option<RegisterFile>,
    pub labels: LabelShapes,
    #[serde(default)]
    pub label_device_aliases: BTreeMap<String, (String, u32)>,
    /// The bytes that each STRING of `label_device_aliases` is declared with, without its NUL.
    #[serde(default)]
    pub assigned_string_sizes: BTreeMap<String, u32>,
    /// The declared bytes of each label and member of STRING (an array by its element) that is shorter than
    /// `SHORT_STRING`. A conversion to a number reads beyond the end of such a label. An earlier version did not
    /// write this: then the size of no STRING is known.
    pub short_strings: Option<BTreeMap<String, u32>>,
    /// BOOL labels and members assigned to a bit of a word (`D10.5`).
    #[serde(default)]
    pub label_bit_aliases: BTreeMap<String, (String, u32, u8)>,
    /// Declared values of constant labels (VAR_GLOBAL_CONSTANT, VAR_CONSTANT).
    /// They hold in every initial mode, unlike the initial values of variables.
    #[serde(default)]
    pub label_constants: Vec<(LabelKey, String)>,
    pub initial_state: Option<InitialState>,
    pub latch_ranges: Option<Vec<LatchRange>>,
    /// Labels that keep their values over a CPU restart (VAR_GLOBAL_RETAIN, VAR_RETAIN,
    /// VAR_OUTPUT_RETAIN, VAR_PUBLIC_RETAIN). A label of a function block is kept in every instance.
    #[serde(default)]
    pub retained_labels: Vec<LabelKey>,
    // Mixed-language MIL and syntax are retained for versioned consumers.
    pub fbd: Option<fbd::FbdSection>,
    pub st: Option<Vec<st::StSheet>>,
    pub plcopen: Option<Vec<plcopen::Sheet>>,
    pub sfc: Option<sfc::Diagram>,
    pub module_io: Option<module_io::Image>,
}

#[derive(Debug, Deserialize)]
pub struct RegisterFile {
    pub name: String,
    pub words: u32,
}

#[derive(Debug, Deserialize)]
pub struct Source {
    pub name: String,
    pub sha256: String,
    pub tree_sha256: Option<String>,
    // Before this metadata was exported, the simulator reported an R04CPU.
    #[serde(default = "legacy_cpu_model")]
    pub cpu_model: Option<String>,
}

fn legacy_cpu_model() -> Option<String> {
    Some("R04CPU".to_owned())
}

#[derive(Debug, Deserialize)]
pub struct Trial {
    pub initial: String,
    pub control_system: bool,
    pub clock: [i32; 7],
    pub indeterminate: String,
    pub operation_error: String,
    pub scans: u64,
    pub scan_ms: f64,
    pub inputs: Vec<Input>,
    pub timed_inputs: Vec<TimedInput>,
}

#[derive(Debug, Deserialize)]
pub struct Input {
    pub operand: String,
    #[serde(rename = "type")]
    pub type_code: String,
    pub value: InputValue,
}

#[derive(Debug, Deserialize)]
pub struct TimedInput {
    pub start_ms: f64,
    #[serde(flatten)]
    pub input: Input,
}

#[derive(Debug, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum InputValue {
    Bool(bool),
    Integer(i64),
    Real(f64),
    Follow { follow: String, negate: bool },
}

#[derive(Debug, Deserialize)]
pub struct Plan {
    #[serde(default)]
    pub standby_ld: Vec<String>,
    /// Programs that run in the first scan only, alone: the others start with the scan after it.
    #[serde(default)]
    pub initial: Vec<String>,
    /// When the fixed scan and event execution type programs run.
    #[serde(default)]
    pub triggers: BTreeMap<String, Trigger>,
    pub sheets: Vec<Sheet>,
    pub not_run: Vec<(Key, String)>,
    pub other_languages: BTreeMap<String, u64>,
    pub skipped_programs: Vec<(i64, Option<String>, String)>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Trigger {
    /// Interrupts the others at every interval, while interrupts are enabled.
    FixedScan { ms: f64 },
    /// Runs in its turn when the bit, or bit `bit` of the word, is ON.
    BitOn { device: String, bit: Option<u8> },
    /// Runs in its turn when the time has passed since it last ran.
    Elapsed { ms: f64 },
}

#[derive(Debug, Deserialize)]
pub struct Sheet {
    pub program_position: i64,
    pub block_position: i64,
    pub program_name: Option<String>,
    pub block_name: Option<String>,
    pub key: Key,
    pub language: String,
}

#[derive(Debug, Deserialize)]
#[serde(from = "WireRow")]
pub struct Row {
    pub key: Key,
    pub stop: Option<String>,
    pub position: Option<f64>,
    pub mil_member: Option<String>,
    pub pointers: Vec<Key>,
    pub instructions: Vec<Instruction>,
    pub call: Option<LdCall>,
}

#[derive(Debug, Deserialize)]
pub struct LdCall {
    pub kind: String,
    pub type_name: String,
    pub target: String,
    pub target_status: String,
    pub segments: Vec<CallSegment>,
}

#[derive(Debug, Deserialize)]
pub struct CallSegment {
    pub kind: String,
    pub formal: String,
    pub actual: String,
    pub instructions: Vec<fbd::MilEntry>,
    pub disconnected_cells: Vec<String>,
    pub grid: Option<Vec<Instruction>>,
    /// Bytes that a STRING argument and its port hold. Only for a value port of a STRING.
    #[serde(default)]
    pub string_capacity: Option<usize>,
}

// Preserve the distinction between an unavailable row and a runnable empty row.
#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum WireRow {
    Stopped {
        key: Key,
        stop: String,
    },
    Ready {
        key: Key,
        position: f64,
        mil_member: String,
        pointers: Vec<Key>,
        instructions: Vec<Instruction>,
        call: Option<LdCall>,
    },
}

impl From<WireRow> for Row {
    fn from(row: WireRow) -> Self {
        match row {
            WireRow::Stopped { key, stop } => Self {
                key,
                stop: Some(stop),
                position: None,
                mil_member: None,
                pointers: vec![],
                instructions: vec![],
                call: None,
            },
            WireRow::Ready {
                key,
                position,
                mil_member,
                pointers,
                instructions,
                call,
            } => Self {
                key,
                stop: None,
                position: Some(position),
                mil_member: Some(mil_member),
                pointers,
                instructions,
                call,
            },
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Instruction {
    pub kind: String,
    pub operation: String,
    pub cell: String,
    pub ld_category: String,
    pub ld_operation: String,
    pub logic_type: String,
    pub condition: String,
    pub operands: Vec<Operand>,
    pub model: ModelBinding,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Operand {
    pub operand: String,
    #[serde(rename = "type")]
    pub type_code: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum ModelBinding {
    Bound {
        name: String,
        version: String,
        pulse: bool,
    },
    Stop {
        stop: String,
    },
}

#[derive(Debug, Deserialize)]
pub struct Subroutines {
    pub depth: usize,
    pub limit: usize,
    pub targets: Vec<SubroutineTarget>,
}

#[derive(Debug, Deserialize)]
pub struct SubroutineTarget {
    pub program: Option<String>,
    pub pointer: String,
    pub stop: Option<String>,
    pub row: Option<Key>,
}

#[derive(Debug, Deserialize)]
pub struct TimerLimits {
    pub low_speed_ms: String,
    pub high_speed_ms: String,
    pub long_ms: String,
    pub offset: i64,
}

pub type LabelShape = (Option<i64>, Vec<(i64, i64)>);

#[derive(Debug, Default, Deserialize)]
pub struct LabelShapes {
    pub declarations: BTreeMap<String, LabelShape>,
    pub fb_tables: Vec<String>,
    pub member_locations: Vec<(String, String, i64, i64)>,
    pub member_at: Vec<(String, i64, i64, String)>,
}

pub type Run<T> = (String, u32, Vec<T>);
pub type LabelKey = (String, i64);
pub type AssignmentKey = (LabelKey, LabelKey);

#[derive(Debug, Deserialize)]
pub struct InitialLabels {
    pub declarations: Vec<(LabelKey, String)>,
    pub individual: Vec<(AssignmentKey, String)>,
    pub ambiguous: Vec<AssignmentKey>,
    pub device_assigned: Vec<AssignmentKey>,
}

#[derive(Debug, Deserialize)]
pub struct InitialState {
    pub words: Vec<Run<u16>>,
    pub bits: Vec<Run<bool>>,
    pub labels: Option<InitialLabels>,
    pub timers: Vec<(String, u16, Option<TimerSetting>)>,
}

#[derive(Debug, Deserialize, serde::Serialize)]
pub struct LatchRange {
    pub area: String,
    pub start: u32,
    pub end: u64,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum TimerSetting {
    Constant(i64),
    Operand(String, String),
}

/// Read UTF-8 JSON, or concatenated gzip streams for names ending in .gz.
pub fn read_ir(path: impl AsRef<Path>) -> Result<TrialIr, String> {
    let path = path.as_ref();
    let file = File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let reader = BufReader::new(file);
    let result = if path.extension().is_some_and(|ext| ext == "gz") {
        read_json(MultiGzDecoder::new(reader))
    } else {
        read_json(reader)
    };
    result.map_err(|error| format!("{}: {error}", path.display()))
}

pub fn read_json(reader: impl Read) -> Result<TrialIr, String> {
    let ir: TrialIr = serde_json::from_reader(BufReader::new(reader)).map_err(|e| e.to_string())?;
    ir.validate()?;
    Ok(ir)
}
