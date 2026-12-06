//! CPU peripheral instructions over an explicit, detached trial image.
use super::comparison_contact::StringSource;
use super::{Arg, LabelShapes, Memory, Result, Scalar};
use gx3sim_ir::{services::Services, Instruction};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

mod sd;

type PeerRequest = (u32, u16, u16, Vec<u8>);
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Socket {
    info: [u16; 5],
    opened: bool,
    received: VecDeque<Vec<u8>>,
    sent: Vec<Vec<u8>>,
    receive_mode: (u16, u16),
    pending_peer: Option<[u16; 3]>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct ServiceImage {
    device_file: Option<Vec<u16>>,
    pub(crate) sd_files: BTreeMap<String, Vec<u8>>,
    ftp_files: BTreeMap<String, Vec<u8>>,
    routes: BTreeMap<u16, (u16, u16)>,
    loggers: BTreeMap<u16, bool>,
    sockets: BTreeMap<u16, Socket>,
    peers: BTreeMap<u16, BTreeMap<u32, u16>>,
    refresh: BTreeMap<u16, gx3sim_ir::services::Refresh>,
    protocol_packets: BTreeMap<(u16, u16), u16>,
    slmp_replies: BTreeMap<PeerRequest, Vec<u8>>,
    slmp_sent: Vec<PeerRequest>,
    errors: BTreeMap<String, u16>,
    pub(crate) pending_bits: Vec<(Arg, bool)>,
    active_bits: Vec<Arg>,
    pub(crate) halted: bool,
    pub(crate) file_busy: bool,
    pending_device_write: Option<(usize, Vec<u16>)>,
    pub(crate) sd_directories: BTreeSet<String>,
    pub(crate) sd_metadata: BTreeMap<String, [u16; 7]>,
    pub(crate) comment_file: Option<BTreeMap<(String, u32), String>>,
    pub(crate) recordings: BTreeMap<u16, bool>,
}

impl ServiceImage {
    pub(crate) fn new(config: &Services) -> Self {
        Self {
            device_file: config.device_file.clone(),
            sd_files: config.sd_files.clone(),
            ftp_files: config.ftp_files.clone(),
            routes: config.routes.clone(),
            loggers: config.loggers.clone(),
            sockets: config
                .sockets
                .iter()
                .map(|(&n, socket)| {
                    (
                        n,
                        Socket {
                            info: socket.info,
                            opened: socket.opened,
                            received: socket.received.clone().into(),
                            sent: Vec::new(),
                            receive_mode: (0, 2046),
                            pending_peer: None,
                        },
                    )
                })
                .collect(),
            peers: config.peers.clone(),
            refresh: config.refresh.clone(),
            protocol_packets: config
                .protocol_packets
                .iter()
                .map(|&(n, id, packet)| ((n, id), packet))
                .collect(),
            slmp_replies: config
                .slmp_replies
                .iter()
                .map(|v| ((v.ip, v.port, v.unit, v.request.clone()), v.reply.clone()))
                .collect(),
            slmp_sent: Vec::new(),
            errors: config.completion_errors.clone(),
            pending_bits: Vec::new(),
            active_bits: Vec::new(),
            halted: false,
            file_busy: false,
            pending_device_write: None,
            sd_directories: config.sd_directories.iter().cloned().collect(),
            sd_metadata: config.sd_metadata.clone(),
            comment_file: config.comment_file.as_ref().map(|entries| {
                entries
                    .iter()
                    .map(|(area, n, comment)| ((area.clone(), *n), comment.clone()))
                    .collect()
            }),
            recordings: config.recordings.clone(),
        }
    }

    pub(crate) fn finish(mem: &mut Memory) -> Result<()> {
        let Some(mut image) = mem.service.take() else {
            return Ok(());
        };
        let result = (|| {
            if let Some((start, words)) = image.pending_device_write.take() {
                let file = image
                    .device_file
                    .as_mut()
                    .ok_or("service_device_file_unset")?;
                file[start..start + words.len()].copy_from_slice(&words);
            }
            if image.file_busy {
                bit(mem, "SM753", false)?;
                image.file_busy = false;
            }
            for target in image.active_bits.drain(..) {
                mem.write(&target, Scalar::Bool(false))?;
            }
            for (target, value) in image.pending_bits.drain(..) {
                mem.write(&target, Scalar::Bool(value))?;
                image.active_bits.push(target);
            }
            Ok(())
        })();
        mem.service = Some(image);
        result
    }
}

#[derive(Clone, Copy)]
enum Family {
    Service,
    File,
}

impl Family {
    fn model(self) -> (&'static str, &'static str) {
        match self {
            Self::Service => ("cpu_service", "ld-r08p-services-provisional-1"),
            Self::File => (
                "cpu_file_operation",
                "ld-r08en-file-operations-provisional-1",
            ),
        }
    }
}

type SavedForm = (
    &'static str,
    &'static str,
    &'static str,
    &'static [&'static str],
    Family,
);
const SAVED_FORMS: &[SavedForm] = include!("service_forms.in");

enum Port {
    Number(Arg),
    Block(Arg),
    Text(StringSource),
    Unit(u16),
    SocketQualifier,
}

pub(super) struct Service {
    operation: String,
    mil: String,
    ports: Vec<Port>,
    has_completion: bool,
}

impl Service {
    pub(super) fn compile(
        i: &Instruction,
        types: &[&str],
        labels: &LabelShapes,
    ) -> Result<Option<(Self, &'static str, &'static str)>> {
        let ld = i.ld_operation.as_str();
        let operation = i.operation.as_str();
        let condition = i.condition.as_str();
        let Some((_, _, _, _, family)) =
            SAVED_FORMS
                .iter()
                .find(|(spelling, op, power, arguments, _)| {
                    (*spelling, *op, *power, *arguments) == (ld, operation, condition, types)
                })
        else {
            return Ok(None);
        };
        let (model, version) = family.model();
        let kind = operation.rsplit('_').next().unwrap_or(operation);
        let mut ports = Vec::with_capacity(types.len());
        for (index, (operand, &code)) in i.operands.iter().zip(types).enumerate() {
            let raw = &operand.operand;
            let output = code == "Aba";
            let word_block = match kind {
                "DEVLD" | "DEVST" => index == 1,
                "SOCRCV" | "SOCSND" | "SOCRDATA" => index == 3,
                "SOCRCVS" => index == 2,
                "SLMPSND" => matches!(index, 2 | 3),
                "DDRD" => index == 3,
                "DDWR" => index == 2,
                "FREAD" | "FWRITE" => index == 4,
                _ => false,
            };
            let port = match code {
                "A16" if index == 0 && raw.starts_with("d{s=U:a=") => {
                    let n = raw
                        .strip_prefix("d{s=U:a=")
                        .and_then(|s| s.strip_suffix(":vt=nn}"))
                        .and_then(|n| n.parse::<u16>().ok())
                        .filter(|&n| n <= 255)
                        .ok_or("service_unit_unresolved")?;
                    Port::Unit(n)
                }
                "A16a" | "Asd" => Port::Block(Arg::word_block(raw, "A16", false, labels)?),
                "A16" if word_block => Port::Block(Arg::word_block(raw, "A16", false, labels)?),
                "Ass" if index == 0 => Port::SocketQualifier,
                "Ass" => Port::Text(StringSource::compile(raw, labels)),
                "Aba" => Port::Number(Arg::for_ld(raw, "Abl", output, labels)?),
                "A16" if matches!(kind, "PALERT" | "PABORT") => {
                    Port::Number(Arg::for_ld(raw, "A16s", false, labels)?)
                }
                "A16" | "A32" => Port::Number(Arg::for_ld(raw, code, false, labels)?),
                _ => return Err(format!("unsupported service operand: {code}")),
            };
            ports.push(port);
        }
        Ok(Some((
            Self {
                operation: kind.into(),
                mil: operation.into(),
                ports,
                has_completion: types.last() == Some(&"Aba"),
            },
            model,
            version,
        )))
    }

    pub(super) fn run(&self, mem: &mut Memory) -> Result<()> {
        let Some(mut image) = mem.service.take() else {
            return Err(format!("service_image_unavailable: {}", self.operation));
        };
        let result = self.execute(mem, &mut image);
        mem.service = Some(image);
        result
    }

    fn execute(&self, mem: &mut Memory, image: &mut ServiceImage) -> Result<()> {
        let op = self.operation.as_str();
        let file = matches!(
            op,
            "DEVST"
                | "FTPPUT"
                | "FTPGET"
                | "FWRITE"
                | "FREAD"
                | "FDELETE"
                | "FCOPY"
                | "FMOVE"
                | "FRENAME"
                | "FSTATUS"
        );
        if file && read_bit(mem, "SM753")? {
            return Ok(());
        }
        let completion = if self.has_completion {
            let arg = self.number_arg(self.ports.len() - 1)?;
            Some([arg.bit_span_at(0)?, arg.bit_span_at(1)?])
        } else {
            None
        };
        let status = match op {
            "SOCOPEN" | "SOCCLOSE" | "SOCRCV" | "SOCSND" | "SOCCINF" | "SOCCSET" | "SOCRMODE"
            | "SOCRDATA" | "FREAD" | "FWRITE" | "FDELETE" | "FRENAME" | "FSTATUS" => Some((2, 1)),
            "ECPRTCL" => Some((3, 1)),
            "SLMPSND" | "FTPPUT" | "FTPGET" | "FCOPY" | "FMOVE" => Some((1, 1)),
            "DDRD" | "DDWR" => Some((1, 0)),
            _ => None,
        };
        let injected = image.errors.get(&self.mil).copied().unwrap_or(0);
        let error = if injected != 0 {
            if completion.is_none() && status.is_none() {
                return Err(format!("service_no_completion_status: {op}"));
            }
            injected
        } else {
            match op {
                "DEVLD" | "DEVST" => self.device_file(mem, image)?,
                "PALERT" | "PABORT" => self.diagnostic(mem, image)?,
                "LOGTRG" | "LOGTRGR" => self.logger(mem, image)?,
                "RTREAD" | "RTWRITE" => self.route(mem, image)?,
                "SLMPSND" => self.slmp(mem, image)?,
                "FTPPUT" | "FTPGET" => self.ftp(mem, image)?,
                "FREAD" | "FWRITE" => self.sd_rw(mem, image)?,
                "DDRD" | "DDWR" => self.peer(mem, image)?,
                "ZCOM" => self.refresh(mem, image)?,
                "FDELETE" | "FCOPY" | "FMOVE" | "FRENAME" | "FSTATUS" => {
                    sd::operate(self, mem, image)?
                }
                "ECPRTCL" => self.socket(mem, image)?,
                other if other.starts_with("SOC") => self.socket(mem, image)?,
                _ => return Err(format!("unsupported_service_operation: {op}")),
            }
        };
        if file {
            bit(mem, "SM753", true)?;
            image.file_busy = true;
        }
        if let Some((index, offset)) = status {
            self.write(mem, index, offset, &[error])?;
        }
        if let Some([done, abnormal]) = completion {
            image
                .pending_bits
                .extend([(done, true), (abnormal, error != 0)]);
        }
        Ok(())
    }

    fn number_arg(&self, index: usize) -> Result<&Arg> {
        match &self.ports[index] {
            Port::Number(arg) => Ok(arg),
            _ => Err(format!("service_number_unresolved: {index}")),
        }
    }

    fn number(&self, mem: &Memory, index: usize) -> Result<i64> {
        let arg = match &self.ports[index] {
            Port::Block(block) => mem.block_word_arg(block, 0)?,
            Port::Number(arg) => arg.clone(),
            _ => return Err(format!("service_number_unresolved: {index}")),
        };
        mem.read(&arg)?.integer()
    }

    fn block(&self, index: usize) -> Result<&Arg> {
        match &self.ports[index] {
            Port::Block(arg) => Ok(arg),
            _ => Err(format!("service_block_unresolved: {index}")),
        }
    }

    fn read(&self, mem: &Memory, index: usize, count: u32) -> Result<Vec<u16>> {
        let base = self.block(index)?;
        mem.validate_word_block(base, count)?;
        (0..count)
            .map(|offset| Ok(mem.read(&mem.block_word_arg(base, offset)?)?.integer()? as u16))
            .collect()
    }

    fn write(&self, mem: &mut Memory, index: usize, offset: u32, words: &[u16]) -> Result<()> {
        let base = self.block(index)?;
        let count = words.len() as u32;
        mem.validate_word_block(base, count + offset)?;
        let args = (offset..offset + count)
            .map(|i| mem.block_word_arg(base, i))
            .collect::<Result<Vec<_>>>()?;
        for (arg, &word) in args.iter().zip(words) {
            mem.write(arg, Scalar::Int(i64::from(word)))?;
        }
        Ok(())
    }

    fn unit(&self) -> Result<u16> {
        match self.ports[0] {
            Port::Unit(n) => Ok(n),
            _ => Err("service_unit_unresolved".into()),
        }
    }

    fn filename(&self, mem: &Memory, index: usize) -> Result<String> {
        let base = self.block(index)?;
        let mut words = Vec::new();
        for i in 0..=16383 {
            let code = mem.read(&mem.block_word_arg(base, i)?)?.integer()? as u16;
            if code == 0 {
                let name = String::from_utf16(&words)
                    .map_err(|_| "service_filename_encoding")?
                    .replace('\\', "/");
                return require(
                    !name.is_empty() && !name.contains(['*', '?']),
                    "service_single_path",
                    &name,
                )
                .map(|_| name);
            }
            words.push(code);
        }
        Err("service_filename_encoding".into())
    }

    fn payload(&self, mem: &Memory, index: usize, maximum: i64) -> Result<Vec<u8>> {
        let size = range(self.number(mem, index)?, 1, maximum, "service_frame_length")? as usize;
        let data = self.read(mem, index, 1 + size.div_ceil(2) as u32)?;
        Ok(bytes(&data[1..]).into_iter().take(size).collect())
    }

    fn device_file(&self, mem: &mut Memory, image: &mut ServiceImage) -> Result<u16> {
        let file = image
            .device_file
            .as_ref()
            .ok_or("service_device_file_unset")?;
        let size = range(self.number(mem, 2)?, 1, 65535, "service_device_count")? as usize;
        let maximum = file.len().min(524_288) as i64 - size as i64;
        let start = range(self.number(mem, 0)?, 0, maximum, "service_device_offset")? as usize;
        if self.operation == "DEVST" {
            image.pending_device_write = Some((start, self.read(mem, 1, size as u32)?));
        } else {
            self.write(mem, 1, 0, &file[start..start + size])?;
        }
        Ok(0)
    }

    fn diagnostic(&self, mem: &mut Memory, image: &mut ServiceImage) -> Result<u16> {
        let abort = self.operation == "PABORT";
        let value = self.number(mem, 0)?;
        bit(mem, "SM0", true)?;
        for (name, number) in [
            ("SD0", if abort { 0x3070 } else { 0x1810 }),
            ("SD112", 28),
            ("SD113", 1),
            ("SD114", value),
        ] {
            word(mem, name, number)?;
        }
        image.halted |= abort;
        Ok(0)
    }

    fn logger(&self, mem: &mut Memory, image: &mut ServiceImage) -> Result<u16> {
        let number = range(self.number(mem, 0)?, 1, 10, "service_logging_number")? as u16;
        if let Some(enabled) = image.loggers.get_mut(&number) {
            *enabled = self.operation == "LOGTRG";
            let base = 1210 + 10 * (number - 1);
            bit(mem, &format!("SM{}", base + 4), *enabled)?;
            if !*enabled {
                bit(mem, &format!("SM{}", base + 3), false)?;
                bit(mem, &format!("SM{}", base + 5), false)?;
            }
        }
        Ok(0)
    }

    fn route(&self, mem: &mut Memory, image: &mut ServiceImage) -> Result<u16> {
        let number = range(self.number(mem, 0)?, 1, 239, "service_network")? as u16;
        if self.operation == "RTREAD" {
            let (net, station) = image.routes.get(&number).copied().unwrap_or_default();
            self.write(mem, 1, 0, &[net, station, 0])?;
        } else {
            let row = self.read(mem, 1, 3)?;
            if row == [0, 0, 0] {
                image.routes.remove(&number).ok_or("service_image_unset")?;
            } else {
                let (net, station) = (row[0], row[1]);
                range(net.into(), 1, 239, "service_network")?;
                require(
                    (1..=120).contains(&station) || station == 125,
                    "service_station",
                    station,
                )?;
                require(
                    image.routes.contains_key(&number) || image.routes.len() < 238,
                    "service_route_limit",
                    number,
                )?;
                image.routes.insert(number, (net, station));
            }
        }
        Ok(0)
    }

    fn socket(&self, mem: &mut Memory, image: &mut ServiceImage) -> Result<u16> {
        let number = range(self.number(mem, 1)?, 1, 16, "service_connection")? as u16;
        let sock = image
            .sockets
            .get_mut(&number)
            .ok_or_else(|| format!("service_image_unset: {number}"))?;
        let operation = self.operation.as_str();
        if !matches!(operation, "SOCOPEN" | "SOCCINF") {
            require(sock.opened, "service_socket_closed", number)?;
        }
        match operation {
            "SOCOPEN" => {
                let set = self.read(mem, 2, 10)?;
                require(
                    matches!(set[0], 0 | 0x8000),
                    "service_socket_open_mode",
                    set[0],
                )?;
                if set[0] != 0 {
                    sock.info = [set[4], set[5], set[6], set[3], set[2]];
                }
                sock.opened = true;
            }
            "SOCCINF" => self.write(mem, 3, 0, &sock.info)?,
            "SOCCLOSE" => {
                sock.opened = false;
                sock.received.clear();
                sock.pending_peer = None;
            }
            "SOCSND" => sock.sent.push(self.payload(mem, 3, 10238)?),
            "SOCCSET" => {
                let peer = self.read(mem, 2, 5)?;
                let peer = [peer[2], peer[3], peer[4]];
                require(
                    sock.info[4] & 0x100 != 0,
                    "service_socket_udp_required",
                    number,
                )?;
                require(
                    (peer[0] != 0 || peer[1] != 0) && peer[2] != 0,
                    "service_socket_peer",
                    number,
                )?;
                if sock.received.is_empty() {
                    sock.info[..3].copy_from_slice(&peer);
                } else {
                    sock.pending_peer = Some(peer);
                }
            }
            "SOCRMODE" => {
                require(
                    sock.info[4] & 0x100 == 0,
                    "service_socket_tcp_required",
                    number,
                )?;
                let mode = self.read(mem, 2, 4)?;
                range(mode[2].into(), 0, 1, "service_receive_mode")?;
                range(mode[3].into(), 1, 10238, "service_receive_size")?;
                sock.receive_mode = (mode[2], mode[3]);
            }
            "ECPRTCL" => {
                let count = range(self.number(mem, 2)?, 1, 8, "service_protocol_count")? as u16;
                let ids = self.read(mem, 3, u32::from(count) + 2)?;
                let mut packets = [0; 8];
                for (target, id) in packets.iter_mut().zip(&ids[2..]) {
                    let n = image
                        .protocol_packets
                        .get(&(number, *id))
                        .copied()
                        .ok_or("service_image_unset")?;
                    range(n.into(), 0, 16, "service_match_packet")?;
                    *target = n;
                }
                self.write(mem, 3, 0, &[count, 0])?;
                self.write(mem, 3, 10, &packets)?;
            }
            "SOCRCV" | "SOCRCVS" | "SOCRDATA" => {
                let payload = sock.received.front().map(Vec::as_slice).unwrap_or_default();
                range(payload.len() as i64, 0, 10238, "service_receive_length")?;
                let mut data = frame(payload);
                if operation == "SOCRDATA" {
                    let count =
                        range(self.number(mem, 4)?, 0, 5120, "service_peek_count")? as usize;
                    if count != 0 {
                        data.resize(count, 0);
                        self.write(mem, 3, 0, &data)?;
                    }
                } else {
                    self.write(mem, if operation == "SOCRCVS" { 2 } else { 3 }, 0, &data)?;
                    sock.received.pop_front();
                    if let Some(peer) = sock.pending_peer.take() {
                        sock.info[..3].copy_from_slice(&peer);
                    }
                }
            }
            _ => return Err("unsupported_socket_operation".into()),
        }
        let mask = 1_i64 << (number - 1);
        for (register, value) in [
            ("SD1504", sock.opened),
            ("SD1506", !sock.received.is_empty()),
        ] {
            let n = mem.read(&Arg::parse(register, "A16", false)?)?.integer()?;
            word(mem, register, (n & !mask) | if value { mask } else { 0 })?;
        }
        Ok(0)
    }

    fn slmp(&self, mem: &mut Memory, image: &mut ServiceImage) -> Result<u16> {
        let control = self.read(mem, 1, 12)?;
        require(matches!(control[0], 0 | 1), "service_slmp_mode", control[0])?;
        range(control[2].into(), 1, 9, "service_slmp_channel")?;
        let ip = u32::from(control[3]) | u32::from(control[4]) << 16;
        range(ip.into(), 1, 0xffff_fffe, "service_slmp_ip")?;
        range(control[5].into(), 1, 65534, "service_slmp_port")?;
        require(
            control[6..8] == [0, 255]
                && control[9] == 0
                && matches!(control[8], 0x03ff | 0x03d0..=0x03d3 | 0x03e0..=0x03e3),
            "service_slmp_target",
            control[8],
        )?;
        let request = (ip, control[5], control[8], self.payload(mem, 2, 2000)?);
        if control[0] & 1 != 0 {
            let response = image
                .slmp_replies
                .get(&request)
                .ok_or("service_image_unset")?;
            range(response.len() as i64, 2, 2000, "service_slmp_reply_length")?;
            self.write(mem, 3, 0, &frame(response))?;
        }
        image.slmp_sent.push(request);
        self.write(mem, 1, 10, &[0])?;
        self.write(mem, 1, 12, &[0; 7])?;
        Ok(0)
    }

    fn ftp(&self, mem: &mut Memory, image: &mut ServiceImage) -> Result<u16> {
        let flags = self.number(mem, 1)?;
        require(flags & !0xc == 0, "service_ftp_mode", flags)?;
        let name = self.filename(mem, 2)?;
        let directory = self.filename(mem, 3)?;
        let put = self.operation == "FTPPUT";
        let local = if put { &name } else { &directory };
        require(local.starts_with("2:/"), "service_sd_path", local)?;
        let basename = name.rsplit('/').next().unwrap_or_default();
        require(!basename.is_empty(), "service_ftp_file", &name)?;
        let (source, target) = if put {
            (&mut image.sd_files, &mut image.ftp_files)
        } else {
            (&mut image.ftp_files, &mut image.sd_files)
        };
        let data = source.get(&name).cloned().ok_or("service_image_unset")?;
        target.insert(
            format!("{}/{basename}", directory.trim_end_matches('/')),
            data,
        );
        if flags & 4 != 0 {
            source.remove(&name);
        }
        self.write(mem, 1, 2, &[1, 1])?;
        Ok(0)
    }

    fn sd_rw(&self, mem: &mut Memory, image: &mut ServiceImage) -> Result<u16> {
        self.unit()?;
        require(self.number(mem, 1)? == 2, "service_sd_drive", 1)?;
        let ctrl = self.read(mem, 2, 8)?;
        require(
            [0, 3, 6, 7].into_iter().all(|i| ctrl[i] == 0),
            "service_sd_binary_word_only",
            0,
        )?;
        let name = self.filename(mem, 3)?;
        require(
            !name.contains(['/', ':']),
            "service_sd_type2_filename",
            &name,
        )?;
        let path = format!("2:/{name}{}", if name.contains('.') { "" } else { ".BIN" });
        let mut pos = (usize::from(ctrl[4]) | usize::from(ctrl[5]) << 16) * 2;
        if self.operation == "FREAD" {
            let Some(file) = image.sd_files.get(&path) else {
                return Ok(0x8002);
            };
            require(pos != 0x0001_ffff_fffe, "service_sd_offset", pos)?;
            let size = range(ctrl[2].into(), 1, 65535, "service_file_count")? as usize;
            require(file.len().is_multiple_of(2), "service_sd_odd_file", &path)?;
            let payload = &file[pos.min(file.len())..(pos + size * 2).min(file.len())];
            let mut data = frame(payload);
            data[0] = (payload.len() / 2) as u16;
            self.write(mem, 4, 0, &data)?;
        } else {
            let size = range(self.number(mem, 4)?, 1, 65535, "service_file_count")? as u32;
            let data = bytes(&self.read(mem, 4, size + 1)?[1..]);
            if !image.sd_files.contains_key(&path) {
                pos = 0;
            }
            let file = image.sd_files.entry(path).or_default();
            if pos == 0x0001_ffff_fffe {
                pos = file.len();
            }
            if pos <= file.len() {
                let end = (pos + data.len()).min(file.len());
                file.splice(pos..end, data);
                self.write(mem, 2, 2, &[size as u16])?;
            } else {
                self.write(mem, 2, 2, &[0])?;
            }
        }
        Ok(0)
    }

    fn peer(&self, mem: &mut Memory, image: &mut ServiceImage) -> Result<u16> {
        let number = range(self.number(mem, 0)?, 0x3e0, 0x3e3, "service_peer_number")? as u16;
        let peer = image.peers.get_mut(&number).ok_or("service_image_unset")?;
        let size = range(
            self.read(mem, 1, 2)?[1].into(),
            1,
            8192,
            "service_peer_count",
        )? as u32;
        let read = self.operation == "DDRD";
        let (local, remote) = if read { (3, 2) } else { (2, 3) };
        let Port::Text(remote) = &self.ports[remote] else {
            return Err("service_peer_word_device".into());
        };
        let raw = remote.read(mem, None)?;
        let address = std::str::from_utf8(&raw)
            .ok()
            .and_then(|s| s.strip_prefix('D'))
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|s| s.parse::<u32>().ok())
            .ok_or("service_peer_word_device")?;
        let end = address
            .checked_add(size)
            .ok_or("service_peer_word_device")?;
        if read {
            let words = (address..end)
                .map(|pos| peer.get(&pos).copied().unwrap_or(0))
                .collect::<Vec<_>>();
            self.write(mem, local, 0, &words)?;
        } else {
            peer.extend((address..end).zip(self.read(mem, local, size)?));
        }
        Ok(0)
    }

    fn refresh(&self, mem: &mut Memory, image: &mut ServiceImage) -> Result<u16> {
        let refresh = image
            .refresh
            .get_mut(&self.unit()?)
            .ok_or("service_image_unset")?;
        let snapshot = refresh
            .outbound
            .keys()
            .map(|raw| {
                let arg = Arg::parse(raw, "A16", false)?;
                Ok((raw.clone(), mem.read(&arg)?.integer()? as u16))
            })
            .collect::<Result<Vec<_>>>()?;
        for (target, &value) in &refresh.inbound {
            word(mem, target, i64::from(value))?;
        }
        refresh.outbound.extend(snapshot);
        Ok(0)
    }
}

pub(super) fn range(value: i64, low: i64, high: i64, reason: &str) -> Result<i64> {
    require((low..=high).contains(&value), reason, value)?;
    Ok(value)
}

pub(super) fn require(condition: bool, reason: &str, detail: impl std::fmt::Display) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(format!("{reason}: {detail}"))
    }
}

fn frame(payload: &[u8]) -> Vec<u16> {
    std::iter::once(payload.len() as u16)
        .chain(
            payload
                .chunks(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair.get(1).copied().unwrap_or(0)])),
        )
        .collect()
}

fn bytes(words: &[u16]) -> Vec<u8> {
    words.iter().flat_map(|word| word.to_le_bytes()).collect()
}

fn word(mem: &mut Memory, raw: &str, value: i64) -> Result<()> {
    mem.write(&Arg::parse(raw, "A16", true)?, Scalar::Int(value))
}

fn bit(mem: &mut Memory, raw: &str, value: bool) -> Result<()> {
    mem.write(&Arg::parse(raw, "Abl", true)?, Scalar::Bool(value))
}

fn read_bit(mem: &Memory, raw: &str) -> Result<bool> {
    mem.read(&Arg::parse(raw, "Abl", false)?)?.bit()
}
