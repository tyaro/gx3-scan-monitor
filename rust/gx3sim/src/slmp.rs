//! Binary SLMP server for the simulator's published device image.
use gx3sim_engine::scan_boundary::{
    normalize_label_name, AccessUnit, DeviceRange, DeviceWrite, LabelLookup, ScanIo, ScanRunner,
};
use gx3sim_engine::Engine;
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

const COMMAND: u16 = 0xc059;
const DEVICE: u16 = 0xc056;
const LENGTH: u16 = 0xc061;
const CONTENT: u16 = 0xc05c;
/// The number of points of a random access in bit units is out of range.
const RANDOM_BITS: u16 = 0xc053;
/// The number of points of a random access in word units is out of range.
const RANDOM_POINTS: u16 = 0xc054;
// End codes of label access (041C/141B), measured on an R08ENCPU for both commands.
/// The label does not exist, or lacks "Access from External Device".
const LABEL: u16 = 0x40c0;
/// An index is outside the array (`BANTO_ARR[4]` with 0..3).
const LABEL_INDEX: u16 = 0x40c1;
/// The name is a whole structure or array, not a leaf.
const LABEL_WHOLE: u16 = 0x40ce;
/// Several names in one request and one of them is missing (or lacks external
/// access): the whole request is refused. An out-of-range or whole name among
/// several keeps its own code (`LABEL_INDEX` / `LABEL_WHOLE`).
const LABEL_REQUEST: u16 = 0x4030;
/// A 141B data length that does not match the label's type, also when mixed with
/// correct items. The whole request is refused and nothing is written.
const LABEL_LENGTH: u16 = 0x40cb;
const MAX_DATA: usize = u16::MAX as usize - 2;

type Reply = Result<Vec<u8>, u16>;
pub(crate) const REMOTE_STATE: u16 = CONTENT;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RunClear {
    None,
    NonLatched,
    All,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RemoteControl {
    Run(RunClear),
    Stop,
    Reset,
}

fn remote_control(opcode: u16, sub: u16, payload: &[u8]) -> Result<RemoteControl, u16> {
    if sub != 0 {
        return Err(COMMAND);
    }
    match opcode {
        0x1001 if payload.len() != 4 => Err(LENGTH),
        0x1001 => {
            if !matches!(word(payload), 1 | 3) || payload[3] != 0 {
                return Err(CONTENT);
            }
            let clear = match payload[2] {
                0 => RunClear::None,
                1 => RunClear::NonLatched,
                2 => RunClear::All,
                _ => return Err(CONTENT),
            };
            Ok(RemoteControl::Run(clear))
        }
        0x1002 | 0x1006 if payload.len() != 2 => Err(LENGTH),
        0x1002 | 0x1006 if word(payload) != 1 => Err(CONTENT),
        0x1002 => Ok(RemoteControl::Stop),
        0x1006 => Ok(RemoteControl::Reset),
        _ => Err(COMMAND),
    }
}

struct Data<'a>(&'a [u8]);

impl<'a> Data<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], u16> {
        let (read, remaining) = self.0.split_at_checked(count).ok_or(LENGTH)?;
        self.0 = remaining;
        Ok(read)
    }

    fn byte(&mut self) -> Result<u8, u16> {
        Ok(self.take(1)?[0])
    }

    fn word(&mut self) -> Result<u16, u16> {
        Ok(word(self.take(2)?))
    }

    fn device(&mut self, extended: bool) -> Result<(&'static str, bool, u32), u16> {
        let number = if extended {
            u32::from_le_bytes(self.take(4)?.try_into().unwrap())
        } else {
            let bytes = self.take(3)?;
            u32::from_le_bytes([bytes[0], bytes[1], bytes[2], 0])
        };
        let code = if extended {
            self.word()?
        } else {
            self.byte()?.into()
        };
        let (area, bit) = match code {
            0x91 => ("SM", true),
            0xa9 => ("SD", false),
            0x9c => ("X", true),
            0x9d => ("Y", true),
            0x90 => ("M", true),
            0x92 => ("L", true),
            0x93 => ("F", true),
            0x94 => ("V", true),
            0xa0 => ("B", true),
            0xa8 => ("D", false),
            0xb4 => ("W", false),
            0xa1 => ("SB", true),
            0xb5 => ("SW", false),
            0xaf => ("R", false),
            0xb0 => ("ZR", false),
            0xcc => ("Z", false),
            _ => return Err(DEVICE),
        };
        Ok((area, bit, number))
    }

    fn end(&self) -> Result<(), u16> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(LENGTH)
        }
    }
}

fn word(data: &[u8]) -> u16 {
    u16::from_le_bytes([data[0], data[1]])
}

// MELSEC SLMP Reference Manual, Read Type Name (0101), iQ-R CPU modules.
fn read_type_name(model: &str) -> Reply {
    let code: u16 = match model {
        "R00CPU" => 0x48a0,
        "R01CPU" => 0x48a1,
        "R02CPU" => 0x48a2,
        "R04CPU" => 0x4800,
        "R04ENCPU" => 0x4805,
        "R08CPU" => 0x4801,
        "R08ENCPU" => 0x4806,
        "R08PCPU" => 0x4841,
        "R08PSFCPU" => 0x4851,
        "R08SFCPU" => 0x4891,
        "R16CPU" => 0x4802,
        "R16ENCPU" => 0x4807,
        "R16PCPU" => 0x4842,
        "R16PSFCPU" => 0x4852,
        "R16SFCPU" => 0x4892,
        "R32CPU" => 0x4803,
        "R32ENCPU" => 0x4808,
        "R32PCPU" => 0x4843,
        "R32PSFCPU" => 0x4853,
        "R32SFCPU" => 0x4893,
        "R120CPU" => 0x4804,
        "R120ENCPU" => 0x4809,
        "R120PCPU" => 0x4844,
        "R120PSFCPU" => 0x4854,
        "R120SFCPU" => 0x4894,
        _ => return Err(COMMAND),
    };
    let mut reply = model.as_bytes().to_vec();
    reply.resize(16, b' ');
    reply.extend(code.to_le_bytes());
    Ok(reply)
}

/// Label write allowlist entry `entry` covers `name` (both upper case): the label
/// itself, or anything under it (`STORE` covers `STORE[1].ID`, `STORE[1]` its members).
pub(crate) fn label_covers(entry: &str, name: &str) -> bool {
    name.strip_prefix(entry)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '[']))
}

// SLMP data type IDs for label access.
fn label_type_id(code: &str) -> Option<u8> {
    Some(match code {
        "Abl" => 1,
        "A16" => 2,
        "A32" => 3,
        "A16s" => 4,
        "A32s" => 5,
        "Ar32" => 6,
        "Ar64" => 7,
        _ => return None,
    })
}

fn label_data_len(code: &str) -> usize {
    match code {
        "Ar64" => 8,
        "A32" | "A32s" | "Ar32" => 4,
        _ => 2,
    }
}

/// Array label read (041C) and write (141B), subcommand 0000, without abbreviations.
/// A whole request is answered or applied, or refused with nothing written.
fn labels(
    io: &ScanIo,
    write: bool,
    payload: &[u8],
    label_writes: Option<&[String]>,
    reply_after_end: bool,
) -> Reply {
    let mut data = Data(payload);
    let count = usize::from(data.word()?);
    if data.word()? != 0 || count == 0 {
        return Err(CONTENT);
    }
    let mut items = Vec::with_capacity(count.min(1024));
    for _ in 0..count {
        let length = usize::from(data.word()?);
        let units: Vec<u16> = data
            .take(length * 2)?
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_le_bytes)
            .collect();
        let name = String::from_utf16(&units).map_err(|_| CONTENT)?;
        let value = if write {
            let length = usize::from(data.word()?);
            Some(data.take(length)?)
        } else {
            None
        };
        items.push((normalize_label_name(&name.to_ascii_uppercase()), value));
    }
    data.end()?;
    let mut found = Vec::with_capacity(items.len());
    for (name, value) in &items {
        let (index, code) = match io.lookup_label(name).map_err(|_| LABEL)? {
            LabelLookup::Found(index, code) => (index, code),
            // Precedence between different kinds of failure in one request is
            // unmeasured: the first failing name in request order decides, and a
            // lookup failure or a length mismatch on an earlier name comes first.
            LabelLookup::Missing if items.len() > 1 => return Err(LABEL_REQUEST),
            LabelLookup::Missing => return Err(LABEL),
            LabelLookup::OutOfRange => return Err(LABEL_INDEX),
            LabelLookup::Whole => return Err(LABEL_WHOLE),
        };
        let type_id = label_type_id(code).ok_or(LABEL)?;
        if value.is_some_and(|value| value.len() != label_data_len(code)) {
            return Err(LABEL_LENGTH);
        }
        found.push((index, type_id));
    }
    if write {
        if label_writes.is_some_and(|entries| {
            items
                .iter()
                .any(|(name, _)| !entries.iter().any(|entry| label_covers(entry, name)))
        }) {
            return Err(DEVICE);
        }
        // The same code as a device write to such a relay.
        let indexes: Vec<_> = found.iter().map(|(index, _)| *index).collect();
        io.check_label_writes(&indexes).map_err(|_| DEVICE)?;
        let writes: Vec<_> = found
            .iter()
            .zip(&items)
            .map(|((index, _), (_, value))| (*index, value.unwrap_or_default().to_vec()))
            .collect();
        let sequence = io.accept_labels(&writes).map_err(|_| CONTENT)?;
        // A CPU answers a write after the END that applied it.
        if reply_after_end {
            io.wait_applied(sequence).map_err(|_| DEVICE)?;
        }
        return Ok(Vec::new());
    }
    let indexes: Vec<_> = found.iter().map(|(index, _)| *index).collect();
    let values = io.read_labels(&indexes).map_err(|_| LABEL)?;
    let mut reply = (count as u16).to_le_bytes().to_vec();
    for ((_, type_id), value) in found.iter().zip(values) {
        reply.extend([*type_id, 0]);
        reply.extend((value.len() as u16).to_le_bytes());
        reply.extend(value);
        if reply.len() > MAX_DATA {
            return Err(LENGTH);
        }
    }
    Ok(reply)
}

fn command(
    io: &ScanIo,
    opcode: u16,
    sub: u16,
    payload: &[u8],
    allowed: Option<&[DeviceRange]>,
    label_writes: Option<&[String]>,
    reply_after_end: bool,
) -> Reply {
    let mut data = Data(payload);
    match (opcode, sub) {
        (0x0101, 0) => return read_type_name(io.cpu_model().ok_or(COMMAND)?),
        (0x041c, 0) => return labels(io, false, payload, label_writes, reply_after_end),
        (0x141b, 0) => return labels(io, true, payload, label_writes, reply_after_end),
        (0x041c | 0x141b, _) => return Err(COMMAND),
        (0x0619, _) => {
            let points = usize::from(data.word()?);
            data.take(points)?;
            data.end()?;
            return Ok(payload.to_vec());
        }
        (_, 0..=3) => (),
        _ => return Err(COMMAND),
    }
    let bit_units = sub & 1 != 0;
    let extended = sub & 2 != 0;
    let unit = if bit_units {
        AccessUnit::Bit
    } else {
        AccessUnit::Word
    };
    let write = matches!(opcode, 0x1401 | 0x1402 | 0x1406);
    let (word_items, items) = match opcode {
        0x0401 | 0x1401 => (1, 1),
        0x1402 if bit_units => (0, usize::from(data.byte()?)),
        0x0403 | 0x1402 | 0x0406 | 0x1406 if !bit_units => {
            let words = usize::from(data.byte()?);
            (words, words + usize::from(data.byte()?))
        }
        _ => return Err(COMMAND),
    };
    // Words and double words together, 1 or more. ZR counts twice on a High Performance model QCPU
    // only, and the CPUs here are iQ-R. The manuals do not tell the code of no points at all.
    if opcode == 0x0403 && !(1..=if extended { 96 } else { 192 }).contains(&items) {
        return Err(RANDOM_POINTS);
    }
    // A random write counts the size of what it writes, so double words weigh more than words.
    if opcode == 0x1402 {
        let doubles = items - word_items;
        if bit_units && !(1..=if extended { 94 } else { 188 }).contains(&items) {
            return Err(RANDOM_BITS);
        }
        if !bit_units && !(1..=if extended { 960 } else { 1920 }).contains(&(word_items * 12 + doubles * 14)) {
            return Err(RANDOM_POINTS);
        }
    }
    let mut writes = Vec::new();
    let mut reads = Vec::new();
    let mut reply_size = 0;
    for index in 0..items {
        let (area, bit_device, start) = data.device(extended)?;
        let points = match opcode {
            0x0401 | 0x1401 | 0x0406 | 0x1406 => usize::from(data.word()?),
            _ if bit_units || index < word_items => 1,
            _ => 2,
        };
        if matches!(opcode, 0x0401 | 0x1401)
            && !(1..=if bit_units { 7168 } else { 960 }).contains(&points)
        {
            return Err(CONTENT);
        }
        if (bit_units || matches!(opcode, 0x0406 | 0x1406) && index >= word_items) && !bit_device {
            return Err(DEVICE);
        }
        if write {
            let values = if !bit_units {
                data.take(points * 2)?
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .copied()
                    .map(u16::from_le_bytes)
                    .collect()
            } else if opcode == 0x1402 {
                vec![u16::from(if extended {
                    data.word()? != 0
                } else {
                    data.byte()? != 0
                })]
            } else {
                let packed = data.take(points.div_ceil(2))?;
                (0..points)
                    .map(|i| u16::from((packed[i / 2] >> (4 * (1 - i % 2))) & 1))
                    .collect()
            };
            if points != 0 {
                writes.push(DeviceWrite {
                    area: area.into(),
                    start,
                    values,
                    unit,
                });
            }
        } else if points != 0 {
            reply_size += if bit_units {
                points.div_ceil(2)
            } else {
                points * 2
            };
            if reply_size > MAX_DATA {
                return Err(LENGTH);
            }
            reads.push(DeviceRange {
                area: area.into(),
                start,
                points,
                unit,
            });
        }
    }
    data.end()?;
    if write {
        if allowed.is_some_and(|ranges| {
            writes.iter().any(|write| {
                !ranges.iter().any(|range| {
                    range.area == write.area
                        && range.unit == write.unit
                        && write.start.checked_sub(range.start).is_some_and(|offset| {
                            (offset as usize)
                                .checked_add(write.values.len())
                                .is_some_and(|end| end <= range.points)
                        })
                })
            })
        }) {
            return Err(DEVICE);
        }
        if !writes.is_empty() {
            let sequence = io.accept(&writes).map_err(|_| DEVICE)?;
            // A CPU answers a write after the END that applied it.
            if reply_after_end {
                io.wait_applied(sequence).map_err(|_| DEVICE)?;
            }
        }
        return Ok(Vec::new());
    }
    let mut reply = Vec::with_capacity(reply_size);
    for values in io.read(&reads).map_err(|_| DEVICE)? {
        if bit_units {
            reply.extend(
                values
                    .chunks(2)
                    .map(|pair| ((pair[0] << 4) | pair.get(1).unwrap_or(&0)) as u8),
            );
        } else {
            reply.extend(values.into_iter().flat_map(u16::to_le_bytes));
        }
    }
    Ok(reply)
}

fn header_len(prefix: &[u8]) -> Option<usize> {
    match prefix.get(..2)? {
        [0x50, 0] => Some(2),
        [0x54, 0] => Some(6),
        _ => None,
    }
}

#[cfg(test)]
fn handle(io: &ScanIo, request: &[u8]) -> Option<Vec<u8>> {
    handle_with_policy(Some(io), request, None, None, None, false)
}

fn handle_with_policy(
    io: Option<&ScanIo>,
    request: &[u8],
    allowed: Option<&[DeviceRange]>,
    label_writes: Option<&[String]>,
    control: Option<&dyn Fn(RemoteControl) -> Result<(), u16>>,
    reply_after_end: bool,
) -> Option<Vec<u8>> {
    let head = header_len(request)?;
    let body = request.get(head + 7..)?;
    let code = body.get(2..6)?;
    let route = &request[head..head + 5];
    let opcode = word(code);
    let sub = word(&code[2..]);
    let result = if usize::from(word(&request[head + 5..])) != body.len() {
        Err(LENGTH)
    } else if matches!(opcode, 0x1001 | 0x1002 | 0x1006) {
        match control {
            Some(execute) if route == [0, 0xff, 0xff, 3, 0] => {
                match remote_control(opcode, sub, &body[6..]).and_then(execute) {
                    // A successful 1006/0000 ends this TCP connection without a response.
                    Ok(()) if opcode == 0x1006 => return None,
                    Ok(()) => Ok(Vec::new()),
                    Err(code) => Err(code),
                }
            }
            _ => Err(COMMAND),
        }
    } else {
        command(io?, opcode, sub, &body[6..], allowed, label_writes, reply_after_end)
    };
    let (end, data) = match result {
        Ok(data) if data.len() <= MAX_DATA => (0, data),
        other => {
            let end = other.err().unwrap_or(LENGTH);
            (end, [route, code].concat())
        }
    };
    let mut reply = if head == 2 {
        vec![0xd0, 0]
    } else {
        vec![0xd4, 0, request[2], request[3], 0, 0]
    };
    reply.extend(route);
    reply.extend(((data.len() + 2) as u16).to_le_bytes());
    reply.extend(end.to_le_bytes());
    reply.extend(data);
    Some(reply)
}

fn read_request(stream: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut prefix = [0; 2];
    stream.read_exact(&mut prefix)?;
    let Some(head) = header_len(&prefix) else {
        return Ok(None);
    };
    let mut frame = vec![0; head + 7];
    frame[..2].copy_from_slice(&prefix);
    stream.read_exact(&mut frame[2..])?;
    let length = usize::from(word(&frame[head + 5..]));
    frame.resize(head + 7 + length, 0);
    stream.read_exact(&mut frame[head + 7..])?;
    Ok(Some(frame))
}

fn respond(mut stream: TcpStream, handle: impl Fn(&[u8]) -> Option<Vec<u8>>) -> io::Result<()> {
    while let Some(request) = read_request(&mut stream)? {
        let Some(reply) = handle(&request) else {
            break;
        };
        stream.write_all(&reply)?;
    }
    Ok(())
}

/// While there is no I/O (the PLC has no power), a request closes its connection.
pub(crate) fn serve(
    listener: TcpListener,
    current: tokio::sync::watch::Receiver<Option<ScanIo>>,
) -> io::Result<()> {
    serve_requests(listener, move |request| {
        // Close before looking at the request: the refusal of an operation is an answer too.
        let io = current.borrow().clone()?;
        handle_with_policy(Some(&io), request, None, None, None, false)
    })
}

pub(crate) fn serve_monitor(
    listener: TcpListener,
    current: tokio::sync::watch::Receiver<Option<ScanIo>>,
    allowed: Vec<DeviceRange>,
    label_writes: Vec<String>,
    control: Option<impl Fn(RemoteControl) -> Result<(), u16> + Send + Sync + 'static>,
    reply_after_end: bool,
) -> io::Result<()> {
    serve_requests(listener, move |request| {
        // The owner may replace the published I/O while the remote call is waiting.
        let io = current.borrow().clone();
        handle_with_policy(
            io.as_ref(),
            request,
            Some(&allowed),
            Some(&label_writes),
            control
                .as_ref()
                .map(|control| control as &dyn Fn(RemoteControl) -> Result<(), u16>),
            reply_after_end,
        )
    })
}

fn serve_requests(
    listener: TcpListener,
    handle: impl Fn(&[u8]) -> Option<Vec<u8>> + Send + Sync + 'static,
) -> io::Result<()> {
    let handle = Arc::new(handle);
    thread::Builder::new()
        .name("slmp".into())
        .spawn(move || {
            for stream in listener.incoming() {
                match stream {
                    Ok(stream) => {
                        let handle = Arc::clone(&handle);
                        if let Err(error) = thread::Builder::new().spawn(move || {
                            let _ = respond(stream, |request| handle(request));
                        }) {
                            eprintln!("SLMP: {error}");
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => {
                        eprintln!("SLMP: {error}");
                        break;
                    }
                }
            }
        })
        .map(|_| ())
}

pub(crate) fn bind(endpoint: &str) -> Result<TcpListener, String> {
    let endpoint = if endpoint.parse::<u16>().is_ok() {
        format!("127.0.0.1:{endpoint}")
    } else {
        endpoint.to_owned()
    };
    TcpListener::bind(&endpoint).map_err(|e| format!("SLMP {endpoint}: {e}"))
}

/// Plain SLMP mode: every device is writable, so every external-access label in
/// `labels` (from [`gx3sim_reader::input_labels::InputLabels::external_leaves`]) is too.
pub(crate) fn run(
    engine: Engine,
    labels: Vec<(String, String, &'static str)>,
    endpoint: &str,
    scan_ms: f64,
    count: Option<u64>,
    realtime: bool,
    digests: bool,
) -> Result<(), String> {
    let period = Duration::try_from_secs_f64(scan_ms / 1000.0).map_err(|e| e.to_string())?;
    let listener = bind(endpoint)?;
    let address = listener.local_addr().map_err(|e| e.to_string())?;
    let mut runner = ScanRunner::new(engine);
    for skipped in runner.set_labels(labels)? {
        eprintln!("SLMPのラベルアクセスから除外しました: {skipped}");
    }
    serve(listener, tokio::sync::watch::channel(Some(runner.io())).1).map_err(|e| e.to_string())?;
    eprintln!("SLMP TCP {address} 待受開始");
    for scan in 0..count.unwrap_or(u64::MAX) {
        let start = Instant::now();
        let end = runner.scan()?;
        crate::report_operation_warnings(None, end.scan, &end.operation_warnings);
        if digests {
            println!("END SHA-256 {scan} {}", runner.end_digest()?);
        }
        if realtime && count != Some(scan + 1) {
            thread::sleep(period.saturating_sub(start.elapsed()));
        }
    }
    if let Some(count) = count {
        println!("試走 {count} スキャン完了");
    }
    Ok(())
}

#[cfg(all(test, gx3sim_private_regressions))]
#[path = "../../../private-regressions/gx3sim/slmp_replay.rs"]
mod replay_test;

#[cfg(test)]
mod tests {
    use super::*;

    const ROUTE: [u8; 5] = [0, 0xff, 0xff, 3, 0];

    fn runner() -> ScanRunner {
        let ir = serde_json::from_str(include_str!(
            "../../gx3sim-engine/tests/fixtures/relay.json"
        ))
        .unwrap();
        ScanRunner::new(Engine::new(&ir).unwrap())
    }

    fn request(prefix: &[u8], command: u16, sub: u16, data: &[u8]) -> Vec<u8> {
        let mut frame = prefix.to_vec();
        frame.extend(ROUTE);
        frame.extend((6 + data.len() as u16).to_le_bytes());
        frame.extend(16u16.to_le_bytes());
        frame.extend(command.to_le_bytes());
        frame.extend(sub.to_le_bytes());
        frame.extend(data);
        frame
    }

    fn query(io: &ScanIo, command: u16, sub: u16, data: &[u8]) -> (u16, Vec<u8>) {
        let reply = handle(io, &request(&[0x50, 0], command, sub, data)).unwrap();
        assert_eq!(&reply[..7], &[0xd0, 0, 0, 0xff, 0xff, 3, 0]);
        assert_eq!(usize::from(word(&reply[7..])), reply.len() - 9);
        (word(&reply[9..]), reply[11..].to_vec())
    }

    #[test]
    fn remote_control_validates_frames_and_disconnects_after_reset() {
        use std::cell::RefCell;

        let io = runner().io();
        let operations = RefCell::new(Vec::new());
        let execute = |operation| {
            operations.borrow_mut().push(operation);
            Ok(())
        };
        let dispatch = |opcode, sub, payload: &[u8]| {
            let frame = request(&[0x50, 0], opcode, sub, payload);
            handle_with_policy(Some(&io), &frame, Some(&[]), None, Some(&execute), false)
        };
        assert_eq!(word(&dispatch(0x1001, 0, &[3, 0, 1, 0]).unwrap()[9..]), 0);
        assert_eq!(word(&dispatch(0x1002, 0, &[1, 0]).unwrap()[9..]), 0);
        assert_eq!(
            word(&dispatch(0x1001, 0, &[1, 0, 3, 0]).unwrap()[9..]),
            CONTENT
        );
        assert_eq!(word(&dispatch(0x1006, 1, &[1, 0]).unwrap()[9..]), COMMAND);
        assert_eq!(word(&dispatch(0x1006, 0, &[1]).unwrap()[9..]), LENGTH);
        assert!(dispatch(0x1006, 0, &[1, 0]).is_none());
        assert_eq!(
            *operations.borrow(),
            [
                RemoteControl::Run(RunClear::NonLatched),
                RemoteControl::Stop,
                RemoteControl::Reset
            ]
        );
        assert_eq!(query(&io, 0x1001, 0, &[1, 0, 0, 0]).0, COMMAND);
    }

    #[test]
    fn type_name_uses_the_station_cpu_and_rejects_an_unknown_model() {
        let mut doc: gx3sim_ir::TrialIr = serde_json::from_str(include_str!(
            "../../gx3sim-engine/tests/fixtures/relay.json"
        ))
        .unwrap();
        for (name, expected) in [
            ("R08CPU", &b"R08CPU          \x01\x48"[..]),
            ("R08PCPU", &b"R08PCPU         \x41\x48"[..]),
            ("R08ENCPU", &b"R08ENCPU        \x06\x48"[..]),
            ("R32PCPU", &b"R32PCPU         \x43\x48"[..]),
        ] {
            doc.source.cpu_model = Some(name.into());
            let io = ScanRunner::new(Engine::new(&doc).unwrap()).io();
            assert_eq!(query(&io, 0x0101, 0, &[]), (0, expected.to_vec()));
        }
        for model in [None, Some("unknown".into())] {
            doc.source.cpu_model = model;
            let io = ScanRunner::new(Engine::new(&doc).unwrap()).io();
            assert_eq!(query(&io, 0x0101, 0, &[]).0, COMMAND);
        }
    }

    #[test]
    fn banto_iqr_and_q_batch_share_devices() {
        let runner = runner();
        let io = runner.io();
        let written = query(
            &io,
            0x1401,
            2,
            &[100, 0, 0, 0, 0xa8, 0, 3, 0, 0x34, 0x12, 1, 0, 0xcd, 0xab],
        );
        assert_eq!(written, (0, vec![]));
        let data = &[0x34, 0x12, 1, 0, 0xcd, 0xab];
        assert_eq!(
            query(&io, 0x0401, 0, &[100, 0, 0, 0xa8, 3, 0]),
            (0, data.to_vec())
        );
        let request = request(
            &[0x54, 0, 1, 0, 0, 0],
            0x0401,
            2,
            &[100, 0, 0, 0, 0xa8, 0, 3, 0],
        );
        assert_eq!(
            handle(&io, &request).unwrap(),
            [&[0xd4, 0, 1, 0, 0, 0][..], &ROUTE, &[8, 0, 0, 0], data].concat()
        );
    }

    fn label_request(names: &[(&str, Option<&[u8]>)]) -> Vec<u8> {
        let mut data = (names.len() as u16).to_le_bytes().to_vec();
        data.extend([0, 0]);
        for (name, value) in names {
            let units: Vec<u16> = name.encode_utf16().collect();
            data.extend((units.len() as u16).to_le_bytes());
            data.extend(units.into_iter().flat_map(u16::to_le_bytes));
            if let Some(value) = value {
                data.extend((value.len() as u16).to_le_bytes());
                data.extend(*value);
            }
        }
        data
    }

    #[test]
    fn label_read_and_write_answer_whole_requests_by_name() {
        let mut runner = runner();
        let skipped = runner
            .set_labels(vec![
                ("STORE[0].ID".into(), "D110".into(), "A16s"),
                ("STORE[0].COUNT".into(), "D120".into(), "A32s"),
                ("STORE[0].FLAG".into(), "M105".into(), "Abl"),
                ("RVAL".into(), "D130".into(), "Ar32"),
                ("UWORD".into(), "D140".into(), "A16"),
            ])
            .unwrap();
        assert!(skipped.is_empty(), "{skipped:?}");
        let io = runner.io();
        let allowed = ["STORE[0]".to_owned()];
        let exchange = |opcode, data: &[u8]| {
            let request = request(&[0x50, 0], opcode, 0, data);
            let reply = handle_with_policy(Some(&io), &request, Some(&[]), Some(&allowed), None, false).unwrap();
            (word(&reply[9..]), reply[11..].to_vec())
        };
        let read = label_request(&[("store[0].id", None), ("STORE[0].COUNT", None), ("STORE[0].FLAG", None), ("RVAL", None)]);
        assert_eq!(
            exchange(0x041c, &read),
            (0, [&[4, 0][..], &[4, 0, 2, 0, 0, 0], &[5, 0, 4, 0, 0, 0, 0, 0], &[1, 0, 2, 0, 0, 0], &[6, 0, 4, 0, 0, 0, 0, 0]].concat())
        );
        // A missing label refuses the whole request; out of range and whole keep their codes.
        assert_eq!(exchange(0x041c, &label_request(&[("RVAL", None), ("STORE[9].ID", None)])).0, LABEL_INDEX);
        assert_eq!(exchange(0x041c, &label_request(&[("RVAL", None), ("STORE[0]", None)])).0, LABEL_WHOLE);
        assert_eq!(exchange(0x041c, &label_request(&[("RVAL", None), ("NOPE", None)])).0, LABEL_REQUEST);
        // One name per request answers the specific code.
        assert_eq!(exchange(0x041c, &label_request(&[("NOPE", None)])).0, LABEL);
        assert_eq!(exchange(0x041c, &label_request(&[("STORE[9].ID", None)])).0, LABEL_INDEX);
        assert_eq!(exchange(0x041c, &label_request(&[("STORE", None)])).0, LABEL_WHOLE);
        assert_eq!(exchange(0x041c, &label_request(&[("STORE[0]", None)])).0, LABEL_WHOLE);
        // Index spelling is lenient.
        assert_eq!(exchange(0x041c, &label_request(&[("store[ 00 ].id", None)])), exchange(0x041c, &label_request(&[("STORE[0].ID", None)])));
        // Abbreviations, an empty request and a short frame.
        let mut abbreviated = label_request(&[("RVAL", None)]);
        abbreviated[2] = 1;
        assert_eq!(exchange(0x041c, &abbreviated).0, CONTENT);
        assert_eq!(exchange(0x041c, &[0, 0, 0, 0]).0, CONTENT);
        assert_eq!(exchange(0x041c, &read[..read.len() - 1]).0, LENGTH);
        assert_eq!(query(&io, 0x041c, 2, &read).0, COMMAND);

        let id = 777i16.to_le_bytes();
        let flag = [1, 0];
        let write = label_request(&[("STORE[0].ID", Some(&id)), ("store[0].flag", Some(&flag))]);
        // Outside the allowlist, a wrong width or a bad bit: nothing is written.
        assert_eq!(exchange(0x141b, &label_request(&[("STORE[0].ID", Some(&id)), ("UWORD", Some(&[1, 0]))])).0, DEVICE);
        assert_eq!(exchange(0x141b, &label_request(&[("STORE[0].ID", Some(&[1, 0, 0, 0]))])).0, LABEL_LENGTH);
        assert_eq!(exchange(0x141b, &label_request(&[("STORE[0].ID", Some(&[]))])).0, LABEL_LENGTH);
        assert_eq!(exchange(0x141b, &label_request(&[("STORE[0].ID", Some(&[1, 0, 0, 0])), ("STORE[0].ID", Some(&id))])).0, LABEL_LENGTH);
        assert_eq!(exchange(0x141b, &label_request(&[("STORE[0].ID", Some(&id)), ("STORE[0].ID", Some(&[1, 0, 0, 0]))])).0, LABEL_LENGTH);
        assert_eq!(exchange(0x141b, &label_request(&[("STORE[0].FLAG", Some(&[2, 0]))])).0, CONTENT);
        assert_eq!(exchange(0x141b, &label_request(&[("NOPE", Some(&id))])).0, LABEL);
        assert_eq!(exchange(0x141b, &label_request(&[("STORE[9].ID", Some(&id))])).0, LABEL_INDEX);
        assert_eq!(exchange(0x141b, &label_request(&[("STORE[0]", Some(&id))])).0, LABEL_WHOLE);
        assert_eq!(exchange(0x141b, &label_request(&[("STORE[0].ID", Some(&id)), ("NOPE", Some(&id))])).0, LABEL_REQUEST);
        assert_eq!(exchange(0x141b, &label_request(&[("STORE[0].ID", Some(&id)), ("STORE[9].ID", Some(&id))])).0, LABEL_INDEX);
        assert_eq!(exchange(0x141b, &label_request(&[("STORE[0].ID", Some(&id)), ("STORE[0]", Some(&id))])).0, LABEL_WHOLE);
        assert_eq!(runner.scan().unwrap().applied_through, 0);

        assert_eq!(exchange(0x141b, &write), (0, vec![]));
        let after = label_request(&[("STORE[0].ID", None), ("STORE[0].FLAG", None)]);
        let expected = [&[2, 0][..], &[4, 0, 2, 0], &id, &[1, 0, 2, 0, 1, 0]].concat();
        assert_eq!(exchange(0x041c, &after), (0, expected.clone()));
        assert_eq!(runner.scan().unwrap().applied_through, 1);
        assert_eq!(exchange(0x041c, &after), (0, expected));
        assert_eq!(query(&io, 0x0401, 0, &[110, 0, 0, 0xa8, 1, 0]), (0, id.to_vec()));

        // Plain SLMP mode has no label allowlist.
        assert_eq!(query(&io, 0x141b, 0, &label_request(&[("UWORD", Some(&[0x34, 0x12]))])), (0, vec![]));
    }

    #[test]
    fn a_label_on_a_relay_the_cpu_drives_refuses_the_whole_write() {
        let mut ir: gx3sim_ir::TrialIr = serde_json::from_str(include_str!(
            "../../gx3sim-engine/tests/fixtures/relay.json"
        ))
        .unwrap();
        for (id, kind, device) in [("_lid/9/1", 1, ("SM", 400)), ("_lid/9/2", 4, ("D", 200))] {
            ir.labels.declarations.insert(id.into(), (Some(kind), vec![]));
            ir.label_device_aliases.insert(id.into(), (device.0.into(), device.1));
        }
        let mut runner = ScanRunner::new(Engine::new(&ir).unwrap());
        let skipped = runner
            .set_labels(vec![
                ("ALWAYS".into(), "_lid/9/1".into(), "Abl"),
                ("PLAIN".into(), "_lid/9/2".into(), "A16s"),
            ])
            .unwrap();
        assert!(skipped.is_empty(), "{skipped:?}");
        let io = runner.io();
        let allowed = ["ALWAYS".to_owned(), "PLAIN".to_owned()];
        let read = label_request(&[("ALWAYS", None), ("PLAIN", None)]);
        let unchanged = [&[2, 0][..], &[1, 0, 2, 0, 1, 0], &[4, 0, 2, 0, 0, 0]].concat();
        // Answered at once in both modes: a refused request has no END to wait for.
        for reply_after_end in [false, true] {
            let exchange = |opcode, data: &[u8]| {
                let request = request(&[0x50, 0], opcode, 0, data);
                let reply = handle_with_policy(Some(&io), &request, Some(&[]), Some(&allowed), None, reply_after_end).unwrap();
                (word(&reply[9..]), reply[11..].to_vec())
            };
            let (off, seven) = (("ALWAYS", Some(&[0, 0][..])), ("PLAIN", Some(&[7, 0][..])));
            for names in [&[off][..], &[seven, off], &[off, seven]] {
                assert_eq!(exchange(0x141b, &label_request(names)).0, DEVICE);
                assert_eq!(exchange(0x041c, &read), (0, unchanged.clone()));
            }
        }
        assert_eq!(runner.scan().unwrap().applied_through, 0);
        assert_eq!(query(&io, 0x041c, 0, &read), (0, unchanged));
    }

    #[test]
    fn label_allowlist_covers_a_label_and_everything_under_it() {
        assert!(label_covers("STORE", "STORE[1].ID"));
        assert!(label_covers("STORE[1]", "STORE[1].ID"));
        assert!(label_covers("STORE[1].ID", "STORE[1].ID"));
        assert!(label_covers("WVAL", "WVAL"));
        assert!(!label_covers("STORE[1]", "STORE[10].ID"));
        assert!(!label_covers("STORE", "STORES"));
        assert!(!label_covers("STORE[1].ID", "STORE[1]"));
    }

    #[test]
    fn monitor_allowlist_rejects_whole_out_of_range_write() {
        let mut runner = runner();
        let io = runner.io();
        let allowed = [DeviceRange {
            area: "X".into(),
            start: 0,
            points: 1,
            unit: AccessUnit::Bit,
        }];
        let exchange = |opcode, sub, data: &[u8]| {
            let request = request(&[0x50, 0], opcode, sub, data);
            handle_with_policy(Some(&io), &request, Some(&allowed), None, None, false).unwrap()
        };
        let write_two = [0, 0, 0, 0x9c, 2, 0, 0x11];
        let write_output = [0, 0, 0, 0x9d, 1, 0, 0x10];
        let packed_input_word = [0, 0, 0, 0x9c, 1, 0, 1, 0];
        assert_eq!(word(&exchange(0x1401, 1, &write_two)[9..]), DEVICE);
        assert_eq!(word(&exchange(0x1401, 1, &write_output)[9..]), DEVICE);
        assert_eq!(word(&exchange(0x1401, 0, &packed_input_word)[9..]), DEVICE);
        assert_eq!(runner.scan().unwrap().applied_through, 0);
        let write_one = [0, 0, 0, 0x9c, 1, 0, 0x10];
        assert_eq!(word(&exchange(0x1401, 1, &write_one)[9..]), 0);
        assert_eq!(exchange(0x0401, 1, &write_one[..6])[11..], [0x10]);
        assert_eq!(runner.scan().unwrap().applied_through, 1);
    }

    #[test]
    fn random_and_block_and_nibble_writes_use_one_end_boundary() {
        let mut runner = runner();
        let io = runner.io();
        assert_eq!(
            query(
                &io,
                0x1402,
                0,
                &[1, 1, 1, 0, 0, 0xa8, 9, 0, 2, 0, 0, 0xa8, 4, 0, 3, 0]
            )
            .0,
            0
        );
        assert_eq!(
            query(
                &io,
                0x1406,
                0,
                &[1, 1, 10, 0, 0, 0xb4, 1, 0, 0xaa, 0, 16, 0, 0x00, 0x90, 1, 0, 2, 0]
            )
            .0,
            0
        );
        assert_eq!(
            query(&io, 0x1401, 1, &[0, 0, 0, 0x9c, 3, 0, 0x10, 0x10]).0,
            0
        );
        assert_eq!(
            query(&io, 0x0401, 1, &[0, 0, 0, 0x9c, 3, 0]),
            (0, vec![0x10, 0x10])
        );
        assert_eq!(
            query(&io, 0x0403, 0, &[1, 1, 1, 0, 0, 0xa8, 2, 0, 0, 0xa8]),
            (0, vec![9, 0, 4, 0, 3, 0])
        );
        assert_eq!(
            query(
                &io,
                0x0406,
                0,
                &[1, 1, 10, 0, 0, 0xb4, 1, 0, 16, 0, 0, 0x90, 1, 0]
            ),
            (0, vec![0xaa, 0, 2, 0])
        );
        assert_eq!(runner.scan().unwrap().applied_requests, 3);
        assert_eq!(runner.scan().unwrap().applied_requests, 0);
        assert_eq!(
            query(&io, 0x0401, 1, &[0, 0, 0, 0x9c, 1, 0]),
            (0, vec![0x10])
        );
    }

    #[test]
    fn random_read_mixes_bit_and_word_devices_in_the_requested_order() {
        let runner = runner();
        let io = runner.io();
        // D0 = 1995H, D1500/D1501 = 4F4E/4C54H, M96 and M103, X20 and X2F, M1111 and M1142.
        let words = [(0u16, 0x1995u16), (1500, 0x4f4e), (1501, 0x4c54)];
        for (number, value) in words {
            let (n, v) = (number.to_le_bytes(), value.to_le_bytes());
            assert_eq!(query(&io, 0x1401, 0, &[n[0], n[1], 0, 0xa8, 1, 0, v[0], v[1]]).0, 0);
        }
        for (code, number) in [(0x90, 96u16), (0x90, 103), (0x9c, 0x20), (0x9c, 0x2f), (0x90, 1111), (0x90, 1142)] {
            let n = number.to_le_bytes();
            assert_eq!(query(&io, 0x1401, 1, &[n[0], n[1], 0, code, 1, 0, 0x10]).0, 0);
        }
        // Words M96, D0, X20, then double words M1111, D1500.
        let devices = [(0x90u16, 96u32), (0xa8, 0), (0x9c, 0x20), (0x90, 1111), (0xa8, 1500)];
        let mut q = vec![3, 2];
        let mut iqr = q.clone();
        for (code, number) in devices {
            q.extend(&number.to_le_bytes()[..3]);
            q.push(code as u8);
            iqr.extend(number.to_le_bytes());
            iqr.extend(code.to_le_bytes());
        }
        let expected = vec![
            0x81, 0x00, 0x95, 0x19, 0x01, 0x80, // the first bit is the lowest
            0x01, 0x00, 0x00, 0x80, 0x4e, 0x4f, 0x54, 0x4c, // the lower word first
        ];
        assert_eq!(query(&io, 0x0403, 0, &q), (0, expected.clone()));
        assert_eq!(query(&io, 0x0403, 2, &iqr), (0, expected));
    }

    #[test]
    fn random_read_refuses_more_points_than_the_cpu_takes() {
        let runner = runner();
        let io = runner.io();
        for (sub, device, limit) in [(0, &[0, 0, 0, 0xa8][..], 192u8), (2, &[0, 0, 0, 0, 0xa8, 0][..], 96)] {
            let read = |words: u8, doubles: u8| {
                let mut data = vec![words, doubles];
                data.extend(device.repeat(usize::from(words) + usize::from(doubles)));
                let (end, reply) = query(&io, 0x0403, sub, &data);
                (end, reply.len())
            };
            assert_eq!(read(limit, 0), (0, usize::from(limit) * 2));
            assert_eq!(read(0, limit), (0, usize::from(limit) * 4));
            assert_eq!(read(limit - 1, 1), (0, usize::from(limit) * 2 + 2));
            // The points count, not the words they take.
            for (words, doubles) in [(limit + 1, 0), (0, limit + 1), (limit, 1), (255, 255), (0, 0)] {
                assert_eq!(read(words, doubles).0, 0xc054, "{sub} {words} {doubles}");
            }
        }
    }

    #[test]
    fn random_write_refuses_more_points_than_the_cpu_takes() {
        let mut runner = runner();
        let io = runner.io();
        // D or M from 0 on, 1 in each.
        let write = |sub: u16, counts: &[u8]| {
            let (bits, extended) = (sub & 1 != 0, sub & 2 != 0);
            let mut data = counts.to_vec();
            let mut number = 0u16;
            for (kind, count) in counts.iter().enumerate() {
                for _ in 0..*count {
                    let [low, high] = number.to_le_bytes();
                    let code = if bits { 0x90 } else { 0xa8 };
                    data.extend(if extended { vec![low, high, 0, 0, code, 0] } else { vec![low, high, 0, code] });
                    data.extend(match (bits, extended, kind) {
                        (true, false, _) => &[1][..],
                        (false, _, 1) => &[1, 0, 1, 0],
                        _ => &[1, 0],
                    });
                    number += 1 + kind as u16;
                }
            }
            query(&io, 0x1402, sub, &data).0
        };
        let read = |code: u8, points: usize| {
            let [low, high] = (points as u16).to_le_bytes();
            let (end, reply) = query(&io, 0x0401, 0, &[0, 0, 0, code, low, high]);
            assert_eq!((end, reply.len()), (0, points * 2));
            reply
        };
        let refused: [(u16, u16, &[&[u8]]); 4] = [
            (0, 0xc054, &[&[161, 0], &[0, 138], &[4, 134], &[255, 255], &[0, 0]]),
            (1, 0xc053, &[&[189], &[255], &[0]]),
            (2, 0xc054, &[&[81, 0], &[0, 69], &[4, 66], &[255, 255], &[0, 0]]),
            (3, 0xc053, &[&[95], &[255], &[0]]),
        ];
        for (sub, code, all) in refused {
            for counts in all {
                assert_eq!(write(sub, counts), code, "{sub} {counts:?}");
            }
        }
        // Not one of the points is written.
        assert!(read(0xa8, 600).iter().chain(&read(0x90, 16)).all(|byte| *byte == 0));
        // 3 words and 66 double words are 960, and 6 and 132 are 1920.
        let taken: [(u16, &[&[u8]]); 4] = [
            (0, &[&[160, 0], &[0, 137], &[6, 132]]),
            (1, &[&[188], &[1]]),
            (2, &[&[80, 0], &[0, 68], &[3, 66]]),
            (3, &[&[94], &[1]]),
        ];
        for (sub, all) in taken {
            for counts in all {
                assert_eq!(write(sub, counts), 0, "{sub} {counts:?}");
            }
        }
        assert_eq!(read(0xa8, 274), [1, 0].repeat(274));
        // M0 to M187 of the 192 read.
        let mut bits = vec![0xff; 23];
        bits.push(0x0f);
        assert_eq!(read(0x90, 12), bits);
        assert_eq!(runner.scan().unwrap().applied_requests, 10);
    }

    #[test]
    fn rejects_entire_malformed_write_and_reads_concatenated_frames() {
        let mut runner = runner();
        let io = runner.io();
        assert_eq!(
            query(
                &io,
                0x1402,
                0,
                &[2, 0, 100, 0, 0, 0xa8, 9, 0, 101, 0, 0, 0xc2, 7, 0]
            ),
            (DEVICE, [&ROUTE[..], &[0x02, 0x14, 0, 0]].concat())
        );
        assert_eq!(
            query(&io, 0x0401, 0, &[100, 0, 0, 0xa8, 1, 0]),
            (0, vec![0, 0])
        );
        assert_eq!(runner.scan().unwrap().applied_requests, 0);
        let first = request(&[0x50, 0], 0x0619, 0, b"\x03\x00ABC");
        let second = request(&[0x54, 0, 0xef, 0xbe, 0, 0], 0x0101, 0, &[]);
        let bytes = [&first[..], &second].concat();
        let mut stream = std::io::BufReader::with_capacity(1, bytes.as_slice());
        assert_eq!(read_request(&mut stream).unwrap().unwrap(), first);
        assert_eq!(read_request(&mut stream).unwrap().unwrap(), second);
        assert_eq!(handle(&io, &first).unwrap()[11..], *b"\x03\x00ABC");
        assert_eq!(
            handle(&io, &second).unwrap()[15..],
            *b"R04CPU          \x00\x48"
        );
    }
}
