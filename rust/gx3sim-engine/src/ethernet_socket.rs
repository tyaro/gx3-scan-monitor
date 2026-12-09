//! Loopback TCP transport for the RJ71EN71 socket instructions.
use crate::memory::{Arg, Memory, Scalar};
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

const MAX_DATA: usize = 2046;
const RECEIVE_CHUNK: usize = 256;
const TIMEOUT: Duration = Duration::from_secs(2);
// Simulator failure code. Network error codes have not been mapped to the
// module's per-cause diagnostic codes.
const FAILURE: i64 = u16::MAX as i64;

#[derive(Clone, Copy)]
pub(crate) enum Instruction {
    Open,
    Close,
    Send,
    Receive,
}

#[derive(Clone)]
pub(crate) struct Call {
    pub instruction: Instruction,
    pub unit: u32,
    pub connection: u16,
    pub control: u32,
    pub data: Option<u32>,
    pub done: u32,
}

impl Call {
    pub(crate) fn stage(self, memory: &mut Memory) -> Result<(), String> {
        if memory.socket_calls.len() >= 4 {
            return Err("too many Ethernet commands in one scan".into());
        }
        memory.socket_calls.push(self);
        Ok(())
    }
}

pub(crate) struct Socket {
    unit: u32,
    connection: u16,
    local_broker: SocketAddr,
    stream: Option<TcpStream>,
    connecting: Option<(Call, Receiver<io::Result<TcpStream>>)>,
    sending: Option<(Call, Vec<u8>, usize, Instant)>,
    received: Vec<u8>,
    completed: Vec<(Call, bool)>,
    pulsed: Vec<u32>,
}

impl Socket {
    pub(crate) fn new(unit: u32, connection: u16, endpoint: SocketAddr) -> Result<Self, String> {
        if !(1..=128).contains(&connection) || !endpoint.ip().is_loopback() || endpoint.port() == 0
        {
            return Err(
                "Ethernet socket requires connection 1–128 and a loopback TCP endpoint".into(),
            );
        }
        Ok(Self {
            unit,
            connection,
            local_broker: endpoint,
            stream: None,
            connecting: None,
            sending: None,
            received: Vec::new(),
            completed: Vec::new(),
            pulsed: Vec::new(),
        })
    }

    pub(crate) fn advance(&mut self, memory: &mut Memory) -> Result<(), String> {
        for coil in self.pulsed.drain(..) {
            bit(memory, coil, false)?;
            bit(memory, coil + 1, false)?;
        }
        if let Some((call, receiver)) = self.connecting.take() {
            match receiver.try_recv() {
                Ok(Ok(stream)) => {
                    self.stream = Some(stream);
                    self.completed.push((call, true));
                }
                Err(TryRecvError::Empty) => self.connecting = Some((call, receiver)),
                _ => self.completed.push((call, false)),
            }
        }
        if let Some((call, payload, offset, started)) = self.sending.take() {
            match self
                .stream
                .as_mut()
                .map(|stream| stream.write(&payload[offset..]))
            {
                Some(Ok(size)) if offset + size == payload.len() => {
                    self.completed.push((call, true))
                }
                Some(Ok(size)) if size > 0 => {
                    self.sending = Some((call, payload, offset + size, started))
                }
                Some(Err(error))
                    if error.kind() == io::ErrorKind::WouldBlock && started.elapsed() < TIMEOUT =>
                {
                    self.sending = Some((call, payload, offset, started));
                }
                _ => {
                    self.stream = None;
                    self.completed.push((call, false));
                }
            }
        }
        if let Some(stream) = self.stream.as_mut().filter(|_| self.received.is_empty()) {
            let mut buffer = [0; RECEIVE_CHUNK];
            match stream.read(&mut buffer) {
                Ok(0) => self.stream = None,
                Ok(size) => self.received.extend_from_slice(&buffer[..size]),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(_) => self.stream = None,
            }
        }
        let group = u64::from((self.connection - 1) / 16);
        let mask = 1 << ((self.connection - 1) % 16);
        for (address, active) in [
            (1_900_000 + group, self.stream.is_some()),
            (
                1_900_008 + group,
                self.connecting.is_some() || self.stream.is_some(),
            ),
            (1_900_016 + group, !self.received.is_empty()),
            (1_900_024, true),
        ] {
            let mask = if address == 1_900_024 { 1 } else { mask };
            let before = memory.units.read(self.unit, address);
            memory.units.write(
                self.unit,
                address,
                (before & !mask) | if active { mask } else { 0 },
            );
        }
        for (call, success) in self.completed.drain(..) {
            word(memory, call.control + 1, if success { 0 } else { FAILURE })?;
            bit(memory, call.done, true)?;
            bit(memory, call.done + 1, !success)?;
            self.pulsed.push(call.done);
        }
        Ok(())
    }

    pub(crate) fn submit(&mut self, memory: &mut Memory) -> Result<(), String> {
        for call in std::mem::take(&mut memory.socket_calls) {
            if call.unit != self.unit || call.connection != self.connection {
                self.completed.push((call, false));
                continue;
            }
            let completed = match call.instruction {
                Instruction::Open if self.stream.is_none() && self.connecting.is_none() => {
                    let endpoint = self.local_broker;
                    let (sender, receiver) = mpsc::sync_channel(1);
                    std::thread::Builder::new()
                        .name("gx3-ethernet-connect".into())
                        .spawn(move || {
                            let result =
                                TcpStream::connect_timeout(&endpoint, TIMEOUT).and_then(|stream| {
                                    stream.set_nonblocking(true)?;
                                    stream.set_nodelay(true)?;
                                    Ok(stream)
                                });
                            let _ = sender.send(result);
                        })
                        .map_err(|error| format!("Ethernet connect worker: {error}"))?;
                    self.connecting = Some((call, receiver));
                    continue;
                }
                Instruction::Close => {
                    self.stream = None;
                    self.received.clear();
                    if let Some((open, _)) = self.connecting.take() {
                        self.completed.push((open, false));
                    }
                    if let Some((send, ..)) = self.sending.take() {
                        self.completed.push((send, false));
                    }
                    true
                }
                Instruction::Send if self.stream.is_some() && self.sending.is_none() => {
                    let start = call.data.ok_or("missing Ethernet send operands")?;
                    if let Some(payload) = read_data(memory, start)? {
                        self.sending = Some((call, payload, 0, Instant::now()));
                        continue;
                    }
                    false
                }
                Instruction::Receive if !self.received.is_empty() => {
                    let start = call.data.ok_or("missing Ethernet receive operands")?;
                    write_data(memory, start, &self.received)?;
                    self.received.clear();
                    true
                }
                _ => false,
            };
            self.completed.push((call, completed));
        }
        Ok(())
    }
}

fn read_data(memory: &Memory, base: u32) -> Result<Option<Vec<u8>>, String> {
    let length = usize::from(read_word(memory, base)?);
    if !(1..=MAX_DATA).contains(&length) {
        return Ok(None);
    }
    let mut bytes = Vec::with_capacity(length.div_ceil(2) * 2);
    for offset in 0..length.div_ceil(2) {
        bytes.extend_from_slice(&read_word(memory, base + 1 + offset as u32)?.to_le_bytes());
    }
    bytes.truncate(length);
    Ok(Some(bytes))
}

fn write_data(memory: &mut Memory, base: u32, data: &[u8]) -> Result<(), String> {
    word(memory, base, data.len() as i64)?;
    for (offset, bytes) in data.chunks(2).enumerate() {
        let value = u16::from_le_bytes([bytes[0], bytes.get(1).copied().unwrap_or(0)]);
        word(memory, base + 1 + offset as u32, i64::from(value))?;
    }
    Ok(())
}

fn read_word(memory: &Memory, number: u32) -> Result<u16, String> {
    Ok(memory
        .read(&Arg::parse(&format!("D{number}"), "A16", false)?)?
        .integer()? as u16)
}

fn word(memory: &mut Memory, number: u32, value: i64) -> Result<(), String> {
    memory.write(
        &Arg::parse(&format!("D{number}"), "A16", true)?,
        Scalar::Int(value),
    )
}

fn bit(memory: &mut Memory, number: u32, value: bool) -> Result<(), String> {
    memory.write(
        &Arg::parse(&format!("M{number}"), "Abl", true)?,
        Scalar::Bool(value),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn request(instruction: Instruction, data: Option<u32>, done: u32) -> Call {
        Call {
            instruction,
            unit: 0,
            connection: 18,
            control: 1000,
            data,
            done,
        }
    }

    fn wait_for(socket: &mut Socket, memory: &mut Memory, condition: impl Fn(&Memory) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            socket.advance(memory).unwrap();
            if condition(memory) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "socket instruction did not complete"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn is_on(memory: &Memory, relay: u32) -> bool {
        memory
            .read(&Arg::parse(&format!("M{relay}"), "Abl", false).unwrap())
            .unwrap()
            .bit()
            .unwrap()
    }

    #[test]
    #[ignore = "requires a local Mosquitto broker and subscriber"]
    fn publishes_bench_payloads_through_mosquitto() {
        let endpoint: SocketAddr = std::env::var("GX3_MQTT_TEST_ENDPOINT")
            .unwrap()
            .parse()
            .unwrap();
        let mut socket = Socket::new(0, 18, endpoint).unwrap();
        let mut memory = Memory::default();
        request(Instruction::Open, None, 630)
            .stage(&mut memory)
            .unwrap();
        socket.submit(&mut memory).unwrap();
        wait_for(&mut socket, &mut memory, |mem| is_on(mem, 630));
        assert!(!is_on(&memory, 631), "broker connection failed");

        let exchange = |socket: &mut Socket, memory: &mut Memory, packet: &[u8], ack: &[u8]| {
            write_data(memory, 1100, packet).unwrap();
            request(Instruction::Send, Some(1100), 634)
                .stage(memory)
                .unwrap();
            socket.submit(memory).unwrap();
            wait_for(socket, memory, |mem| is_on(mem, 634));
            assert!(!is_on(memory, 635));
            assert_eq!(receive(socket, memory, ack.len()), ack);
        };
        exchange(
            &mut socket,
            &mut memory,
            b"\x10\x15\0\x04MQTT\x04\x02\0\x3c\0\x09gx3-test1",
            &[0x20, 2, 0, 0],
        );
        let topic = b"bench/plc/D200";
        for (id, payload) in [(1, b"[0]".as_slice()), (2, b"[10]".as_slice())] {
            let mut packet = vec![
                0x32,
                (topic.len() + payload.len() + 4) as u8,
                0,
                topic.len() as u8,
            ];
            packet.extend_from_slice(topic);
            packet.extend_from_slice(&[0, id]);
            packet.extend_from_slice(payload);
            exchange(&mut socket, &mut memory, &packet, &[0x40, 2, 0, id]);
        }
    }

    #[test]
    fn sends_odd_bytes_and_returns_receive_words_on_connection_18() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut socket = Socket::new(0, 18, listener.local_addr().unwrap()).unwrap();
        let peer = std::thread::spawn(move || {
            let mut stream = listener.accept().unwrap().0;
            stream.set_read_timeout(Some(TIMEOUT)).unwrap();
            let mut data = [0; 3];
            stream.read_exact(&mut data).unwrap();
            assert_eq!(data, [0x82, 0x80, 0xff]);
            stream.write_all(&[0x20, 0x02, 0x00, 0x00]).unwrap();
        });
        let mut memory = Memory::default();
        request(Instruction::Open, None, 630)
            .stage(&mut memory)
            .unwrap();
        socket.submit(&mut memory).unwrap();
        wait_for(&mut socket, &mut memory, |mem| is_on(mem, 630));
        assert_eq!(memory.units.read(0, 1_900_001), 2);
        assert!(!is_on(&memory, 631));
        word(&mut memory, 1100, 3).unwrap();
        word(&mut memory, 1101, 0x8082).unwrap();
        word(&mut memory, 1102, 0x00ff).unwrap();
        request(Instruction::Send, Some(1100), 634)
            .stage(&mut memory)
            .unwrap();
        socket.submit(&mut memory).unwrap();
        wait_for(&mut socket, &mut memory, |mem| is_on(mem, 634));
        assert!(!is_on(&memory, 630));

        assert_eq!(
            receive(&mut socket, &mut memory, 4),
            [0x20, 0x02, 0x00, 0x00]
        );
        request(Instruction::Close, None, 632)
            .stage(&mut memory)
            .unwrap();
        socket.submit(&mut memory).unwrap();
        wait_for(&mut socket, &mut memory, |mem| is_on(mem, 632));
        assert_eq!(memory.units.read(0, 1_900_001), 0);
        peer.join().unwrap();
    }

    fn receive(socket: &mut Socket, memory: &mut Memory, size: usize) -> Vec<u8> {
        let mut response = Vec::new();
        while response.len() < size {
            wait_for(socket, memory, |mem| mem.units.read(0, 1_900_017) == 2);
            request(Instruction::Receive, Some(2000), 636)
                .stage(memory)
                .unwrap();
            socket.submit(memory).unwrap();
            wait_for(socket, memory, |mem| is_on(mem, 636));
            assert!(!is_on(memory, 637));
            response.extend(read_data(memory, 2000).unwrap().unwrap());
        }
        response
    }
}
