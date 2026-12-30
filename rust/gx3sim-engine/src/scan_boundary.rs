//! Offline scan and END boundary for external device access.

use crate::memory::external::{area_is_bit, DeviceSnapshot, ExternalCell, RefreshRange};
use crate::memory::{check_writable_bit_range, Arg, Memory, Scalar, LONG_REGISTERS};
use crate::{CpuState, Engine, Result};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Trial inputs an external client has taken over: device numbers per area, and label
/// cells by name (an SLMP label write).
#[derive(Clone, Default)]
pub(crate) struct Released {
    pub(crate) devices: HashMap<String, HashSet<u32>>,
    pub(crate) labels: HashSet<String>,
    /// The ZR that a write to R or ZR reached. R is another ZR after RSET.
    pub(crate) file_register: HashSet<u32>,
}

impl Released {
    pub(crate) fn is_empty(&self) -> bool {
        self.devices.is_empty() && self.labels.is_empty()
    }
}

/// Word access packs 16 consecutive points when the area is a bit device.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccessUnit {
    Word,
    Bit,
}

#[derive(Clone)]
pub struct DeviceRange {
    pub area: String,
    pub start: u32,
    pub points: usize,
    pub unit: AccessUnit,
}

impl DeviceRange {
    /// The 32-bit value of the long index register LZn, for reading a committed END.
    /// It is not a device external clients can read or write by words.
    pub fn long_register(number: u32) -> Option<Self> {
        let start = number.checked_mul(2)?;
        Some(Self { area: LONG_REGISTERS.into(), start, points: 2, unit: AccessUnit::Word })
    }

    fn committed_span(&self) -> Result<bool> {
        let register = self.area == LONG_REGISTERS
            && self.unit == AccessUnit::Word
            && self.points == 2
            && self.start.is_multiple_of(2);
        if register { Ok(false) } else { span(&self.area, self.start, self.unit, self.points) }
    }

    fn read_values(
        &self,
        is_bit: bool,
        mut read: impl FnMut(&(String, u32), bool) -> Result<u16>,
    ) -> Result<Vec<u16>> {
        let mut key = (self.area.clone(), self.start);
        (0..self.points)
            .map(|i| {
                if self.unit == AccessUnit::Word && is_bit {
                    let mut packed = 0;
                    for bit in 0..16 {
                        key.1 = self.start + i as u32 * 16 + bit;
                        packed |= read(&key, true)? << bit;
                    }
                    Ok(packed)
                } else {
                    key.1 = self.start + i as u32;
                    read(&key, is_bit)
                }
            })
            .collect()
    }
}

pub struct DeviceWrite {
    pub area: String,
    pub start: u32,
    pub values: Vec<u16>,
    pub unit: AccessUnit,
}

pub struct ModuleWordWrite {
    pub unit: u32,
    pub address: u64,
    pub value: u16,
}

/// Replay events can be placed on either side of the END cutoff.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScanPhase {
    BeforeEnd,
    EndCutoff,
}

#[derive(Debug)]
pub struct ScanEnd {
    pub scan: usize,
    pub operation_warnings: crate::OperationWarnings,
    pub applied_through: u64,
    pub applied_requests: usize,
    pub write_apply: Duration,
    pub snapshot_copy: Duration,
    pub lock_wait: Duration,
    pub lock_held: Duration,
}

/// One accepted external write request, applied whole at an END in arrival order.
#[derive(Clone)]
enum Request {
    Devices(Arc<[ExternalCell]>),
    Labels(Arc<[(usize, Scalar)]>),
}

/// Scalar labels external devices may name (SLMP label access), with each operand
/// parsed once. Names are kept in upper case for case-insensitive lookup.
#[derive(Default)]
struct LabelTable {
    names: HashMap<String, usize>,
    cells: Vec<(Arg, &'static str)>,
    /// The devices a label assigned to devices occupies (area, first, last), so a
    /// label write releases trial inputs held on them as a device write would.
    held: Vec<Option<(String, u32, u32)>>,
}

impl LabelTable {
    fn check_writable(&self, index: usize) -> Result<()> {
        match self.held.get(index) {
            Some(Some((area, first, last))) => check_writable_bit_range(area, *first..=*last),
            _ => Ok(()),
        }
    }
}

/// Why [`ScanIo::lookup_label`] found or did not find a label.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LabelLookup {
    /// Index into the label table, and the type code.
    Found(usize, &'static str),
    /// Unknown, or not accessible from external devices.
    Missing,
    /// The shape matches a known label but an index is outside its range.
    OutOfRange,
    /// A structure or array, not a leaf.
    Whole,
}

/// Rewrite every `[...]` holding a decimal number as its plain value: spaces
/// trimmed, leading zeros dropped (`[ 01 ]` -> `[1]`, `[0]` stays). Anything else
/// inside brackets (`[-1]`, `[N]`) is left unchanged.
pub fn normalize_label_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut rest = name;
    while let Some(open) = rest.find('[') {
        let Some(close) = rest[open..].find(']').map(|at| open + at) else { break };
        out.push_str(&rest[..=open]);
        let inner = &rest[open + 1..close];
        let digits = inner.trim_matches(' ');
        if !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()) {
            let trimmed = digits.trim_start_matches('0');
            out.push_str(if trimmed.is_empty() { "0" } else { trimmed });
        } else {
            out.push_str(inner);
        }
        out.push(']');
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    out
}

/// A normalised name with every decimal index replaced by `#`.
fn label_shape(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut rest = name;
    while let Some(open) = rest.find('[') {
        let Some(close) = rest[open..].find(']').map(|at| open + at) else { break };
        out.push_str(&rest[..=open]);
        let inner = &rest[open + 1..close];
        out.push_str(if !inner.is_empty() && inner.bytes().all(|byte| byte.is_ascii_digit()) { "#" } else { inner });
        out.push(']');
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    out
}

/// Bytes of one label value on the wire: BOOL as a word 0/1, integers in their
/// width, REAL and LREAL as IEEE patterns, all little-endian.
fn label_width(code: &str) -> Option<usize> {
    match code {
        "Abl" | "A16" | "A16s" => Some(2),
        "A32" | "A32s" | "Ar32" => Some(4),
        "Ar64" => Some(8),
        _ => None,
    }
}

fn encode_label(code: &str, value: Scalar) -> Result<Vec<u8>> {
    Ok(match code {
        "Abl" => u16::from(value.bit()?).to_le_bytes().to_vec(),
        "A16" | "A16s" => (value.integer()? as u16).to_le_bytes().to_vec(),
        "A32" | "A32s" => (value.integer()? as u32).to_le_bytes().to_vec(),
        "Ar32" => value.real()?.bits().to_le_bytes().to_vec(),
        "Ar64" => value.long_real()?.to_le_bytes().to_vec(),
        _ => return Err(format!("unsupported label type: {code}")),
    })
}

fn decode_label(code: &str, bytes: &[u8]) -> Result<Scalar> {
    if label_width(code) != Some(bytes.len()) {
        return Err(format!("label data length {} does not fit {code}", bytes.len()));
    }
    let word = || u16::from_le_bytes([bytes[0], bytes[1]]);
    let double = || u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    Ok(match code {
        "Abl" => match word() {
            0 => Scalar::Bool(false),
            1 => Scalar::Bool(true),
            _ => return Err("bit label value must be zero or one".into()),
        },
        "A16" => Scalar::Int(i64::from(word())),
        "A16s" => Scalar::Int(i64::from(word() as i16)),
        "A32" => Scalar::Int(i64::from(double())),
        "A32s" => Scalar::Int(i64::from(double() as i32)),
        "Ar32" => Scalar::Float(crate::real::Real32::from_bits(double())?),
        _ => {
            let value = f64::from_le_bytes(bytes.try_into().map_err(|_| "label data length")?);
            if !value.is_finite() {
                return Err(format!("non_finite_real: {value}"));
            }
            Scalar::LongReal(value)
        }
    })
}

struct Shared {
    // The last successful publication with all waiting requests overlaid.
    visible: DeviceSnapshot,
    // Label values from the same publication, one per `labels.cells` entry.
    label_values: Vec<Vec<u8>>,
    labels: Arc<LabelTable>,
    pending: VecDeque<Request>,
    released: Arc<Released>,
    sequence: u64,
    stopped: bool,
}

/// Client handle. Each call observes or changes one generation atomically.
#[derive(Clone)]
pub struct ScanIo {
    shared: Arc<Mutex<Shared>>,
    // Signalled after each END publishes and when the runner stops.
    published: Arc<Condvar>,
    cpu_model: Option<Arc<str>>,
}

impl ScanIo {
    fn lock(&self) -> Result<MutexGuard<'_, Shared>> {
        self.shared
            .lock()
            .map_err(|_| "scan I/O lock poisoned".into())
    }

    pub fn cpu_model(&self) -> Option<&str> {
        self.cpu_model.as_deref()
    }

    /// Read all ranges from the same published snapshot and waiting writes.
    pub fn read(&self, ranges: &[DeviceRange]) -> Result<Vec<Vec<u16>>> {
        let bit_areas = ranges
            .iter()
            .map(|range| span(&range.area, range.start, range.unit, range.points))
            .collect::<Result<Vec<_>>>()?;
        let state = self.lock()?;
        ranges
            .iter()
            .zip(bit_areas)
            .map(|(range, is_bit)| {
                range.read_values(is_bit, |key, bit| {
                    if bit {
                        Ok(u16::from(state.visible.bit(key)))
                    } else {
                        state.visible.word(key)
                    }
                })
            })
            .collect()
    }

    /// Validate and accept one whole request. The sequence starts at one.
    pub fn accept(&self, writes: &[DeviceWrite]) -> Result<u64> {
        let cells = expand_writes(writes)?;
        let mut state = self.lock()?;
        if state.stopped {
            return Err("scan runner stopped".into());
        }
        let sequence = state
            .sequence
            .checked_add(1)
            .ok_or("write sequence exhausted")?;
        for cell in &cells {
            cell.apply_snapshot(&mut state.visible);
            let (area, number) = cell.key();
            Arc::make_mut(&mut state.released)
                .devices
                .entry(area.clone())
                .or_default()
                .insert(*number);
        }
        state.pending.push_back(Request::Devices(cells.into()));
        state.sequence = sequence;
        Ok(sequence)
    }

    /// Find a label set with [`ScanRunner::set_labels`], ignoring ASCII case:
    /// its index and type code.
    pub fn find_label(&self, name: &str) -> Result<Option<(usize, &'static str)>> {
        let state = self.lock()?;
        Ok(state
            .labels
            .names
            .get(&name.to_ascii_uppercase())
            .map(|&index| (index, state.labels.cells[index].1)))
    }

    /// Like [`ScanIo::find_label`], but says why a name is not found, after
    /// [`normalize_label_name`] (so `STORE[ 01 ].ID` is `STORE[1].ID`).
    pub fn lookup_label(&self, name: &str) -> Result<LabelLookup> {
        let state = self.lock()?;
        let name = normalize_label_name(&name.to_ascii_uppercase());
        if let Some(&index) = state.labels.names.get(&name) {
            return Ok(LabelLookup::Found(index, state.labels.cells[index].1));
        }
        let known = || state.labels.names.keys();
        // A structure or array above known leaves. Checked first: `STORE[0]` is a
        // whole even though its shape `STORE[#]` is also a prefix of every leaf.
        let whole = |known: &String| {
            known
                .strip_prefix(&name)
                .is_some_and(|rest| rest.starts_with(['.', '[']))
        };
        if known().any(whole) {
            return Ok(LabelLookup::Whole);
        }
        // Same shape as a known leaf (or as a structure above one) with another
        // index: the index is out of range. So `STORE[5]` with STORE 0..2 is an
        // index error (OutOfRange), not a whole, because no real `STORE[5]` exists;
        // so is `STORE[5].ARR`. A name with no index at all cannot be out of range.
        let shape = label_shape(&name);
        let out_of_range = known().any(|known| {
            let known = label_shape(known);
            known == shape
                || known
                    .strip_prefix(&shape)
                    .is_some_and(|rest| shape.contains('[') && rest.starts_with(['.', '[']))
        });
        Ok(if out_of_range { LabelLookup::OutOfRange } else { LabelLookup::Missing })
    }

    /// Read labels from the last published END with waiting label writes overlaid,
    /// as little-endian bytes (see [`ScanRunner::set_labels`]).
    pub fn read_labels(&self, indexes: &[usize]) -> Result<Vec<Vec<u8>>> {
        let state = self.lock()?;
        indexes
            .iter()
            .map(|&index| {
                state
                    .label_values
                    .get(index)
                    .cloned()
                    .ok_or_else(|| format!("unknown label index {index}"))
            })
            .collect()
    }

    /// Refuse labels assigned to relays the CPU drives, such as SM400: like the devices
    /// themselves they can only be read.
    pub fn check_label_writes(&self, indexes: &[usize]) -> Result<()> {
        let state = self.lock()?;
        indexes.iter().try_for_each(|&index| state.labels.check_writable(index))
    }

    /// Validate and accept one whole label write request, in the same sequence as
    /// [`Self::accept`]. Nothing is accepted if any value does not fit its label, or if
    /// any label is assigned to a relay the CPU drives (see [`Self::check_label_writes`]).
    pub fn accept_labels(&self, writes: &[(usize, Vec<u8>)]) -> Result<u64> {
        if writes.is_empty() {
            return Err("empty external write request".into());
        }
        let mut state = self.lock()?;
        if state.stopped {
            return Err("scan runner stopped".into());
        }
        let cells = writes
            .iter()
            .map(|(index, bytes)| {
                let (_, code) = state
                    .labels
                    .cells
                    .get(*index)
                    .ok_or_else(|| format!("unknown label index {index}"))?;
                state.labels.check_writable(*index)?;
                Ok((*index, decode_label(code, bytes)?))
            })
            .collect::<Result<Vec<_>>>()?;
        let sequence = state
            .sequence
            .checked_add(1)
            .ok_or("write sequence exhausted")?;
        for (index, bytes) in writes {
            state.label_values[*index] = bytes.clone();
            // A trial input held on this label stops overriding it, as for device writes.
            let labels = Arc::clone(&state.labels);
            let released = Arc::make_mut(&mut state.released);
            if let Some(name) = labels.cells[*index].0.label_name() {
                released.labels.insert(name.to_owned());
            }
            if let Some((area, first, last)) = &labels.held[*index] {
                released.devices.entry(area.clone()).or_default().extend(*first..=*last);
            }
        }
        state.pending.push_back(Request::Labels(cells.into()));
        state.sequence = sequence;
        Ok(sequence)
    }

    /// Block until an END has applied the write request `sequence` (from [`Self::accept`]).
    /// Fails if the runner stops first, as when the run is replaced; the write may then
    /// never apply.
    pub fn wait_applied(&self, sequence: u64) -> Result<()> {
        let mut state = self.lock()?;
        loop {
            if state.sequence - state.pending.len() as u64 >= sequence {
                return Ok(());
            }
            if state.stopped {
                return Err("scan runner stopped".into());
            }
            state = self
                .published
                .wait_timeout(state, Duration::from_millis(200))
                .map_err(|_| "scan I/O lock poisoned")?
                .0;
        }
    }

    fn stop(&self) {
        if let Ok(mut state) = self.lock() {
            state.stopped = true;
        }
        self.published.notify_all();
    }
}

fn span(area: &str, start: u32, unit: AccessUnit, points: usize) -> Result<bool> {
    let is_bit = area_is_bit(area)?;
    if unit == AccessUnit::Bit && !is_bit {
        return Err(format!("bit access requires a bit device: {area}"));
    }
    let stride = if unit == AccessUnit::Word && is_bit {
        16
    } else {
        1
    };
    let last = points
        .checked_mul(stride)
        .and_then(|count| count.checked_sub(1))
        .and_then(|offset| u32::try_from(offset).ok())
        .and_then(|offset| start.checked_add(offset));
    // R names the words of one block.
    if last.is_none_or(|last| area == "R" && last >= 32768) {
        return Err(format!("device range out of bounds: {area}"));
    }
    Ok(is_bit)
}

fn expand_writes(writes: &[DeviceWrite]) -> Result<Vec<ExternalCell>> {
    let mut cells = Vec::new();
    for write in writes {
        let is_bit = span(&write.area, write.start, write.unit, write.values.len())?;
        for (i, &value) in write.values.iter().enumerate() {
            let key = |offset| (write.area.clone(), write.start + offset);
            match (write.unit, is_bit) {
                (AccessUnit::Word, false) => cells.push(ExternalCell::Word(key(i as u32), value)),
                (AccessUnit::Bit, _) => {
                    if value > 1 {
                        return Err("bit write value must be zero or one".into());
                    }
                    cells.push(ExternalCell::Bit(key(i as u32), value == 1));
                }
                (AccessUnit::Word, true) => {
                    cells.extend((0..16).map(|bit| {
                        ExternalCell::Bit(key(i as u32 * 16 + bit), (value >> bit) & 1 != 0)
                    }));
                }
            }
        }
    }
    if cells.is_empty() {
        return Err("empty external write request".into());
    }
    for cell in &cells {
        cell.validate()?;
    }
    Ok(cells)
}

/// Owns one engine and publishes only successful ENDs to cloned client handles.
pub struct ScanRunner {
    engine: Engine,
    io: ScanIo,
}

/// A calculated scan whose CPU is borrowed until END is published. Dropping
/// this value stops the runner because its in-place calculation cannot be retried.
#[must_use = "publish the calculated scan to complete END"]
pub(crate) struct PendingEnd<'a> {
    runner: &'a mut ScanRunner,
    published: bool,
}

impl PendingEnd<'_> {
    pub(crate) fn publish(
        mut self,
        mut event: impl FnMut(ScanPhase, &ScanIo) -> Result<()>,
    ) -> Result<ScanEnd> {
        let result = self.runner.publish_end(&mut event);
        self.published = result.is_ok();
        result
    }
}

impl Drop for PendingEnd<'_> {
    fn drop(&mut self) {
        if !self.published {
            self.runner.io.stop();
        }
    }
}

impl ScanRunner {
    pub fn new(engine: Engine) -> Self {
        let visible = engine.state.memory.device_snapshot();
        let io = ScanIo {
            cpu_model: engine.program.cpu_model.clone(),
            shared: Arc::new(Mutex::new(Shared {
                visible,
                label_values: Vec::new(),
                labels: Arc::default(),
                pending: VecDeque::new(),
                released: Arc::default(),
                sequence: 0,
                stopped: false,
            })),
            published: Arc::default(),
        };
        Self { engine, io }
    }

    /// Number of successful scans, including the restored END.
    pub fn scan_number(&self) -> usize {
        self.engine.state.number
    }

    pub fn configure_loopback_socket(
        &mut self,
        unit: u32,
        connection: u16,
        endpoint: std::net::SocketAddr,
    ) -> Result<()> {
        self.engine
            .configure_loopback_socket(unit, connection, endpoint)
    }

    /// Capture a local runner after END. External SLMP sessions have separate
    /// release and publication state, outside the single-CPU checkpoint format.
    pub fn checkpoint(&self) -> Result<Vec<u8>> {
        let shared = self.io.lock()?;
        if shared.stopped
            || shared.sequence != 0
            || !shared.pending.is_empty()
            || !shared.released.is_empty()
        {
            return Err(
                "checkpoint requires a running local CPU without external SLMP writes".into(),
            );
        }
        self.engine.export_end()
    }

    /// Restore against the same trial IR (the caller verifies project identity).
    pub fn from_checkpoint(doc: &gx3sim_ir::TrialIr, bytes: &[u8]) -> Result<Self> {
        Ok(Self::new(Engine::import_end(doc, bytes)?))
    }

    /// Restart the same trial at scan zero, carrying forward only latched devices
    /// and retained labels from the last successful END. The CPU clock goes on from that END:
    /// a real CPU keeps it running while it restarts. Pending writes belong to the old runner.
    pub fn restart(&self, doc: &gx3sim_ir::TrialIr) -> Result<Self> {
        let ranges = doc
            .latch_ranges
            .as_deref()
            .ok_or("CPU再起動にはラッチ範囲付きの試走設定が必要です")?;
        if self.scan_number() == 0 {
            return Err("確定ENDで一時停止してからCPUを再起動してください".into());
        }
        let previous = self.memory_at_end()?;
        let mut engine = Engine::new(doc)?;
        engine.state.memory.retain_latched_devices(previous, ranges);
        engine.state.memory.retain_labels(previous, &doc.retained_labels);
        let mut runner = Self::new(engine);
        runner.keep_clock(self);
        Ok(runner)
    }

    /// Go on from the CPU clock of `previous`, for an initialization that leaves the clock alone.
    pub fn keep_clock(&mut self, previous: &Self) {
        self.engine.state.memory.retain_clock(&previous.engine.state.memory);
    }

    /// The CPU clock runs on its battery while the power is off.
    pub(crate) fn pass_time(&mut self, elapsed: std::time::Duration) -> Result<()> {
        self.engine.state.memory.tick_clock(elapsed.as_secs_f64() * 1000.0)
    }

    pub fn io(&self) -> ScanIo {
        self.io.clone()
    }

    /// Publish these labels to external devices: `(name, operand, type code)` with
    /// scalar codes only (`Abl`, `A16`, `A16s`, `A32`, `A32s`, `Ar32`, `Ar64`). Values
    /// are snapshotted at every END from then on; an empty list costs nothing.
    /// A label this CPU cannot read is left out and returned with the reason, so
    /// one odd declaration does not take the others away. Call with no external
    /// writes waiting.
    pub fn set_labels(&mut self, labels: Vec<(String, String, &'static str)>) -> Result<Vec<String>> {
        let mut table = LabelTable::default();
        let mut values = Vec::new();
        let mut skipped = Vec::new();
        let memory = &self.engine.state.memory;
        for (name, operand, code) in labels {
            let key = name.to_ascii_uppercase();
            let cell = if table.names.contains_key(&key) {
                Err("duplicate label".into())
            } else {
                Arg::parse(&operand, code, true).and_then(|arg| {
                    let value = read_label(memory, &arg, code)?;
                    Ok((arg, value))
                })
            };
            match cell {
                Ok((arg, value)) => {
                    table.names.insert(key, table.cells.len());
                    table.held.push(memory.held_devices(&arg));
                    table.cells.push((arg, code));
                    values.push(value);
                }
                Err(error) => skipped.push(format!("{name}: {error}")),
            }
        }
        let mut state = self.io.lock()?;
        if !state.pending.is_empty() {
            return Err("labels must be set with no external writes waiting".into());
        }
        state.labels = Arc::new(table);
        state.label_values = values;
        Ok(skipped)
    }

    pub fn scan(&mut self) -> Result<ScanEnd> {
        self.scan_with(|_, _| Ok(()))
    }

    /// Read selected ranges from the successful END's committed CPU memory.
    /// A failed read belongs to its range and does not stop the runner.
    pub fn scan_observed(
        &mut self,
        ranges: &[DeviceRange],
    ) -> Result<(ScanEnd, Vec<Result<Vec<u16>>>)> {
        self.scan_observed_with_inputs(&[], ranges)
    }

    /// Apply the batch once after scheduled inputs and before program execution.
    /// Invalid input batches leave the current scan and its runner intact.
    pub fn scan_observed_with_inputs(
        &mut self,
        inputs: &[DeviceWrite],
        ranges: &[DeviceRange],
    ) -> Result<(ScanEnd, Vec<Result<Vec<u16>>>)> {
        self.scan_observed_with_field_inputs(inputs, &[], ranges)
    }

    pub fn scan_observed_with_field_inputs(
        &mut self,
        inputs: &[DeviceWrite],
        module_inputs: &[ModuleWordWrite],
        ranges: &[DeviceRange],
    ) -> Result<(ScanEnd, Vec<Result<Vec<u16>>>)> {
        for write in module_inputs {
            self.engine.state.memory.units.check(write.unit)?;
        }
        let end = if inputs.is_empty() && module_inputs.is_empty() {
            self.scan()?
        } else {
            let cells = expand_writes(inputs)?;
            self.calculate_scan(|memory| {
                for cell in &cells {
                    cell.apply(memory);
                }
                for write in module_inputs {
                    memory.units.write(write.unit, write.address, write.value);
                }
            })?
            .publish(|_, _| Ok(()))?
        };
        Ok((end, self.committed_values(ranges)))
    }

    pub fn scan_with_fc_trace(
        &mut self,
        inputs: &[DeviceWrite],
        ranges: &[DeviceRange],
        pou: &str,
    ) -> Result<(ScanEnd, Vec<Result<Vec<u16>>>, crate::fc_trace::Trace)> {
        self.scan_with_fc_trace_and_field_inputs(inputs, &[], ranges, pou)
    }

    pub fn scan_with_fc_trace_and_field_inputs(
        &mut self,
        inputs: &[DeviceWrite],
        module_inputs: &[ModuleWordWrite],
        ranges: &[DeviceRange],
        pou: &str,
    ) -> Result<(ScanEnd, Vec<Result<Vec<u16>>>, crate::fc_trace::Trace)> {
        let (result, trace) = crate::fc_trace::capture(pou, || {
            self.scan_observed_with_field_inputs(inputs, module_inputs, ranges)
        });
        let (end, values) = result?;
        Ok((end, values, trace))
    }

    /// Preserve the address trace even when the attempted scan cannot publish an END.
    pub fn scan_with_address_trace_and_field_inputs(
        &mut self,
        inputs: &[DeviceWrite],
        module_inputs: &[ModuleWordWrite],
        ranges: &[DeviceRange],
    ) -> (Result<(ScanEnd, Vec<Result<Vec<u16>>>)>, crate::AddressTrace) {
        crate::address_trace::collect(|| {
            self.scan_observed_with_field_inputs(inputs, module_inputs, ranges)
        })
    }

    pub fn module_word(&self, unit: u32, address: u64) -> Result<u16> {
        let memory = &self.engine.state.memory;
        memory.units.check(unit)?;
        Ok(memory.units.read(unit, address))
    }

    fn committed_values(&self, ranges: &[DeviceRange]) -> Vec<Result<Vec<u16>>> {
        ranges
            .iter()
            .map(|range| {
                let is_bit = range.committed_span()?;
                range.read_values(is_bit, |key, bit| {
                    self.engine.state.memory.link_value(key, bit)
                })
            })
            .collect()
    }

    /// Read from the current successful END without advancing the scan.
    pub fn observe_end(&self, ranges: &[DeviceRange]) -> Result<Vec<Result<Vec<u16>>>> {
        if self.engine.state.number == 0 || self.io.lock()?.stopped {
            return Err("参照できる確定ENDがありません".into());
        }
        Ok(self.committed_values(ranges))
    }

    /// Read one saved scalar label from the same successful END as device watches.
    pub fn observe_label_end(&self, operand: &str, kind: &str) -> Result<serde_json::Value> {
        if self.engine.state.number == 0 || self.io.lock()?.stopped {
            return Err("参照できる確定ENDがありません".into());
        }
        let arg = crate::memory::Arg::parse(operand, kind, true)?;
        use crate::memory::Scalar;
        match self.engine.state.memory.read(&arg)? {
            Scalar::Bool(value) => Ok(serde_json::json!(value)),
            Scalar::Int(value) => Ok(serde_json::json!(value)),
            Scalar::Float(value) => Ok(serde_json::json!(value.as_f64())),
            Scalar::LongReal(value) if value.is_finite() => Ok(serde_json::json!(value)),
            _ => Err("有限値でないため表示できません".into()),
        }
    }

    /// Run a scan with deterministic hooks outside the client lock.
    pub fn scan_with(
        &mut self,
        event: impl FnMut(ScanPhase, &ScanIo) -> Result<()>,
    ) -> Result<ScanEnd> {
        self.calculate_scan(|_| {})?.publish(event)
    }

    pub(crate) fn calculate_refreshed(
        &mut self,
        refresh: &[RefreshRange],
    ) -> Result<PendingEnd<'_>> {
        self.calculate_scan(|memory| apply_refresh(memory, refresh))
    }

    pub(crate) fn supports_parallel_scan(&self) -> bool {
        Arc::strong_count(&self.io.shared) == 1
            && self.engine.state.memory.redundancy.is_none()
            && self.engine.socket.is_none()
    }

    pub(crate) fn calculate_candidate(&mut self, refresh: &[RefreshRange]) -> Result<CpuState> {
        let released = self.released_inputs()?;
        let mut state = self.engine.state.clone();
        self.engine
            .program
            .run_scan(&mut state, Some(&released), |memory| {
                apply_refresh(memory, refresh);
            })?;
        Ok(state)
    }

    pub(crate) fn publish_candidate(&mut self, state: Result<CpuState>) -> Result<ScanEnd> {
        let pending = PendingEnd {
            runner: self,
            published: false,
        };
        pending.runner.engine.state = state?;
        pending.publish(|_, _| Ok(()))
    }

    fn calculate_scan(&mut self, refresh: impl FnOnce(&mut Memory)) -> Result<PendingEnd<'_>> {
        let result = PendingEnd {
            runner: self,
            published: false,
        };
        let released = result.runner.released_inputs()?;
        let engine = &mut result.runner.engine;
        engine.advance_socket()?;
        engine
            .program
            .run_scan(&mut engine.state, Some(&released), refresh)?;
        Ok(result)
    }

    fn released_inputs(&self) -> Result<Arc<Released>> {
        let shared = self.io.lock()?;
        if shared.stopped {
            return Err("scan runner stopped".into());
        }
        Ok(Arc::clone(&shared.released))
    }

    fn publish_end(
        &mut self,
        event: &mut impl FnMut(ScanPhase, &ScanIo) -> Result<()>,
    ) -> Result<ScanEnd> {
        event(ScanPhase::BeforeEnd, &self.io)?;

        let before_cutoff = Instant::now();
        let state = self.io.lock()?;
        let cutoff_locked = Instant::now();
        let accepted: Vec<_> = state.pending.iter().cloned().collect();
        let labels = Arc::clone(&state.labels);
        let applied_through = state.sequence;
        drop(state);
        let cutoff_held = cutoff_locked.elapsed();
        event(ScanPhase::EndCutoff, &self.io)?;
        self.engine.submit_socket()?;

        let started = Instant::now();
        let mut file_register = Vec::new();
        let mut reached = |memory: &Memory, area: &str, first: u32, last: u32| {
            if matches!(area, "R" | "ZR") {
                if let Ok((_, cell)) = memory.device_cell(area, first, last - first + 1) {
                    file_register.extend(cell..=cell + (last - first));
                }
            }
        };
        for request in &accepted {
            match request {
                Request::Devices(cells) => {
                    for cell in cells.iter() {
                        let (area, number) = cell.key();
                        reached(&self.engine.state.memory, area, *number, *number);
                        cell.apply(&mut self.engine.state.memory);
                    }
                }
                Request::Labels(cells) => {
                    for (index, value) in cells.iter() {
                        if let Some((area, first, last)) = &labels.held[*index] {
                            reached(&self.engine.state.memory, area, *first, *last);
                        }
                        // The value was checked against the label's type when accepted,
                        // and the operand was readable when the labels were set.
                        let _ = self
                            .engine
                            .state
                            .memory
                            .write(&labels.cells[*index].0, *value);
                    }
                }
            }
        }
        // A clock set request written by a client takes effect in the same END,
        // so a client that reads SM210 after this END sees the result.
        if !accepted.is_empty() {
            self.engine.state.memory.clock_end_processing();
        }
        let write_apply = started.elapsed();

        let started = Instant::now();
        let mut visible = self.engine.state.memory.device_snapshot();
        let mut label_values = (!labels.cells.is_empty())
            .then(|| label_snapshot_at_end(&self.engine.state.memory, &labels));
        let snapshot_copy = started.elapsed();

        let before_publish = Instant::now();
        let mut state = self.io.lock()?;
        let publish_locked = Instant::now();
        state.pending.drain(..accepted.len());
        if !file_register.is_empty() {
            Arc::make_mut(&mut state.released).file_register.extend(file_register);
        }
        for request in state.pending.iter() {
            match request {
                Request::Devices(cells) => {
                    for cell in cells.iter() {
                        cell.apply_snapshot(&mut visible);
                    }
                }
                Request::Labels(cells) => {
                    if let Some(values) = label_values.as_mut().filter(|_| Arc::ptr_eq(&labels, &state.labels)) {
                        for (index, value) in cells.iter() {
                            if let Ok(bytes) = encode_label(labels.cells[*index].1, *value) {
                                values[*index] = bytes;
                            }
                        }
                    }
                }
            }
        }
        if let Some(values) = label_values.filter(|_| Arc::ptr_eq(&labels, &state.labels)) {
            state.label_values = values;
        }
        let previous = std::mem::replace(&mut state.visible, visible);
        drop(state);
        self.io.published.notify_all();
        let publish_held = publish_locked.elapsed();
        drop(previous);

        let scan = self.engine.state.number;
        self.engine.finish_scan();
        Ok(ScanEnd {
            scan,
            operation_warnings: std::mem::take(&mut self.engine.state.memory.operation_warnings),
            applied_through,
            applied_requests: accepted.len(),
            write_apply,
            snapshot_copy,
            lock_wait: (cutoff_locked - before_cutoff) + (publish_locked - before_publish),
            lock_held: cutoff_held + publish_held,
        })
    }

    pub(crate) fn unit_word_at_end(&self, unit: u32, address: u64) -> Result<u16> {
        if self.engine.state.number == 0 || self.io.lock()?.stopped {
            return Err("参照できる確定ENDがありません".into());
        }
        self.engine.state.memory.units.check(unit)?;
        Ok(self.engine.state.memory.units.read(unit, address))
    }

    /// Compute the diagnostic digest after a successful scan.
    pub fn end_digest(&self) -> Result<String> {
        Ok(self.memory_at_end()?.digest())
    }

    pub(crate) fn memory_at_end(&self) -> Result<&Memory> {
        if self.io.lock()?.stopped {
            return Err("scan runner stopped".into());
        }
        Ok(&self.engine.state.memory)
    }

    /// Sample CPU memory from the last committed scan, before pending SLMP writes.
    pub(crate) fn link_values(
        &self,
        area: &str,
        numbers: std::ops::RangeInclusive<u32>,
        bit: bool,
    ) -> Result<Vec<u16>> {
        let mut key = (area.to_owned(), 0);
        numbers
            .map(|number| {
                key.1 = number;
                self.engine.state.memory.link_value(&key, bit)
            })
            .collect()
    }
}

impl Drop for ScanRunner {
    fn drop(&mut self) {
        self.io.stop();
    }
}

/// A label never written reads as its initial value, which may be a bare zero.
fn read_label(memory: &Memory, arg: &Arg, code: &str) -> Result<Vec<u8>> {
    encode_label(code, arg.code.normalize(memory.read(arg)?)?)
}

/// At END a label that cannot be read shows zero rather than stopping the CPU;
/// [`ScanRunner::set_labels`] already read every label once.
fn label_snapshot_at_end(memory: &Memory, table: &LabelTable) -> Vec<Vec<u8>> {
    table
        .cells
        .iter()
        .map(|(arg, code)| {
            read_label(memory, arg, code)
                .unwrap_or_else(|_| vec![0; label_width(code).unwrap_or(0)])
        })
        .collect()
}

fn apply_refresh(memory: &mut Memory, refresh: &[RefreshRange]) {
    for range in refresh {
        range.apply(memory);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{Arg, Scalar};
    use std::collections::BTreeMap;
    use std::path::Path;
    use std::sync::mpsc;
    use std::thread;

    fn runner(name: &str) -> ScanRunner {
        ScanRunner::new(Engine::new(&fixture(name)).unwrap())
    }

    fn fixture(name: &str) -> gx3sim_ir::TrialIr {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name);
        gx3sim_ir::read_ir(path).unwrap()
    }

    fn words(start: u32, values: &[u16]) -> DeviceWrite {
        DeviceWrite {
            area: "D".into(),
            start,
            values: values.to_vec(),
            unit: AccessUnit::Word,
        }
    }

    fn read_words(io: &ScanIo, area: &str, start: u32, points: usize) -> Vec<u16> {
        io.read(&[DeviceRange {
            area: area.into(),
            start,
            points,
            unit: AccessUnit::Word,
        }])
        .unwrap()
        .pop()
        .unwrap()
    }

    #[test]
    fn a_write_to_zr_releases_a_trial_input_held_on_the_same_word_of_r() {
        for (held, written) in [("R0", "ZR"), ("ZR0", "R"), ("R0", "R")] {
            let mut doc = fixture("relay.json");
            doc.trial.inputs = vec![
                serde_json::from_value(serde_json::json!({"operand": held, "type": "A16", "value": 5})).unwrap(),
            ];
            let mut cpu = ScanRunner::new(Engine::new(&doc).unwrap());
            let io = cpu.io();
            cpu.scan().unwrap();
            assert_eq!(read_words(&io, "ZR", 0, 1), [5]);
            // Another word leaves the input alone.
            for (start, value, shown) in [(1, 7, 5), (0, 8, 8)] {
                io.accept(&[DeviceWrite { area: written.into(), start, values: vec![value], unit: AccessUnit::Word }]).unwrap();
                for _ in 0..3 {
                    cpu.scan().unwrap();
                }
                assert_eq!(read_words(&io, "R", 0, 1), [shown], "{held} {written}{start}");
            }
        }
    }

    #[test]
    fn in_block_1_a_write_releases_a_trial_input_held_on_the_word_that_r_names_there() {
        // R0 of block 1 is ZR32768. ZR0 is R0 of block 0, so a write to it leaves the input alone.
        for (held, area, start, released) in [
            ("R0", "ZR", 32768, true),
            ("ZR32768", "R", 0, true),
            ("R0", "R", 0, true),
            ("R0", "ZR", 0, false),
            ("ZR32768", "ZR", 0, false),
        ] {
            let mut doc = fixture("relay.json");
            doc.trial.inputs = vec![
                serde_json::from_value(serde_json::json!({"operand": held, "type": "A16", "value": 5})).unwrap(),
            ];
            let mut engine = Engine::new(&doc).unwrap();
            engine.state.memory.qdr = Some(("3:FILEREG".into(), 65536));
            engine.state.memory.select_file_register_block(1).unwrap();
            let mut cpu = ScanRunner::new(engine);
            let io = cpu.io();
            cpu.scan().unwrap();
            assert_eq!(read_words(&io, "ZR", 32768, 1), [5], "{held}");
            io.accept(&[DeviceWrite { area: area.into(), start, values: vec![8], unit: AccessUnit::Word }]).unwrap();
            cpu.scan().unwrap();
            // An input that is still held puts its value back over this one.
            let word = Arg::parse("ZR32768", "A16", true).unwrap();
            cpu.engine.state.memory.write(&word, Scalar::Int(9)).unwrap();
            cpu.scan().unwrap();
            let shown = if released { 9 } else { 5 };
            assert_eq!(read_words(&io, "ZR", 32768, 1), [shown], "{held} {area}{start}");
        }
    }

    #[test]
    fn a_label_write_releases_a_trial_input_held_on_that_label() {
        let mut cpu = runner("relay.json");
        let skipped = cpu.set_labels(vec![("L".into(), "_lid/9/1".into(), "A16s")]).unwrap();
        assert!(skipped.is_empty(), "{skipped:?}");
        let io = cpu.io();
        assert!(io.lock().unwrap().released.is_empty());
        io.accept_labels(&[(0, 7i16.to_le_bytes().to_vec())]).unwrap();
        let released = Arc::clone(&io.lock().unwrap().released);
        assert!(released.labels.contains("_lid/9/1"));
        assert!(released.devices.is_empty());
        // Like a device write, the release keeps the run from being checkpointed.
        assert!(cpu.checkpoint().is_err());
    }

    #[test]
    fn a_label_assigned_to_devices_reads_and_writes_them_and_releases_them() {
        let mut cpu = runner("relay.json");
        // GX Works3: global label ALIAS (INT) assigned to D200.
        cpu.engine.state.memory.label_device_aliases =
            BTreeMap::from([("_lid/9/5".into(), ("D".into(), 200))]);
        let skipped = cpu
            .set_labels(vec![
                ("ALIAS".into(), "_lid/9/5".into(), "A16s"),
            ])
            .unwrap();
        assert!(skipped.is_empty(), "{skipped:?}");
        let io = cpu.io();
        let sequence = io
            .accept_labels(&[(0, 77i16.to_le_bytes().to_vec())])
            .unwrap();
        {
            let released = Arc::clone(&io.lock().unwrap().released);
            let numbers = released.devices.get("D").unwrap();
            assert!(numbers.contains(&200), "{numbers:?}");
            assert!(!numbers.contains(&201));
        }
        cpu.scan().unwrap();
        io.wait_applied(sequence).unwrap();
        // The write landed in the devices, which a device read sees.
        assert_eq!(read_words(&io, "D", 200, 1), [77]);
        // A device write shows through the label at the next END.
        let write = words(200, &[5]);
        io.accept(&[write]).unwrap();
        cpu.scan().unwrap();
        assert_eq!(io.read_labels(&[0]).unwrap(), [5i16.to_le_bytes().to_vec()]);
    }

    #[test]
    fn a_label_on_a_relay_the_cpu_drives_is_read_only_and_refuses_the_whole_request() {
        let mut cpu = runner("relay.json");
        cpu.engine.state.memory.label_device_aliases = BTreeMap::from([
            ("_lid/9/1".into(), ("SM".into(), 400)),
            ("_lid/9/2".into(), ("D".into(), 200)),
            ("_lid/9/3".into(), ("SM".into(), 52)),
        ]);
        let skipped = cpu
            .set_labels(vec![
                ("ALWAYS".into(), "_lid/9/1".into(), "Abl"),
                ("PLAIN".into(), "_lid/9/2".into(), "A16s"),
                ("BATTERY".into(), "_lid/9/3".into(), "Abl"),
            ])
            .unwrap();
        assert!(skipped.is_empty(), "{skipped:?}");
        let io = cpu.io();
        let (off, on, seven) = (vec![0, 0], vec![1, 0], 7i16.to_le_bytes().to_vec());
        for request in [vec![(0, off.clone())], vec![(1, seven.clone()), (0, off.clone())], vec![(0, on.clone()), (1, seven.clone())]] {
            assert!(io.accept_labels(&request).unwrap_err().contains("special_relay_write"));
            let state = io.lock().unwrap();
            assert_eq!((state.sequence, state.pending.len()), (0, 0));
            assert!(state.released.is_empty());
        }
        assert_eq!(io.read_labels(&[0, 1]).unwrap(), [on.clone(), vec![0, 0]]);
        assert_eq!(cpu.scan().unwrap().applied_through, 0);
        assert_eq!(io.read_labels(&[0, 1]).unwrap(), [on.clone(), vec![0, 0]]);
        // Other special relays take label writes.
        io.accept_labels(&[(1, seven.clone()), (2, on.clone())]).unwrap();
        cpu.scan().unwrap();
        assert_eq!(io.read_labels(&[1, 2]).unwrap(), [seven, on]);
    }

    fn named_labels(names: &[&str]) -> ScanIo {
        let mut cpu = runner("relay.json");
        let labels = names.iter().map(|name| ((*name).to_owned(), "D110".to_owned(), "A16s")).collect();
        cpu.set_labels(labels).unwrap();
        cpu.io()
    }

    #[test]
    fn label_lookup_says_why_a_name_is_not_found() {
        let io = named_labels(&[
            "STORE[0].ID", "STORE[1].ID", "STORE[2].ID", "STORE[0].ARR[0]", "STORE[0].ARR[1]", "WVAL",
        ]);
        let look = |name: &str| io.lookup_label(name).unwrap();
        assert_eq!(look("STORE[1].ID"), LabelLookup::Found(1, "A16s"));
        // Case and index spelling are lenient.
        assert_eq!(look("store[ 1 ].id"), LabelLookup::Found(1, "A16s"));
        assert_eq!(look("STORE[01].ID"), LabelLookup::Found(1, "A16s"));
        assert_eq!(look("STORE[ 000 ].ID"), LabelLookup::Found(0, "A16s"));
        assert_eq!(look("STORE[0].ARR[01]"), LabelLookup::Found(4, "A16s"));
        assert_eq!(look("wval"), LabelLookup::Found(5, "A16s"));
        // An index beyond the range, outer or inner.
        assert_eq!(look("STORE[3].ID"), LabelLookup::OutOfRange);
        assert_eq!(look("STORE[0].ARR[4]"), LabelLookup::OutOfRange);
        assert_eq!(look("STORE[ 007 ].ID"), LabelLookup::OutOfRange);
        // A structure or array, not a leaf.
        assert_eq!(look("STORE"), LabelLookup::Whole);
        assert_eq!(look("store[0]"), LabelLookup::Whole);
        assert_eq!(look("STORE[0].ARR"), LabelLookup::Whole);
        // Out of range wins on a whole that does not exist.
        assert_eq!(look("STORE[5]"), LabelLookup::OutOfRange);
        // A bad outer index before a whole member array is still an index error.
        assert_eq!(look("STORE[5].ARR"), LabelLookup::OutOfRange);
        // Unknown names; other bracket contents are not normalised.
        assert_eq!(look("NOPE"), LabelLookup::Missing);
        assert_eq!(look("WVAL.X"), LabelLookup::Missing);
        assert_eq!(look("STORE[-1].ID"), LabelLookup::Missing);
        assert_eq!(look("STORE[A].ID"), LabelLookup::Missing);
        assert_eq!(look("STORE[].ID"), LabelLookup::Missing);
        assert_eq!(look("STORE[1"), LabelLookup::Missing);
    }

    #[test]
    fn label_names_are_normalised_inside_brackets_only() {
        assert_eq!(normalize_label_name("A[ 01 ].B[0][007]"), "A[1].B[0][7]");
        assert_eq!(normalize_label_name("A[-1]"), "A[-1]");
        assert_eq!(normalize_label_name("A[1 2]"), "A[1 2]");
        assert_eq!(normalize_label_name("A01"), "A01");
    }

    #[test]
    fn labels_are_read_from_the_published_end_and_written_whole_at_the_next() {
        let mut cpu = runner("relay.json");
        let skipped = cpu
            .set_labels(vec![
                ("Word".into(), "D110".into(), "A16s"),
                ("Double".into(), "D120".into(), "A32s"),
                ("Flag".into(), "M105".into(), "Abl"),
                ("Real".into(), "D130".into(), "Ar32"),
                ("word".into(), "D111".into(), "A16s"),
            ])
            .unwrap();
        assert_eq!(skipped.len(), 1, "{skipped:?}");
        let io = cpu.io();
        assert_eq!(io.find_label("WORD").unwrap(), Some((0, "A16s")));
        assert_eq!(io.find_label("real").unwrap(), Some((3, "Ar32")));
        assert_eq!(io.find_label("none").unwrap(), None);
        assert_eq!(io.read_labels(&[0, 2]).unwrap(), [vec![0, 0], vec![0, 0]]);

        // A wrong width or a bit other than 0/1 refuses the whole request.
        assert!(io.accept_labels(&[(0, vec![1, 0]), (1, vec![1, 0])]).is_err());
        assert!(io.accept_labels(&[(2, vec![2, 0])]).is_err());
        assert!(io.accept_labels(&[(9, vec![0, 0])]).is_err());
        assert_eq!(io.read_labels(&[0]).unwrap(), [vec![0, 0]]);

        let sequence = io
            .accept_labels(&[
                (0, (-5i16).to_le_bytes().to_vec()),
                (1, 70000i32.to_le_bytes().to_vec()),
                (2, vec![1, 0]),
                (3, 1.5f32.to_le_bytes().to_vec()),
            ])
            .unwrap();
        assert_eq!(sequence, 1);
        // Waiting writes are visible to the next read, as device writes are.
        assert_eq!(io.read_labels(&[0]).unwrap(), [(-5i16).to_le_bytes().to_vec()]);
        assert_eq!(read_words(&io, "D", 110, 1), [0]);

        let end = cpu.scan().unwrap();
        assert_eq!(end.applied_through, 1);
        io.wait_applied(sequence).unwrap();
        assert_eq!(
            io.read_labels(&[0, 1, 2, 3]).unwrap(),
            [
                (-5i16).to_le_bytes().to_vec(),
                70000i32.to_le_bytes().to_vec(),
                vec![1, 0],
                1.5f32.to_le_bytes().to_vec(),
            ]
        );
        assert_eq!(read_words(&io, "D", 110, 1), [(-5i16) as u16]);
        assert_eq!(read_words(&io, "D", 120, 2), [70000u32 as u16, (70000u32 >> 16) as u16]);
    }

    #[test]
    fn constant_labels_have_their_value_in_ladder_only_trials() {
        let mut doc = fixture("relay.json");
        assert_eq!(doc.version, 1);
        doc.trial.timed_inputs.clear();
        doc.rows[1].instructions[0].operands[0].operand = "_lid/9/1".into();
        doc.label_constants = vec![(("9".into(), 1), "TRUE".into())];
        let coil = [DeviceRange { area: "M".into(), start: 10, points: 1, unit: AccessUnit::Bit }];
        let mut cpu = ScanRunner::new(Engine::new(&doc).unwrap());
        assert_eq!(cpu.scan_observed(&coil).unwrap().1, [Ok(vec![1])]);
        let mut cpu = ScanRunner::from_checkpoint(&doc, &cpu.checkpoint().unwrap()).unwrap();
        assert_eq!(cpu.scan_observed(&coil).unwrap().1, [Ok(vec![1])]);
    }

    #[test]
    fn word_block_searches_comparison_and_square_root_give_their_values() {
        // The rung X0 -> one instruction, and the D and M devices after the scan.
        let run = |names: [&str; 3], model: [&str; 2], types: &[&str], operands: &[&str]| {
            let mut doc = fixture("relay.json");
            let [written, operation, condition] = names;
            let coil = &mut doc.rows[0].instructions[1];
            coil.ld_operation = written.into();
            coil.operation = operation.into();
            coil.condition = condition.into();
            coil.operands = operands
                .iter()
                .zip(types)
                .map(|(operand, code)| gx3sim_ir::Operand { operand: (*operand).into(), type_code: (*code).into() })
                .collect();
            coil.model = serde_json::from_value(
                serde_json::json!({"name": model[0], "version": model[1], "pulse": condition == "p"}),
            )
            .unwrap();
            doc.rows[0].instructions[0].condition = "a".into();
            doc.rows[0].instructions[0].model = doc.rows[1].instructions[0].model.clone();
            doc.model_versions.push(model[1].into());
            doc.rows.truncate(1);
            doc.plan.sheets.truncate(1);
            doc.trial.inputs.clear();
            doc.trial.timed_inputs.clear();
            let mut cpu = ScanRunner::new(Engine::new(&doc).unwrap());
            let io = cpu.io();
            let on = DeviceWrite { area: "X".into(), start: 0, values: vec![1], unit: AccessUnit::Bit };
            io.accept(&[words(10, &[0x8000, 7, 0xffff, 7]), words(20, &[0x7fff, 7, 0, 8]), words(30, &[4]), on]).unwrap();
            let bits = |area: &str, start, points| DeviceRange { area: area.into(), start, points, unit: AccessUnit::Bit };
            let mut read = || {
                // The writes go in at the end of a scan.
                cpu.scan_observed(&[]).unwrap();
                let result = cpu.scan_observed(&[bits("M", 100, 4), bits("SM", 704, 1)]).unwrap().1;
                let bits: Vec<_> = result.into_iter().flat_map(Result::unwrap).collect();
                (read_words(&io, "D", 40, 3), bits)
            };
            let first = read();
            // Held on with other data, only the form without P runs again.
            io.accept(&[words(10, &[9, 9, 9, 9])]).unwrap();
            (first, read())
        };
        let zero = vec![0; 5];

        // Unsigned: 8000H >= 7FFFH and FFFFH >= 0. Not all are ON.
        let types = ["A16u", "A16u", "Abl", "A16"];
        let block = ["cpu_block", "ld-r08p-block-provisional-1"];
        let compared = (vec![0; 3], vec![1, 1, 1, 0, 0]);
        assert_eq!(
            run(["BKCMP>=P_U", "BKCMP_LE", "p"], block, &types, &["D10", "D20", "M100", "D30"]),
            (compared.clone(), compared)
        );

        // Signed: the value, the position of the first one and how many there are.
        let types = ["A16s", "A16sa", "A16"];
        let search = ["cpu_transfer_clock", "ld-r08p-transfer-clock-provisional-1"];
        for (name, expected) in [("MAX", vec![7, 2, 2]), ("MIN", vec![0x8000, 1, 1])] {
            assert_eq!(
                run([name, name, "a"], search, &types, &["D10", "D40", "D30"]),
                ((expected, zero.clone()), (vec![9, 1, 4], zero.clone())),
                "{name}"
            );
        }

        // The source is unsigned and the fraction is cut off: 181.02 for 8000H.
        let root = ["cpu_data_extended", "ld-r08en-data-extended-provisional-1"];
        assert_eq!(
            run(["SQRT", "SQRT", "a"], root, &["A16", "A16"], &["D10", "D40"]),
            ((vec![181, 0, 0], zero.clone()), (vec![3, 0, 0], zero))
        );
    }

    #[test]
    fn run_pulse_and_clocks_are_published_at_end_and_survive_restore() {
        let mut doc = fixture("relay.json");
        doc.trial.scan_ms = 5.0;
        doc.rows[0].instructions[0].operands[0].operand = "SM402".into();
        let mut cpu = ScanRunner::new(Engine::new(&doc).unwrap());
        let pulses = DeviceRange {
            area: "SM".into(),
            start: 402,
            points: 2,
            unit: AccessUnit::Bit,
        };
        let clocks = DeviceRange {
            area: "SM".into(),
            start: 409,
            points: 5,
            unit: AccessUnit::Bit,
        };
        let coil = DeviceRange {
            area: "Y".into(),
            start: 0,
            points: 1,
            unit: AccessUnit::Bit,
        };
        let ranges = [pulses, clocks, coil];
        assert_eq!(
            cpu.io().read(&ranges).unwrap(),
            [vec![0, 1], vec![0; 5], vec![0]]
        );
        for scan in 0..=400 {
            let (end, observed) = cpu.scan_observed(&ranges).unwrap();
            let ms = scan * 5;
            let first = u16::from(scan == 0);
            let bits = [5, 50, 100, 500, 1000].map(|half| ((ms / half) % 2) as u16);
            let expected = [vec![first, 1 - first], bits.to_vec(), vec![first]];
            assert_eq!(end.scan, scan);
            assert_eq!(observed, expected.clone().map(Ok), "scan {scan}");
            assert_eq!(cpu.io().read(&ranges).unwrap(), expected);
            if scan == 0 || scan == 200 {
                cpu = ScanRunner::from_checkpoint(&doc, &cpu.checkpoint().unwrap()).unwrap();
                assert_eq!(cpu.io().read(&ranges).unwrap(), expected);
            }
        }
    }

    #[test]
    fn sm412_clock_and_rising_contact_follow_virtual_time_across_restart() {
        let mut doc = fixture("relay.json");
        doc.trial.scan_ms = 250.0;
        // The fixture's first row drives Y0 for one scan on a rising contact.
        doc.rows[0].instructions[0].operands[0].operand = "SM412".into();
        let mut cpu = ScanRunner::new(Engine::new(&doc).unwrap());
        let ranges = [("SM", 412), ("Y", 0)].map(|(area, start)| DeviceRange {
            area: area.into(),
            start,
            points: 1,
            unit: AccessUnit::Bit,
        });
        let samples = [(0, 0), (0, 0), (1, 1), (1, 0), (0, 0), (0, 0), (1, 1)];
        for (scan, (clock, pulse)) in samples.into_iter().enumerate() {
            let expected = vec![vec![clock], vec![pulse]];
            let (end, observed) = cpu.scan_observed(&ranges).unwrap();
            assert_eq!(end.scan, scan);
            assert_eq!(observed, [Ok(vec![clock]), Ok(vec![pulse])]);
            assert_eq!(cpu.io().read(&ranges).unwrap(), expected);
            if scan == 2 {
                cpu = ScanRunner::from_checkpoint(&doc, &cpu.checkpoint().unwrap()).unwrap();
                assert_eq!(cpu.io().read(&ranges).unwrap(), expected);
            }
        }
    }

    #[test]
    fn restart_goes_on_from_the_clock_of_the_last_end() {
        let mut doc = fixture("relay.json");
        doc.trial.scan_ms = 700.0;
        doc.latch_ranges = Some(Vec::new());
        let clock = |cpu: &ScanRunner| {
            let memory = cpu.memory_at_end().unwrap();
            (memory.clock_fields().unwrap(), memory.clock_milliseconds().unwrap())
        };
        let mut cpu = ScanRunner::new(Engine::new(&doc).unwrap());
        assert_eq!(clock(&cpu), ([2026, 11, 26, 12, 0, 0, 4], 0));
        let set = [2027, 1, 2, 3, 4, 5, 6].map(|value| value as u16);
        cpu.io()
            .accept(&[
                DeviceWrite { area: "SD".into(), start: 210, values: set.to_vec(), unit: AccessUnit::Word },
                DeviceWrite { area: "SM".into(), start: 210, values: vec![1], unit: AccessUnit::Bit },
            ])
            .unwrap();
        for _ in 0..3 {
            cpu.scan().unwrap();
        }
        // Set at the first END, then two scans of 700 ms.
        assert_eq!(clock(&cpu), ([2027, 1, 2, 3, 4, 6, 6], 400));

        // The first scan reads the clock of the last END, and it advances from there.
        cpu = cpu.restart(&doc).unwrap();
        assert_eq!(cpu.scan_number(), 0);
        assert_eq!(clock(&cpu), ([2027, 1, 2, 3, 4, 6, 6], 400));
        cpu.scan().unwrap();
        assert_eq!(clock(&cpu), ([2027, 1, 2, 3, 4, 6, 6], 400));
        cpu.scan().unwrap();
        assert_eq!(clock(&cpu), ([2027, 1, 2, 3, 4, 7, 6], 100));

        // A new trial starts from the date of the document again.
        cpu = ScanRunner::new(Engine::new(&doc).unwrap());
        assert_eq!(clock(&cpu), ([2026, 11, 26, 12, 0, 0, 4], 0));
    }

    #[test]
    fn calculated_scans_publish_independently_and_apply_writes_at_end() {
        let mut first = runner("relay.json");
        let mut second = runner("relay.json");
        let first_io = first.io();
        let second_io = second.io();
        let first_end = first.calculate_refreshed(&[]).unwrap();
        let second_end = second.calculate_refreshed(&[]).unwrap();
        assert_eq!(read_words(&first_io, "D", 0, 1), [0]);
        assert_eq!(read_words(&second_io, "D", 0, 1), [0]);

        first_end.publish(|_, _| Ok(())).unwrap();
        assert_eq!(read_words(&first_io, "D", 0, 1), [(-5i16) as u16]);
        assert_eq!(read_words(&second_io, "D", 0, 1), [0]);

        assert_eq!(second_io.accept(&[words(40, &[77])]).unwrap(), 1);
        let end = second_end.publish(|_, _| Ok(())).unwrap();
        assert_eq!(
            (end.scan, end.applied_through, end.applied_requests),
            (0, 1, 1)
        );
        assert_eq!(read_words(&second_io, "D", 0, 1), [(-5i16) as u16]);
        assert_eq!(
            second.committed_values(&[DeviceRange {
                area: "D".into(),
                start: 40,
                points: 1,
                unit: AccessUnit::Word,
            }]),
            [Ok(vec![77])]
        );
    }

    #[test]
    fn dropping_a_calculated_scan_preserves_publication_and_stops_the_runner() {
        let mut runner = runner("relay.json");
        let io = runner.io();
        runner.scan().unwrap();
        let previous_elapsed = read_words(&io, "SD", 520, 2);
        let pending = runner.calculate_refreshed(&[]).unwrap();
        assert_eq!(io.accept(&[words(40, &[28])]).unwrap(), 1);
        drop(pending);

        assert_eq!(read_words(&io, "SD", 520, 2), previous_elapsed);
        assert_eq!(read_words(&io, "D", 40, 1), [28]);
        assert_eq!(runner.scan_number(), 1);
        assert!(runner.end_digest().is_err());
        assert!(runner.checkpoint().is_err());
        assert!(runner.scan().is_err());
        assert!(io.accept(&[words(40, &[30])]).is_err());
    }

    #[test]
    fn a_writer_can_wait_for_the_end_that_applies_its_request() {
        let mut runner = runner("relay.json");
        let io = runner.io();
        let sequence = io.accept(&[words(40, &[7])]).unwrap();
        let waiter = {
            let io = io.clone();
            thread::spawn(move || io.wait_applied(sequence))
        };
        thread::sleep(Duration::from_millis(50));
        assert!(!waiter.is_finished(), "The wait lasts until an END applies the request");
        runner.scan().unwrap();
        waiter.join().unwrap().unwrap();
        // Already applied: returns at once.
        io.wait_applied(sequence).unwrap();

        // A runner that stops before the next END releases the waiting writer with an error.
        let sequence = io.accept(&[words(40, &[8])]).unwrap();
        let waiter = {
            let io = io.clone();
            thread::spawn(move || io.wait_applied(sequence))
        };
        thread::sleep(Duration::from_millis(50));
        io.stop();
        assert!(waiter.join().unwrap().is_err());
    }

    #[test]
    fn a_request_after_cutoff_remains_visible_and_waits_for_the_next_end() {
        let mut runner = runner("relay.json");
        let io = runner.io();
        assert_eq!(io.accept(&[words(40, &[0x12, 0x34])]).unwrap(), 1);
        let end = runner
            .scan_with(|phase, io| {
                if phase == ScanPhase::BeforeEnd {
                    assert_eq!(read_words(io, "D", 40, 3), [0x12, 0x34, 0]);
                    assert_eq!(io.accept(&[words(40, &[0x3456])])?, 2);
                } else {
                    let io = io.clone();
                    let (ready, done) = mpsc::channel();
                    let writer = thread::spawn(move || {
                        ready
                            .send(io.accept(&[words(41, &[0x89ab, 0xcdef])]))
                            .unwrap();
                    });
                    assert_eq!(done.recv_timeout(Duration::from_secs(5)).unwrap()?, 3);
                    writer.join().unwrap();
                }
                Ok(())
            })
            .unwrap();
        assert_eq!(
            (end.scan, end.applied_through, end.applied_requests),
            (0, 2, 2)
        );
        assert_eq!(read_words(&io, "D", 40, 3), [0x3456, 0x89ab, 0xcdef]);
        let watch = DeviceRange {
            area: "D".into(),
            start: 40,
            points: 3,
            unit: AccessUnit::Word,
        };
        assert_eq!(
            runner.committed_values(&[watch]),
            [Ok(vec![0x3456, 0x34, 0])]
        );
        let low = Arg::parse("D41", "A16", false).unwrap();
        assert_eq!(
            runner.engine.state.memory.read(&low).unwrap(),
            Scalar::Int(0x34)
        );
        let end = runner.scan().unwrap();
        assert_eq!(
            (end.scan, end.applied_through, end.applied_requests),
            (1, 3, 1)
        );
        let pair = Arg::parse("D41", "A32", false).unwrap();
        assert_eq!(
            runner.engine.state.memory.read(&pair).unwrap(),
            Scalar::Int(0xcdef_89ab)
        );
        let bit = Arg::parse("M{b=d{s=D:a=41:vt=nn}:m=c{s=Dots:v=3}}", "Abl", false).unwrap();
        assert_eq!(
            runner.engine.state.memory.read(&bit).unwrap(),
            Scalar::Bool(true)
        );
    }

    #[test]
    fn observation_and_bad_ranges_preserve_each_end_digest() {
        let mut observed = runner("relay.json");
        let mut plain = runner("relay.json");
        let watch = |area: &str, start, unit| DeviceRange {
            area: area.into(),
            start,
            unit,
            points: 1,
        };
        let watches = [
            watch("SM", 400, AccessUnit::Bit),
            watch("SM", 399, AccessUnit::Word),
            watch("D", 0, AccessUnit::Bit),
        ];
        assert!(observed.observe_end(&watches).is_err());
        for _ in 0..4 {
            let (end, values) = observed.scan_observed(&watches).unwrap();
            assert_eq!(end.scan, plain.scan().unwrap().scan);
            assert_eq!(values[0], Ok(vec![1]));
            assert_eq!(values[1].as_ref().unwrap()[0] & 3, 2);
            assert!(values[2].is_err());
            assert_eq!(observed.observe_end(&watches).unwrap(), values);
            assert_eq!(observed.end_digest().unwrap(), plain.end_digest().unwrap());
        }
    }

    #[test]
    fn scan_start_inputs_override_scheduled_inputs_once_and_validate_atomically() {
        let mut runner = runner("relay.json");
        let inputs = [words(0, &[123]), words(u32::MAX, &[1, 2])];
        assert!(runner.scan_observed_with_inputs(&inputs, &[]).is_err());
        assert_eq!(read_words(&runner.io(), "D", 0, 1), [0]);
        let watch = [DeviceRange {
            area: "D".into(),
            start: 0,
            points: 1,
            unit: AccessUnit::Word,
        }];
        let (end, values) = runner
            .scan_observed_with_inputs(&inputs[..1], &watch)
            .unwrap();
        assert_eq!((end.scan, end.applied_through), (0, 0));
        assert_eq!(values, [Ok(vec![123])]);
        assert_eq!(
            runner.scan_observed(&watch).unwrap().1,
            [Ok(vec![(-5i16) as u16])]
        );
    }

    #[test]
    fn rejected_request_changes_neither_published_values_nor_sequence() {
        let mut runner = runner("relay.json");
        let io = runner.io();
        let rejected = io.accept(&[
            words(40, &[42]),
            DeviceWrite {
                area: "SM".into(),
                start: 399,
                values: vec![1, 0],
                unit: AccessUnit::Bit,
            },
        ]);
        assert!(rejected.unwrap_err().contains("special_relay_write"));
        assert!(io.accept(&[words(u32::MAX, &[1, 2])]).is_err());
        assert_eq!(read_words(&io, "D", 40, 1), [0]);
        assert_eq!(read_words(&io, "SM", 399, 1)[0] & 3, 2);
        assert_eq!(io.accept(&[words(40, &[12])]).unwrap(), 1);
        assert_eq!(runner.scan().unwrap().applied_requests, 1);
        assert_eq!(read_words(&io, "D", 40, 1), [12]);
    }

    #[test]
    fn a_failed_scan_keeps_the_last_end_and_accepted_readbacks() {
        let mut runner = runner("fbd-divzero.json.gz");
        let io = runner.io();
        runner.scan().unwrap();
        assert_eq!(read_words(&io, "SD", 520, 2), [0, 0]);
        io.accept(&[words(40, &[28])]).unwrap();
        let error = runner.scan().unwrap_err();
        assert!(error.contains("division_by_zero"), "{error}");
        assert_eq!(read_words(&io, "SD", 520, 2), [0, 0]);
        assert_eq!(read_words(&io, "D", 40, 1), [28]);
        assert_eq!(
            io.accept(&[words(40, &[99])]).unwrap_err(),
            "scan runner stopped"
        );
        assert!(runner.end_digest().is_err());
        assert!(runner.observe_end(&[]).is_err());
        assert!(runner.scan().is_err());
    }

    #[test]
    fn zero_division_publishes_a_warning_and_keeps_the_destination() {
        let mut ir = fixture("fbd-divzero.json.gz");
        ir.trial.operation_error = "skip-zero".into();
        let mut runner = ScanRunner::new(Engine::new(&ir).unwrap());
        let io = runner.io();
        let clean = runner.scan().unwrap();
        assert_eq!(clean.operation_warnings.count, 0);

        let warning = runner
            .scan_observed_with_inputs(&[words(40, &[28])], &[])
            .unwrap()
            .0;
        assert_eq!(warning.scan, 1);
        assert_eq!(warning.operation_warnings.count, 1);
        assert!(warning
            .operation_warnings
            .first
            .unwrap()
            .contains("division_by_zero"));
        assert_eq!(read_words(&io, "D", 40, 1), [28]);
        assert_eq!(read_words(&io, "SD", 0, 1), [0x3400]);

        let restored = runner
            .scan_observed_with_inputs(&[words(0, &[10, 2])], &[])
            .unwrap()
            .0;
        assert_eq!(restored.scan, 2);
        assert_eq!(restored.operation_warnings.count, 0);
        assert_eq!(read_words(&io, "D", 40, 1), [5]);
    }
}
