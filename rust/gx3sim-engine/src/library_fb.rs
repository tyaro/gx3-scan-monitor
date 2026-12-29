//! Library FBs compiled from their saved instance declarations.
use crate::memory::{Arg, LibraryDelay, Memory, Scalar, TimedDevice};
use gx3sim_ir::fbd::LibraryFb;
use gx3sim_ir::LabelShapes;

type Result<T> = std::result::Result<T, String>;

pub(crate) struct CountPort {
    signal: Arg,
    previous: Arg,
    control: Arg,
    output: Arg,
}

pub(crate) enum Prepared {
    Enabled {
        input: Arg,
        output: Arg,
        body: Box<Prepared>,
    },
    Counter {
        up: Option<Box<CountPort>>,
        down: Option<Box<CountPort>>,
        preset: Arg,
        current: Arg,
    },
    EdgeTrigger {
        clock: Arg,
        output: Arg,
        previous: Arg,
        rising: bool,
    },
    Latch {
        set: Arg,
        reset: Arg,
        output: Arg,
        set_dominant: bool,
    },
    DeviceCoil {
        kind: TimedDevice,
        fixed: Option<f64>,
        high: bool,
        coil: Arg,
        preset: Arg,
        initial: Arg,
        current: Arg,
        contact: Arg,
        timer: String,
    },
    Delay {
        pulse: bool,
        on_delay: bool,
        low_speed: bool,
        input: Arg,
        preset: Arg,
        output: Arg,
        elapsed: Arg,
        previous: Arg,
        timer: String,
    },
}

impl Prepared {
    pub fn compile(
        name: &str,
        definition: &LibraryFb,
        instance: &str,
        labels: &LabelShapes,
    ) -> Result<Self> {
        let raw = |formal: &str| -> Result<String> {
            let row = definition
                .rows
                .get(formal)
                .ok_or_else(|| format!("library_formal_missing: {name}.{formal}"))?;
            Ok(format!(
                "I{{b=l{{id={instance}}}:m=l{{id=_lid/{}/{row}}}}}",
                definition.table
            ))
        };
        let arg = |formal, code, target| Arg::parse(&raw(formal)?, code, target);
        if let Some(base) = name.strip_suffix("_E") {
            if !matches!(
                name,
                "SR_E"
                    | "RS_E"
                    | "R_TRIG_E"
                    | "F_TRIG_E"
                    | "CTU_E"
                    | "CTD_E"
                    | "CTUD_E"
                    | "TP_E"
                    | "TON_E"
                    | "TOF_E"
            ) {
                return Err(format!("unsupported library FB: {name}"));
            }
            return Ok(Self::Enabled {
                input: arg("EN", "Abl", false)?,
                output: arg("ENO", "Abl", true)?,
                body: Box::new(Self::compile(base, definition, instance, labels)?),
            });
        }
        match name {
            "R_TRIG" | "F_TRIG" => Ok(Self::EdgeTrigger {
                clock: arg("CLK", "Abl", false)?,
                output: arg("Q", "Abl", true)?,
                previous: arg("PREV_CLK", "Abl", true)?,
                rising: name == "R_TRIG",
            }),
            "RS" | "SR" => Ok(Self::Latch {
                set: arg(if name == "SR" { "S1" } else { "S" }, "Abl", false)?,
                reset: arg(if name == "SR" { "R" } else { "R1" }, "Abl", false)?,
                output: arg("Q1", "Abl", true)?,
                set_dominant: name == "SR",
            }),
            "CTU" | "CTD" | "CTUD" => {
                let port = |signal, previous, control, output| -> Result<CountPort> {
                    Ok(CountPort {
                        signal: arg(signal, "Abl", false)?,
                        previous: arg(previous, "Abl", true)?,
                        control: arg(control, "Abl", false)?,
                        output: arg(output, "Abl", true)?,
                    })
                };
                let both = name == "CTUD";
                Ok(Self::Counter {
                    up: (name != "CTD")
                        .then(|| port("CU", "PREV_CU", "R", if both { "QU" } else { "Q" }))
                        .transpose()?
                        .map(Box::new),
                    down: (name != "CTU")
                        .then(|| port("CD", "PREV_CD", "LD", if both { "QD" } else { "Q" }))
                        .transpose()?
                        .map(Box::new),
                    preset: arg("PV", "A16s", false)?,
                    current: arg("CV", "A16s", true)?,
                })
            }
            "TIMER_LOW_FB_M" | "COUNTER_FB_M" | "TIMER_10_FB_M" | "TIMER_100_FB_M"
            | "TIMER_HIGH_FB_M" | "TIMER_CONT_FB_M" | "TIMER_CONTHFB_M" => {
                let (member, kind) = match name {
                    "COUNTER_FB_M" => ("VarCounter", TimedDevice::Counter),
                    "TIMER_CONT_FB_M" | "TIMER_CONTHFB_M" => {
                        ("VarRetentiveTimer", TimedDevice::Retentive)
                    }
                    _ => ("VarTimer", TimedDevice::Timer),
                };
                let timer = raw(member)?;
                if Arg::for_ld(&timer, "A16", false, labels)?.timer()
                    != Some((timer.as_str(), kind))
                {
                    return Err(format!("timer_label_unresolved: {timer}"));
                }
                Ok(Self::DeviceCoil {
                    kind,
                    high: matches!(name, "TIMER_HIGH_FB_M" | "TIMER_CONTHFB_M"),
                    fixed: match name {
                        "TIMER_10_FB_M" => Some(10.0),
                        "TIMER_100_FB_M" => Some(100.0),
                        _ => None,
                    },
                    coil: arg("Coil", "Abl", false)?,
                    preset: arg("Preset", "A16s", false)?,
                    initial: arg("ValueIn", "A16s", false)?,
                    current: arg("ValueOut", "A16", true)?,
                    contact: arg("Status", "Abl", true)?,
                    timer,
                })
            }
            "TP" | "TON" | "TOF" | "TOF_LOW_PX" => {
                let low_speed = name == "TOF_LOW_PX";
                Ok(Self::Delay {
                    pulse: name == "TP",
                    on_delay: name == "TON",
                    low_speed,
                    input: arg("IN", "Abl", false)?,
                    preset: arg("PT", if low_speed { "A16s" } else { "A32" }, false)?,
                    output: arg("Q", "Abl", true)?,
                    elapsed: arg("ET", if low_speed { "A16" } else { "A32" }, true)?,
                    previous: arg("PREV_IN", "Abl", true)?,
                    timer: raw("T_INS")?,
                })
            }
            _ => Err(format!("unsupported library FB: {name}")),
        }
    }

    pub fn run(&self, memory: &mut Memory) -> Result<()> {
        match self {
            Self::Enabled {
                input,
                output,
                body,
            } => {
                let enabled = memory.read(input)?.bit()?;
                // The compiled code calls the block under the contact of EN: with EN off nothing in it moves.
                if enabled {
                    body.run(memory)?;
                }
                memory.write(output, Scalar::Bool(enabled))
            }
            Self::Counter {
                up,
                down,
                preset,
                current,
            } => {
                let pv = memory.read(preset)?.integer()?;
                if pv < 0 {
                    return Err(format!("counter_preset_out_of_range: {pv}"));
                }
                let mut cv = memory.read(current)?.integer()?;
                let signal = |port: Option<&CountPort>| -> Result<(bool, bool)> {
                    let Some(port) = port else {
                        return Ok((false, false));
                    };
                    let signal = memory.read(&port.signal)?.bit()?;
                    Ok((signal, signal && !memory.read(&port.previous)?.bit()?))
                };
                let (cu, rising_up) = signal(up.as_deref())?;
                let (cd, rising_down) = signal(down.as_deref())?;
                let reset = match up {
                    Some(p) => memory.read(&p.control)?.bit()?,
                    None => false,
                };
                let load = !reset
                    && match down {
                        Some(p) => memory.read(&p.control)?.bit()?,
                        None => false,
                    };
                if reset {
                    cv = 0
                } else if load {
                    cv = pv
                } else if rising_up && cv < pv {
                    cv += 1
                } else if rising_down && cv > 0 {
                    // Also when CU rises at the preset, where it does not count.
                    cv -= 1
                }
                for (port, signal, q) in
                    [(up, cu, !reset && cv >= pv), (down, cd, !load && cv == 0)]
                {
                    if let Some(p) = port {
                        memory.write(&p.previous, Scalar::Bool(signal))?;
                        memory.write(&p.output, Scalar::Bool(q))?;
                    }
                }
                memory.write(current, Scalar::Int(cv))
            }
            Self::EdgeTrigger {
                clock,
                output,
                previous,
                rising,
            } => {
                let current = memory.read(clock)?.bit()?;
                let fired = current == *rising && current != memory.read(previous)?.bit()?;
                memory.write(output, Scalar::Bool(fired))?;
                memory.write(previous, Scalar::Bool(current))
            }
            Self::Latch {
                set,
                reset,
                output,
                set_dominant,
            } => {
                let q = if *set_dominant {
                    memory.read(set)?.bit()?
                        || (!memory.read(reset)?.bit()? && memory.read(output)?.bit()?)
                } else {
                    !memory.read(reset)?.bit()?
                        && (memory.read(set)?.bit()? || memory.read(output)?.bit()?)
                };
                memory.write(output, Scalar::Bool(q))
            }
            Self::DeviceCoil {
                kind,
                high,
                fixed,
                coil,
                preset,
                initial,
                current,
                contact,
                timer,
            } => {
                let initial = memory.read(initial)?.integer()?;
                if initial != 0 && *kind == TimedDevice::Timer && fixed.is_none() && !*high {
                    return Err(format!("timer_initial_value_unobserved: {initial}"));
                }
                let (ticks, done) = memory.timer_coil_initial(
                    timer,
                    *kind,
                    memory.read(coil)?.bit()?,
                    memory.read(preset)?.integer()?,
                    *high,
                    Some((*fixed, initial)),
                )?;
                memory.write(current, Scalar::Int(i64::from(ticks)))?;
                memory.write(contact, Scalar::Bool(done))
            }
            Self::Delay {
                pulse,
                on_delay,
                low_speed,
                input,
                preset,
                output,
                elapsed,
                previous,
                timer,
            } => {
                let current = memory.read(input)?.bit()?;
                let last = memory.read(previous)?.bit()?;
                let unit = || {
                    if !low_speed {
                        return Ok(1.0);
                    }
                    memory
                        .timer_units_ms
                        .map(|(low, _)| low)
                        .filter(|low| low.is_finite() && *low > 0.0)
                        .ok_or("timer_unit_unknown: low")
                };
                let scale = if *low_speed
                    && (current == *on_delay)
                    && (current != last || memory.library_delays.contains_key(timer))
                {
                    unit()?
                } else {
                    1.0
                };
                let start = if *pulse {
                    current && !last && !memory.library_delays.contains_key(timer)
                } else {
                    current == *on_delay && current != last
                };
                if start {
                    let setting = memory.read(preset)?.integer()? as f64 * scale;
                    let long = memory
                        .long_timer_unit_ms
                        .ok_or("timer_unit_unknown: long")?;
                    if !(0.0 < long && long <= 1.0) {
                        return Err(format!("long_timer_unit_unobserved: {long}"));
                    }
                    let max = i32::MAX as f64;
                    if setting.fract() != 0.0
                        || !(1.0_f64.max(long)..=max.min((max * long).floor())).contains(&setting)
                    {
                        return Err(format!("timer_setting_range: {setting}"));
                    }
                    memory.library_delays.insert(
                        timer.clone(),
                        LibraryDelay {
                            start: memory.now_ms,
                            setting,
                            paused_at: None,
                        },
                    );
                }
                let (q, et) = if !*pulse && current != *on_delay {
                    memory.library_delays.remove(timer);
                    (current, 0)
                } else if let Some(state) = memory.library_delays.get(timer) {
                    let setting = state.setting;
                    let elapsed = (memory.now_ms - state.start).floor();
                    if *pulse && elapsed >= setting && !current {
                        memory.library_delays.remove(timer);
                        (false, 0)
                    } else {
                        let reported = elapsed.min(setting);
                        let ticks = ((reported - reported % scale) / scale).round() as i64;
                        ((elapsed >= setting) == *on_delay, ticks)
                    }
                } else if *on_delay {
                    return Err(format!("timer_state_unknown: {timer}"));
                } else {
                    (false, 0)
                };
                memory.write(output, Scalar::Bool(q))?;
                memory.write(elapsed, Scalar::Int(et))?;
                memory.write(previous, Scalar::Bool(current))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels() -> LabelShapes {
        LabelShapes {
            declarations: [("_lid/20/6".to_owned(), (Some(12), vec![]))].into(),
            fb_tables: vec![],
            member_locations: vec![],
            member_at: vec![],
        }
    }

    /// The CPU simulator of GX Works3 went from 3 to 2 when CU and CD rose together at PV.
    #[test]
    fn ctud_counts_down_when_both_inputs_rise_at_the_preset() {
        let names = ["PV", "CV", "CU", "PREV_CU", "R", "CD", "PREV_CD", "LD", "QU", "QD"];
        let definition = LibraryFb {
            table: "20".into(),
            rows: names.iter().zip(1..).map(|(name, row)| ((*name).into(), row)).collect(),
        };
        let counter = Prepared::compile("CTUD", &definition, "_lid/10/1", &labels()).unwrap();
        let port = |row: i64, code| Arg::parse(&format!("I{{b=l{{id=_lid/10/1}}:m=l{{id=_lid/20/{row}}}}}"), code, true).unwrap();
        let mut memory = Memory::default();
        memory.write(&port(1, "A16s"), Scalar::Int(3)).unwrap();
        for (up, down, load, expected) in [(true, false, true, 3), (false, false, false, 3), (true, true, false, 2)] {
            for (row, on) in [(3, up), (6, down), (8, load)] {
                memory.write(&port(row, "Abl"), Scalar::Bool(on)).unwrap();
            }
            counter.run(&mut memory).unwrap();
            assert_eq!(memory.read(&port(2, "A16s")).unwrap(), Scalar::Int(expected));
        }
    }

    #[test]
    fn rising_trigger_retains_preceding_input_per_instance() {
        let definition = LibraryFb {
            table: "20".into(),
            rows: [("CLK".into(), 1), ("Q".into(), 2), ("PREV_CLK".into(), 5)].into(),
        };
        let left = Prepared::compile("R_TRIG", &definition, "_lid/10/1", &labels()).unwrap();
        let right = Prepared::compile("R_TRIG", &definition, "_lid/10/2", &labels()).unwrap();
        let Prepared::EdgeTrigger {
            clock: left_clock,
            output: left_output,
            ..
        } = &left
        else {
            unreachable!()
        };
        let Prepared::EdgeTrigger {
            clock: right_clock,
            output: right_output,
            ..
        } = &right
        else {
            unreachable!()
        };
        let mut memory = Memory::default();
        for (left_in, right_in, left_out, right_out) in [
            (true, false, true, false),
            (true, true, false, true),
            (false, true, false, false),
            (true, false, true, false),
        ] {
            memory.write(left_clock, Scalar::Bool(left_in)).unwrap();
            memory.write(right_clock, Scalar::Bool(right_in)).unwrap();
            left.run(&mut memory).unwrap();
            right.run(&mut memory).unwrap();
            assert_eq!(memory.read(left_output).unwrap(), Scalar::Bool(left_out));
            assert_eq!(memory.read(right_output).unwrap(), Scalar::Bool(right_out));
        }
    }

    #[test]
    fn low_timer_outputs_follow_the_shared_timer_on_each_call() {
        let definition = LibraryFb {
            table: "20".into(),
            rows: [
                "Coil", "Preset", "ValueIn", "ValueOut", "Status", "VarTimer",
            ]
            .into_iter()
            .enumerate()
            .map(|(i, name)| (name.into(), 1 + i as i64))
            .collect(),
        };
        let call =
            Prepared::compile("TIMER_LOW_FB_M", &definition, "_lid/10/1", &labels()).unwrap();
        let Prepared::DeviceCoil {
            coil,
            preset,
            initial,
            current,
            contact,
            ..
        } = &call
        else {
            unreachable!()
        };
        let mut memory = Memory::default();
        memory.timer_units_ms = Some((1000.0, 100.0));
        memory.write(preset, Scalar::Int(2)).unwrap();
        for (at, on, ticks, done) in [
            (0.0, true, 0, false),
            (999.9, true, 0, false),
            (1000.0, true, 1, false),
            (2000.0, true, 2, true),
            (2200.0, false, 0, false),
            (2300.0, true, 0, false),
            (2400.0, false, 0, false),
            (3000.0, true, 1, false),
        ] {
            memory.previous_scan_ms = memory.now_ms;
            memory.now_ms = at;
            memory.write(coil, Scalar::Bool(on)).unwrap();
            call.run(&mut memory).unwrap();
            assert_eq!(memory.read(current).unwrap(), Scalar::Int(ticks));
            assert_eq!(memory.read(contact).unwrap(), Scalar::Bool(done));
        }
        memory.write(initial, Scalar::Int(1)).unwrap();
        assert_eq!(
            call.run(&mut memory).unwrap_err(),
            "timer_initial_value_unobserved: 1"
        );
    }

    #[test]
    fn timer_blocks_add_the_shared_pulses_of_every_scan_with_the_coil_on() {
        // GX Works3 1.130, R08EN: TIMER_10 and TIMER_CONTH whose coils go on in different scans always move in the
        // same scans, and a scan of 140 ms adds its 14 pulses to a coil that goes on in it.
        let mut memory = Memory::default();
        memory.timer_units_ms = Some((100.0, 10.0));
        // The first coil is on from 3 ms, the second only from 145 ms, and the third with a gap between.
        for (now, on, counts) in [
            (0.0, [false, false, false], [0, 0, 0]),
            (3.0, [true, false, true], [0, 0, 0]),
            (12.0, [true, false, true], [1, 0, 1]),
            (19.0, [true, false, false], [1, 0, 1]),
            (145.0, [true, true, false], [14, 13, 1]),
            (151.0, [true, true, true], [15, 14, 2]),
            (159.0, [true, true, true], [15, 14, 2]),
            (160.0, [true, true, true], [16, 15, 3]),
        ] {
            memory.previous_scan_ms = memory.now_ms;
            memory.now_ms = now;
            for (i, count) in counts.into_iter().enumerate() {
                let kind = [TimedDevice::Timer, TimedDevice::Timer, TimedDevice::Retentive][i];
                let unit = (i == 1).then_some(10.0);
                let timer = ["first", "second", "third"][i];
                let done = memory
                    .timer_coil_initial(timer, kind, on[i], 1000, true, Some((unit, 0)))
                    .unwrap();
                assert_eq!(done, (count, false), "{timer} at {now} ms");
            }
        }
    }

    fn timer_definition() -> LibraryFb {
        LibraryFb {
            table: "20".into(),
            rows: [
                ("IN", 1),
                ("PT", 2),
                ("Q", 3),
                ("ET", 4),
                ("PREV_IN", 7),
                ("T_INS", 8),
            ]
            .map(|(formal, row)| (formal.to_owned(), row))
            .into(),
        }
    }

    #[test]
    fn off_delay_latches_the_preset_at_the_falling_edge() {
        let call =
            Prepared::compile("TOF_LOW_PX", &timer_definition(), "_lid/10/1", &labels()).unwrap();
        let Prepared::Delay {
            input,
            preset,
            output,
            elapsed,
            ..
        } = &call
        else {
            unreachable!()
        };
        let mut memory = Memory::default();
        memory.timer_units_ms = Some((1000.0, 100.0));
        memory.long_timer_unit_ms = Some(0.001);
        for (time, incoming, pt, q, et) in [
            (0.0, false, 2, false, 0),
            (100.0, true, 2, true, 0),
            (300.0, false, 2, true, 0),
            (1299.9, false, 7, true, 0),
            (1300.0, false, 7, true, 1),
            (2300.0, false, 7, false, 2),
            (2400.0, true, 7, true, 0),
        ] {
            memory.now_ms = time;
            memory.write(input, Scalar::Bool(incoming)).unwrap();
            memory.write(preset, Scalar::Int(pt)).unwrap();
            call.run(&mut memory).unwrap();
            assert_eq!(memory.read(output).unwrap(), Scalar::Bool(q));
            assert_eq!(memory.read(elapsed).unwrap(), Scalar::Int(et));
        }
    }

    #[test]
    fn millisecond_delays_latch_dword_presets_at_their_starting_edge() {
        for (name, timing_input) in [("TON", true), ("TOF", false)] {
            let call =
                Prepared::compile(name, &timer_definition(), "_lid/10/1", &labels()).unwrap();
            let Prepared::Delay {
                input,
                preset,
                output,
                elapsed,
                previous,
                ..
            } = &call
            else {
                unreachable!();
            };
            let mut memory = Memory::default();
            memory.long_timer_unit_ms = Some(0.1);
            memory.write(previous, Scalar::Bool(!timing_input)).unwrap();
            for (time, value, pt, finished, et) in [
                (0.0, timing_input, 70_000, false, 0),
                (65_536.9, timing_input, 1, false, 65_536),
                (70_000.0, timing_input, 1, true, 70_000),
                (75_000.0, !timing_input, 0, false, 0),
            ] {
                memory.now_ms = time;
                memory.write(input, Scalar::Bool(value)).unwrap();
                memory.write(preset, Scalar::Int(pt)).unwrap();
                call.run(&mut memory).unwrap();
                assert_eq!(
                    memory.read(output).unwrap(),
                    Scalar::Bool(finished == timing_input)
                );
                assert_eq!(memory.read(elapsed).unwrap(), Scalar::Int(et));
            }
            memory.write(input, Scalar::Bool(timing_input)).unwrap();
            assert_eq!(call.run(&mut memory).unwrap_err(), "timer_setting_range: 0");
        }
    }

    /// A state that an earlier version saved with EN off goes on as the time does. What that version took off for an
    /// earlier pause is in `start` and stays.
    #[test]
    fn a_state_saved_while_an_earlier_version_paused_goes_on() {
        let definition = LibraryFb {
            table: "20".into(),
            rows: ["EN", "ENO", "IN", "PT", "Q", "ET", "PREV_IN", "T_INS"]
                .into_iter()
                .zip([-2, -3, 1, 2, 3, 4, 5, 6])
                .map(|(name, row)| (name.to_owned(), row))
                .collect(),
        };
        let port = |row: i64, code| Arg::parse(&format!("I{{b=l{{id=_lid/10/1}}:m=l{{id=_lid/20/{row}}}}}"), code, true).unwrap();
        let call = Prepared::compile("TON_E", &definition, "_lid/10/1", &labels()).unwrap();
        let mut memory = Memory::default();
        memory.long_timer_unit_ms = Some(0.001);
        for (row, on) in [(1, true), (5, true)] {
            memory.write(&port(row, "Abl"), Scalar::Bool(on)).unwrap();
        }
        memory.write(&port(2, "A32"), Scalar::Int(320)).unwrap();
        let saved = serde_json::from_str(r#"{"start":50.0,"setting":320.0,"paused_at":175.0}"#).unwrap();
        memory.library_delays.insert("I{b=l{id=_lid/10/1}:m=l{id=_lid/20/6}}".into(), saved);
        for (time, elapsed, done) in [(275.0, 225, false), (369.0, 319, false), (370.0, 320, true)] {
            memory.now_ms = time;
            memory.write(&port(-2, "Abl"), Scalar::Bool(true)).unwrap();
            call.run(&mut memory).unwrap();
            assert_eq!(memory.read(&port(4, "A32")).unwrap(), Scalar::Int(elapsed));
            assert_eq!(memory.read(&port(3, "Abl")).unwrap(), Scalar::Bool(done));
        }
    }

    /// The CPU simulator of GX Works3 went from 100 ms to 275 ms over 100 ms with EN off.
    #[test]
    fn the_time_goes_on_while_en_is_off() {
        let definition = LibraryFb {
            table: "20".into(),
            rows: ["EN", "ENO", "IN", "PT", "Q", "ET", "PREV_IN", "T_INS"]
                .into_iter()
                .zip([-2, -3, 1, 2, 3, 4, 5, 6])
                .map(|(name, row)| (name.to_owned(), row))
                .collect(),
        };
        let port = |row: i64, code| Arg::parse(&format!("I{{b=l{{id=_lid/10/1}}:m=l{{id=_lid/20/{row}}}}}"), code, true).unwrap();
        for (name, timing_input) in [("TP_E", true), ("TON_E", true), ("TOF_E", false)] {
            let call = Prepared::compile(name, &definition, "_lid/10/1", &labels()).unwrap();
            let mut memory = Memory::default();
            memory.long_timer_unit_ms = Some(0.001);
            memory.write(&port(5, "Abl"), Scalar::Bool(!timing_input)).unwrap();
            memory.write(&port(1, "Abl"), Scalar::Bool(timing_input)).unwrap();
            memory.write(&port(2, "A32"), Scalar::Int(320)).unwrap();
            for (time, enabled, elapsed) in [(0.0, true, 0), (100.0, true, 100), (175.0, false, 100), (275.0, true, 275), (375.0, true, 320)] {
                memory.now_ms = time;
                memory.write(&port(-2, "Abl"), Scalar::Bool(enabled)).unwrap();
                call.run(&mut memory).unwrap();
                assert_eq!(memory.read(&port(4, "A32")).unwrap(), Scalar::Int(elapsed), "{name} at {time} ms");
                assert_eq!(memory.read(&port(-3, "Abl")).unwrap(), Scalar::Bool(enabled));
            }
        }
    }

    /// The CPU simulator of GX Works3 leaves the block as it is while EN is off: an edge that came and went leaves no
    /// trace, and one that lasts until EN is on again counts then.
    #[test]
    fn an_edge_is_found_between_two_scans_with_en_on() {
        let port = |row: i64, code| Arg::parse(&format!("I{{b=l{{id=_lid/10/1}}:m=l{{id=_lid/20/{row}}}}}"), code, true).unwrap();
        let compile = |name, rows: &[(&str, i64)]| {
            let definition = LibraryFb { table: "20".into(), rows: rows.iter().map(|(name, row)| (name.to_string(), *row)).collect() };
            Prepared::compile(name, &definition, "_lid/10/1", &labels()).unwrap()
        };
        let edge = [("EN", -2), ("ENO", -3), ("CLK", 1), ("Q", 2), ("PREV_CLK", 5)];
        let count = [("EN", -2), ("ENO", -3), ("CU", 1), ("R", 3), ("PV", 4), ("Q", 2), ("CV", 7), ("PREV_CU", 5)];
        let scans = [(true, false), (false, true), (true, true), (true, true), (false, false), (true, true), (false, false), (true, false)];
        for (name, rows, expected) in [
            ("R_TRIG_E", &edge[..], [0, 0, 1, 0, 0, 0, 0, 0]),
            ("F_TRIG_E", &edge[..], [0, 0, 0, 0, 0, 0, 0, 1]),
            ("CTU_E", &count[..], [0, 0, 1, 1, 1, 1, 1, 1]),
        ] {
            let call = compile(name, rows);
            let mut memory = Memory::default();
            memory.write(&port(4, "A16"), Scalar::Int(9)).unwrap();
            for (scan, ((enabled, signal), value)) in scans.into_iter().zip(expected).enumerate() {
                memory.write(&port(-2, "Abl"), Scalar::Bool(enabled)).unwrap();
                memory.write(&port(1, "Abl"), Scalar::Bool(signal)).unwrap();
                call.run(&mut memory).unwrap();
                let actual = if name == "CTU_E" { memory.read(&port(7, "A16")).unwrap() } else { memory.read(&port(2, "Abl")).unwrap() };
                let expected = if name == "CTU_E" { Scalar::Int(value) } else { Scalar::Bool(value == 1) };
                assert_eq!(actual, expected, "{name} in scan {scan}");
            }
        }
    }

    /// An earlier version took the input as seen while EN was off, so a state saved then does not hold what the input was
    /// in the last scan with EN on. The scan in which EN comes on again may miss an edge or find one too many. The next
    /// edges are found as they are, but a counter keeps the difference in its value until a reset or a load.
    #[test]
    fn a_state_saved_with_en_off_by_an_earlier_version_may_be_wrong_for_one_edge() {
        let port = |row: i64, code| Arg::parse(&format!("I{{b=l{{id=_lid/10/1}}:m=l{{id=_lid/20/{row}}}}}"), code, true).unwrap();
        let rows = [("EN", -2), ("ENO", -3), ("CLK", 1), ("CU", 1), ("Q", 2), ("R", 3), ("PV", 4), ("PREV_CLK", 5), ("PREV_CU", 5), ("CV", 7)];
        let definition = LibraryFb { table: "20".into(), rows: rows.map(|(name, row)| (name.to_owned(), row)).into() };
        // EN comes on with the input at `level`. Only `seen`, the input kept in the state, decides whether that is an edge.
        for (name, level) in [("R_TRIG_E", true), ("F_TRIG_E", false), ("CTU_E", true)] {
            let call = Prepared::compile(name, &definition, "_lid/10/1", &labels()).unwrap();
            for (seen, expected) in [(level, [0, 0, 1]), (!level, [1, 0, 1])] {
                let mut memory = Memory::default();
                memory.write(&port(4, "A16"), Scalar::Int(9)).unwrap();
                memory.write(&port(5, "Abl"), Scalar::Bool(seen)).unwrap();
                memory.write(&port(-2, "Abl"), Scalar::Bool(true)).unwrap();
                let mut count = 0;
                for (signal, edge) in [level, !level, level].into_iter().zip(expected) {
                    memory.write(&port(1, "Abl"), Scalar::Bool(signal)).unwrap();
                    call.run(&mut memory).unwrap();
                    count += edge;
                    if name == "CTU_E" {
                        assert_eq!(memory.read(&port(7, "A16")).unwrap(), Scalar::Int(count), "{name} {seen}");
                    } else {
                        assert_eq!(memory.read(&port(2, "Abl")).unwrap(), Scalar::Bool(edge == 1), "{name} {seen}");
                    }
                }
            }
        }
    }
}
