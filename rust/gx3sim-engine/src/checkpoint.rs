//! Versioned, local single-CPU state at a committed END. Compiled instructions,
//! label layouts and scheduled writes are reconstructed from the same trial IR.
use crate::{address_cells::Address, ld::cpu_pid::Bank, memory::{Memory, TextHead, BLOCK_WORDS}, Engine, Result};
use bincode::Options;
use gx3sim_ir::TrialIr;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{cell::RefCell, collections::{BTreeMap, HashMap}, sync::Arc};

const MAGIC: &[u8] = b"GX3END\x01";
const MAX_BYTES: u64 = 256 * 1024 * 1024;

fn codec() -> impl Options {
    bincode::DefaultOptions::new()
        .with_limit(MAX_BYTES)
        .reject_trailing_bytes()
}

impl Engine {
    pub(crate) fn export_end(&self) -> Result<Vec<u8>> {
        if self.socket.is_some() {
            return Err("checkpoint unavailable for live Ethernet socket trials".into());
        }
        if self.state.number.checked_sub(1) != Some(self.state.memory.scan_number)
            || !self.state.memory.checkpoint_ready()
        {
            return Err("checkpoint requires a committed single-CPU END".into());
        }
        let mut bytes = MAGIC.to_vec();
        with_origins(|| {
            codec().serialize_into(
                &mut bytes,
                &(self.state.number, &self.state.edges, &self.state.memory),
            )?;
            // Only with such programs, so that older checkpoints of the others stay readable.
            if !self.state.triggers.is_empty() {
                codec().serialize_into(&mut bytes, &self.state.triggers)?;
            }
            // Only with SFC blocks held by RST, for the same reason.
            let held = self.state.memory.sfc.held();
            let pid = &self.state.memory.cpu_pid;
            let with_pid = pid.iter().any(|bank| bank.in_use());
            let block = self.state.memory.file_register_block();
            let texts = self.state.memory.saved_text_heads();
            if !held.is_empty() || with_pid || block != 0 || texts.is_some() {
                codec().serialize_into(&mut bytes, &held)?;
            }
            // Only with PID control in use. The list of held blocks before it may be empty.
            if with_pid || block != 0 || texts.is_some() {
                codec().serialize_into(&mut bytes, pid)?;
            }
            // Only in another block of the file register. The PID control before it may be unused.
            if block != 0 || texts.is_some() {
                codec().serialize_into(&mut bytes, &block)?;
            }
            // Only with STRING labels. All before it may be unused.
            if let Some(texts) = texts {
                codec().serialize_into(&mut bytes, texts)?;
            }
            Ok(())
        })?;
        Ok(bytes)
    }

    pub(crate) fn import_end(doc: &TrialIr, bytes: &[u8]) -> Result<Self> {
        let data = bytes
            .strip_prefix(MAGIC)
            .ok_or("unsupported engine checkpoint")?;
        if data.len() as u64 > MAX_BYTES {
            return Err("engine checkpoint exceeds size limit".into());
        }
        let mut engine = Self::new(doc)?;
        let (number, edges, mut memory, triggers, held, pid, block, texts) = with_origins(|| {
            let mut data = data;
            let (number, edges, memory): (usize, Vec<bool>, Memory) = codec().deserialize_from(&mut data)?;
            let triggers = if engine.state.triggers.is_empty() {
                Vec::new()
            } else {
                codec().deserialize_from(&mut data)?
            };
            let held: Option<Vec<u32>> = if data.is_empty() { None } else { Some(codec().deserialize_from(&mut data)?) };
            let pid: Option<[Bank; 2]> = if data.is_empty() { None } else { Some(codec().deserialize_from(&mut data)?) };
            let block: Option<u32> = if data.is_empty() { None } else { Some(codec().deserialize_from(&mut data)?) };
            let texts: Option<BTreeMap<String, TextHead>> = if data.is_empty() { None } else { Some(codec().deserialize(data)?) };
            Ok((number, edges, memory, triggers, held, pid, block, texts))
        })?;
        if number == 0
            || number == usize::MAX
            || memory.scan_number != number - 1
            || edges.len() != engine.state.edges.len()
            || triggers.len() != engine.state.triggers.len()
            || held.is_some_and(|held| held.is_empty() && pid.is_none() || !memory.sfc.hold(&held))
            || pid.as_ref().is_some_and(|pid| block.is_none() && !pid.iter().any(Bank::in_use))
            || block == Some(0) && texts.is_none()
        {
            return Err("inconsistent engine checkpoint".into());
        }
        memory.cpu_pid = pid.unwrap_or_default();
        memory.r08en_address_layout = engine.state.memory.r08en_address_layout;
        memory.restore_counter_aliases()?;
        memory.check_assigned_strings(&engine.state.memory)?;
        memory.restore_layout(engine.state.memory);
        memory.restore_text_heads(texts);
        memory.restore_file_register_block(block.unwrap_or(0))?;
        memory.first_run_scan = engine.program.first_run_scan(memory.scan_number);
        engine.state.memory = memory;
        engine.state.edges = edges;
        engine.state.number = number;
        engine.state.triggers = triggers;
        Ok(engine)
    }
}

// serde's default Arc representation duplicates equal values. The CPU compares
// address allocations by identity and its digest also distinguishes unknown-word
// origins. Share one reference table across device cells and labels for one codec call.
#[derive(Default)]
struct Origins {
    ids: HashMap<*const (), usize>,
    addresses: HashMap<usize, Arc<Address>>,
    sources: HashMap<usize, Arc<str>>,
}
thread_local! {
    static ORIGINS: RefCell<Origins> = RefCell::default();
}

fn with_origins<T>(run: impl FnOnce() -> bincode::Result<T>) -> Result<T> {
    struct Clear;
    impl Drop for Clear {
        fn drop(&mut self) {
            ORIGINS.with(|table| table.take());
        }
    }
    let _clear = Clear;
    run().map_err(|error| format!("engine checkpoint: {error}"))
}

/// Version 0.3.0 kept an address as it was written, and ran block 0 of the file register only. R2999 is then ZR2999, which
/// a later RSET does not move. This version saves no address with R: see `Memory::store_address`.
fn in_file_register(address: Arc<Address>) -> std::result::Result<Arc<Address>, String> {
    let number = address.base.strip_prefix('R').and_then(|number| number.parse::<u32>().ok());
    match number {
        None => Ok(address),
        Some(number) if number < BLOCK_WORDS => {
            Ok(Arc::new(Address { base: format!("ZR{number}"), offset: address.offset }))
        }
        Some(number) => Err(format!(
            "a trial saved by version 0.3.0 or earlier has the address of R{number}, outside block 0: start a new trial"
        )),
    }
}

macro_rules! shared_origin {
    ($module:ident, $value:ty, $restored:expr) => {
        pub(crate) mod $module {
            use super::*;
            pub(crate) fn serialize<S: Serializer>(
                value: &Arc<$value>,
                out: S,
            ) -> std::result::Result<S::Ok, S::Error> {
                let id = ORIGINS.with(|table| {
                    let mut table = table.borrow_mut();
                    let next = table.ids.len();
                    *table
                        .ids
                        .entry(Arc::as_ptr(value).cast::<()>())
                        .or_insert(next)
                });
                (id, value).serialize(out)
            }
            pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
                input: D,
            ) -> std::result::Result<Arc<$value>, D::Error> {
                let (id, value) = <(usize, Arc<$value>)>::deserialize(input)?;
                let value = $restored(value).map_err(serde::de::Error::custom)?;
                ORIGINS.with(|table| {
                    let mut table = table.borrow_mut();
                    let origin = table
                        .$module
                        .entry(id)
                        .or_insert_with(|| Arc::clone(&value));
                    if origin != &value {
                        return Err(serde::de::Error::custom("conflicting checkpoint origins"));
                    }
                    Ok(Arc::clone(origin))
                })
            }
        }
    };
}
shared_origin!(addresses, Address, in_file_register);
shared_origin!(sources, str, Ok::<_, String>);

pub(crate) mod masks {
    use super::*;
    pub(crate) fn serialize<S: Serializer>(
        value: &[u16; 64],
        out: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        value.as_slice().serialize(out)
    }
    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        input: D,
    ) -> std::result::Result<[u16; 64], D::Error> {
        Vec::<u16>::deserialize(input)?
            .try_into()
            .map_err(|_| serde::de::Error::custom("invalid interrupt masks"))
    }
}

// ModelName has an untagged IR encoding and requires a self-describing codec.
pub(crate) mod module_io {
    use super::*;
    use gx3sim_ir::module_io::Image;
    pub(crate) fn serialize<S: Serializer>(
        value: &Option<Image>,
        out: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        serde_json::to_vec(value)
            .map_err(serde::ser::Error::custom)?
            .serialize(out)
    }
    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        input: D,
    ) -> std::result::Result<Option<Image>, D::Error> {
        let bytes = Vec::<u8>::deserialize(input)?;
        serde_json::from_slice(&bytes).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::TimedDevice;

    #[test]
    fn legacy_counter_spellings_restore_to_one_device() {
        let doc = gx3sim_ir::read_ir(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/relay.json"),
        ).unwrap();
        let mut cpu = Engine::new(&doc).unwrap();
        cpu.scan().unwrap();
        // Construct the literal timer keys written by older versions.
        cpu.state.memory.set_timing_image("C008", 12, true, false);
        for duplicate in [false, true] {
            if duplicate {
                cpu.state.memory.set_timing_image("C8", 12, true, false);
            }
            let restored = Engine::import_end(&doc, &cpu.export_end().unwrap()).unwrap();
            assert_eq!(restored.state.memory.timing_image("C8"), (12, true, false));
        }
        cpu.state.memory.set_timing_image("C8", 7, false, true);
        assert!(matches!(
            Engine::import_end(&doc, &cpu.export_end().unwrap()),
            Err(e) if e.contains("conflicting saved states for counter C8")
        ));
    }

    /// Version 0.3.0 kept the address of R10 by that name.
    #[test]
    fn an_old_address_in_the_file_register_stays_in_block_0_after_rset() {
        use crate::memory::{Arg, Scalar};
        let doc = gx3sim_ir::read_ir(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/relay.json"),
        ).unwrap();
        let arg = |raw: &str, code: &str| Arg::for_ld(raw, code, true, &Default::default()).unwrap();
        // A device, and the label of a program, that hold the address.
        let pointers = [arg("D100", "A32"), Arg::parse("l{id=_lid/91/1}", "A32", true).unwrap()];
        let saved = |base: &str| {
            let mut cpu = Engine::new(&doc).unwrap();
            let memory = &mut cpu.state.memory;
            memory.qdr = Some(("3:FILEREG".into(), 65536));
            for (address, value) in [("ZR10", 11), ("ZR32778", 22)] {
                memory.write(&arg(address, "A16"), Scalar::Int(value)).unwrap();
            }
            let address = Arc::new(Address { base: base.into(), offset: 0 });
            pointers.iter().for_each(|pointer| memory.write_address(pointer, &address).unwrap());
            cpu.scan().unwrap();
            cpu.export_end().unwrap()
        };
        let mut digests = Vec::new();
        for base in ["R10", "ZR10"] {
            let mut cpu = Engine::import_end(&doc, &saved(base)).unwrap();
            digests.push(cpu.end_digest());
            let memory = &mut cpu.state.memory;
            for block in [0, 1] {
                memory.select_file_register_block(block).unwrap();
                assert_eq!(memory.read(&arg("R10", "A16")).unwrap(), Scalar::Int([11, 22][block as usize]));
                for pointer in &pointers {
                    // Both words of the pointer still come from one address.
                    let address = memory.read_address(pointer).unwrap().unwrap();
                    assert_eq!((address.base.as_str(), address.offset), ("ZR10", 0), "{base}");
                    let target = Arg::through(pointer.clone());
                    assert_eq!(memory.read(&target).unwrap(), Scalar::Int(11), "{base} in block {block}");
                }
            }
        }
        assert_eq!(digests[0], digests[1]);
        let error = Engine::import_end(&doc, &saved("R32768")).err().unwrap();
        assert!(error.contains("the address of R32768, outside block 0"), "{error}");
    }

    #[test]
    fn what_lies_behind_a_short_text_survives_a_checkpoint() {
        let mut doc = gx3sim_ir::read_ir(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/relay.json"),
        ).unwrap();
        doc.short_strings = Some(BTreeMap::new());
        let mut cpu = Engine::new(&doc).unwrap();
        cpu.scan().unwrap();
        let text = crate::memory::Arg::parse("l{id=_lid/91/1}", "Ass", true).unwrap();
        let without = cpu.export_end().unwrap();
        for value in ["   555", "12"] {
            cpu.state.memory.write_text_with_limit(&text, value.into(), 32).unwrap();
            let restored = Engine::import_end(&doc, &cpu.export_end().unwrap()).unwrap();
            let heads = [&cpu, &restored].map(|cpu| cpu.state.memory.read_text_head(&text).unwrap());
            assert_eq!(heads[0], heads[1]);
            assert_eq!(heads[1][5], Some(b'5'), "{value}");
        }
        assert!(Engine::import_end(&doc, &without).is_ok());
    }

    #[test]
    fn first_scan_relays_survive_a_checkpoint_after_initial_programs() {
        let mut doc = gx3sim_ir::read_ir(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/relay.json"),
        )
        .unwrap();
        for with_initial in [false, true] {
            if with_initial {
                let name = doc.plan.sheets[0].program_name.get_or_insert("FIRST".into());
                doc.plan.initial = vec![name.clone()];
            }
            let mut cpu = Engine::new(&doc).unwrap();
            for scan in 0..3 {
                cpu.scan().unwrap();
                let first = scan <= usize::from(with_initial);
                assert_eq!(cpu.state.memory.first_run_scan, first);
                let restored = Engine::import_end(&doc, &cpu.export_end().unwrap()).unwrap();
                assert_eq!(restored.state.memory.first_run_scan, first);
            }
        }
    }

    #[test]
    fn timer_blocks_count_the_shared_pulses_as_before_after_a_restart() {
        let doc = gx3sim_ir::read_ir(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/relay.json"),
        )
        .unwrap();
        // One coil is on all the time, one goes on, off and on again, and one keeps its count between.
        let run = |cpu: &mut Engine| {
            cpu.scan().unwrap();
            let number = cpu.state.memory.scan_number;
            let unit = doc.trial.scan_ms * 0.7;
            let again = number % 5 >= 2;
            [
                ("on", TimedDevice::Timer, true),
                ("again", TimedDevice::Timer, again),
                ("kept", TimedDevice::Retentive, again),
            ]
            .map(|(name, kind, on)| {
                let block = Some((Some(unit), 0));
                cpu.state.memory.timer_coil_initial(name, kind, on, 1000, false, block).unwrap().0
            })
        };
        let mut cpu = Engine::new(&doc).unwrap();
        let counts: Vec<_> = (0..15).map(|_| run(&mut cpu)).collect();
        assert_eq!(counts[14][0], 20, "14 scans of 1/0.7 pulses");
        for saved in 1..14 {
            let mut cpu = Engine::new(&doc).unwrap();
            for _ in 0..saved {
                run(&mut cpu);
            }
            let mut restored = Engine::import_end(&doc, &cpu.export_end().unwrap()).unwrap();
            for (scan, expected) in counts.iter().enumerate().skip(saved) {
                assert_eq!(run(&mut restored), *expected, "scan {scan} after a restart at {saved}");
            }
        }
    }

    #[test]
    fn timer_coils_reach_the_setting_in_the_same_scan_after_a_restart() {
        let doc = gx3sim_ir::read_ir(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/relay.json"),
        )
        .unwrap();
        // The coil runs in every scan, only outside a jump of three scans, or with a gap that keeps the count. The
        // setting goes up after it was reached.
        let run = |cpu: &mut Engine| {
            cpu.scan().unwrap();
            let memory = &mut cpu.state.memory;
            memory.timer_units_ms = Some((doc.trial.scan_ms * 0.7, 10.0));
            let number = memory.scan_number;
            let setting = if number < 14 { 12 } else { 40 };
            for (name, kind, runs, on) in [
                ("T0", TimedDevice::Timer, true, true),
                ("T1", TimedDevice::Timer, !(4..7).contains(&number), true),
                ("ST0", TimedDevice::Retentive, true, number % 5 >= 2),
            ] {
                if runs {
                    memory.timer_coil(name, kind, on, setting, false).unwrap();
                }
            }
            ["T0", "T1", "ST0"].map(|name| memory.timing_image(name))
        };
        let mut cpu = Engine::new(&doc).unwrap();
        let states: Vec<_> = (0..18).map(|_| run(&mut cpu)).collect();
        assert_eq!(states.iter().position(|state| state[0].1), Some(9), "12 pulses of 0.7 scans");
        assert_eq!(states[3][1], states[6][1], "the jump");
        assert!(states[6][1].0 < states[6][0].0);
        assert_eq!(states[17][0], (12, true, true), "a setting raised after it was reached");
        for saved in 1..17 {
            let mut cpu = Engine::new(&doc).unwrap();
            for _ in 0..saved {
                run(&mut cpu);
            }
            let mut restored = Engine::import_end(&doc, &cpu.export_end().unwrap()).unwrap();
            for (scan, expected) in states.iter().enumerate().skip(saved) {
                assert_eq!(run(&mut restored), *expected, "scan {scan} after a restart at {saved}");
            }
        }
    }

    /// An earlier version looked at the value again at each OUT C, also after a program had written it.
    #[test]
    fn a_done_timer_or_counter_stays_done_after_a_restart() {
        let doc = gx3sim_ir::read_ir(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/relay.json"),
        )
        .unwrap();
        let restart = |cpu: &Engine| Engine::import_end(&doc, &cpu.export_end().unwrap()).unwrap();
        let out = |cpu: &mut Engine, setting| {
            let memory = &mut cpu.state.memory;
            memory.timer_coil("C0", TimedDevice::Counter, true, setting, false).unwrap();
            memory.timing_image("C0")
        };
        let mut cpu = Engine::new(&doc).unwrap();
        cpu.scan().unwrap();
        assert_eq!(out(&mut cpu, 1), (1, true, true));
        assert_eq!(out(&mut restart(&cpu), 30), (1, true, true));
        let current = crate::memory::Arg::for_ld("C0", "A16", true, &Default::default()).unwrap();
        for written in [0, 2_u32] {
            cpu.state.memory.write(&current, crate::memory::Scalar::Int(written.into())).unwrap();
            let mut restored = restart(&cpu);
            // Neither the next coil nor one more pulse counts or looks at the setting.
            for scan in 0..3 {
                assert_eq!(out(&mut restored, 5), (written, true, true), "{written} after {scan} scans");
                restored.state.memory.timer_coil("C0", TimedDevice::Counter, false, 5, false).unwrap();
            }
        }
        // A long counter and a long timer stay done too.
        let mut cpu = Engine::new(&doc).unwrap();
        cpu.scan().unwrap();
        let run = |cpu: &mut Engine, setting| {
            let memory = &mut cpu.state.memory;
            memory.long_timer_unit_ms = Some(1.0);
            memory.timer_coil("LC0", TimedDevice::LongCounter, true, setting, false).unwrap();
            memory.timer_coil("LT0", TimedDevice::LongTimer, true, setting - 1, false).unwrap();
            (memory.timing_image("LC0"), memory.timing_image("LT0"))
        };
        let done = ((1, true, true), (0, true, true));
        assert_eq!(run(&mut cpu, 1), done);
        assert_eq!(run(&mut restart(&cpu), 30), done);
    }

    #[test]
    fn fractional_timer_and_clock_carries_continue_after_end() {
        let doc = gx3sim_ir::read_ir(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/relay.json"),
        )
        .unwrap();
        let mut cpu = Engine::new(&doc).unwrap();
        cpu.scan().unwrap();
        cpu.state.memory.timer_units_ms = Some((10.0, 0.1));
        for time in [0.0, 9.75] {
            cpu.state.memory.previous_scan_ms = cpu.state.memory.now_ms;
            cpu.state.memory.now_ms = time;
            cpu.state
                .memory
                .timer_coil("T20", TimedDevice::Timer, true, 2, false)
                .unwrap();
        }
        cpu.state.memory.tick_clock(999.75).unwrap();
        let mut restored = Engine::import_end(&doc, &cpu.export_end().unwrap()).unwrap();
        for (time, expected) in [(10.0, 1), (20.0, 2)] {
            for state in [&mut cpu, &mut restored] {
                state.state.memory.previous_scan_ms = state.state.memory.now_ms;
                state.state.memory.now_ms = time;
                state
                    .state
                    .memory
                    .timer_coil("T20", TimedDevice::Timer, true, 2, false)
                    .unwrap();
                assert_eq!(state.state.memory.timing_image("T20").0, expected);
                state.state.memory.tick_clock(0.25).unwrap();
            }
            assert_eq!(
                cpu.state.memory.clock.as_ref().unwrap().read(),
                restored.state.memory.clock.as_ref().unwrap().read()
            );
        }
    }

    #[test]
    fn a_state_without_a_file_register_setting_takes_the_one_of_the_project() {
        let mut doc = gx3sim_ir::read_ir(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/relay.json"),
        ).unwrap();
        let mut cpu = Engine::new(&doc).unwrap();
        cpu.scan().unwrap();
        assert_eq!(cpu.state.memory.qdr, None);
        let state = cpu.export_end().unwrap();
        doc.register_file = Some(gx3sim_ir::RegisterFile { name: "3:FILEREG".into(), words: 65536 });
        let restored = Engine::import_end(&doc, &state).unwrap();
        assert_eq!(restored.state.memory.qdr, Some(("3:FILEREG".into(), 65536)));
    }

    #[test]
    fn a_restart_goes_on_in_the_selected_block_whatever_sd312_shows() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/relay.json");
        let mut doc = gx3sim_ir::read_ir(root).unwrap();
        doc.register_file = Some(gx3sim_ir::RegisterFile { name: "3:FILEREG".into(), words: 65536 });
        use crate::memory::Scalar;
        let arg = |raw: &str| crate::memory::Arg::parse(raw, "A16", true).unwrap();
        // The block that RSET selects, and what a program or a monitor writes to SD312 after that.
        for (block, shown) in [(0, None), (0, Some(1)), (1, None), (1, Some(0)), (1, Some(9))] {
            let mut cpu = Engine::new(&doc).unwrap();
            cpu.scan().unwrap();
            let memory = &mut cpu.state.memory;
            memory.write(&arg("ZR0"), Scalar::Int(10)).unwrap();
            memory.write(&arg("ZR32768"), Scalar::Int(11)).unwrap();
            memory.select_file_register_block(block).unwrap();
            if let Some(shown) = shown {
                memory.write(&arg("SD312"), Scalar::Int(shown)).unwrap();
            }
            let restored = Engine::import_end(&doc, &cpu.export_end().unwrap()).unwrap();
            assert_eq!(restored.state.memory.read(&arg("R0")), Ok(Scalar::Int(10 + block)), "{block} {shown:?}");
            assert_eq!(restored.end_digest(), cpu.end_digest());
        }
    }

    #[test]
    fn a_file_register_set_through_the_engine_goes_on_after_a_restart() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cpu_registers");
        let mut doc = gx3sim_ir::read_ir(root.join("file-bytes.json.gz")).unwrap();
        for other in [None, Some(gx3sim_ir::RegisterFile { name: "3:OTHER".into(), words: 1024 })] {
            doc.register_file = other;
            let mut cpu = Engine::new(&doc).unwrap();
            cpu.configure_register_file("3:設備".into(), 4);
            cpu.scan().unwrap();
            let mut restored = Engine::import_end(&doc, &cpu.export_end().unwrap()).unwrap();
            assert_eq!(restored.state.memory.qdr, Some(("3:設備".into(), 4)));
            // The next scan reads and writes the file with ZRRDB and ZRWRB.
            cpu.scan().unwrap();
            restored.scan().unwrap();
            assert_eq!(restored.end_digest(), cpu.end_digest());
        }
    }

    #[test]
    fn a_label_that_no_scan_wrote_takes_its_declared_value_after_a_restart() {
        use crate::memory::{Arg, Scalar};
        let label = |row: i64| format!("_lid/7/{row}");
        let arg = |row: i64| Arg::parse(&label(row), "A16", true).unwrap();
        let mut doc = gx3sim_ir::read_ir(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/relay.json"),
        ).unwrap();
        doc.version = 2;
        doc.initial_state = Some(gx3sim_ir::InitialState { words: vec![], bits: vec![], labels: None, timers: vec![] });
        // Without the declared values, as versions up to v0.3.0 read labels of ST and LD in every mode.
        let mut cpu = Engine::new(&doc).unwrap();
        cpu.scan().unwrap();
        assert_eq!(cpu.state.memory.read(&arg(1)), Ok(Scalar::Int(0)));
        for (row, value) in [(2, 0), (3, 9)] {
            cpu.state.memory.write(&arg(row), Scalar::Int(value)).unwrap();
        }
        let state = cpu.export_end().unwrap();
        for (mode, unwritten) in [("zero", 0), ("dm", 0), ("latch", 0), ("dm+labels", 77), ("latch+labels", 77)] {
            doc.trial.initial = mode.into();
            doc.initial_state.as_mut().unwrap().labels = mode.ends_with("+labels").then(|| gx3sim_ir::InitialLabels {
                declarations: (1..=3).map(|row| (("7".into(), row), "77".into())).collect(),
                individual: vec![],
                ambiguous: vec![],
                device_assigned: vec![],
            });
            let restored = Engine::import_end(&doc, &state).unwrap();
            // A written value stays, also when it is 0.
            for (row, value) in [(1, unwritten), (2, 0), (3, 9)] {
                assert_eq!(restored.state.memory.read(&arg(row)), Ok(Scalar::Int(value)), "{mode} {row}");
            }
        }
    }
}
