use gx3sim_engine::multi::{Endpoint, LinkArea, Member, MultiPlc, Network, Route, Step};
use gx3sim_engine::scan_boundary::{AccessUnit, DeviceRange, DeviceWrite, ScanRunner};
use gx3sim_engine::Engine;
use std::time::Duration;

#[test]
fn station_ends_match_isolated_execution_on_a_shared_clock() {
    let relay = include_str!("fixtures/relay.json");
    let mut fast: gx3sim_ir::TrialIr = serde_json::from_str(relay).unwrap();
    let mut slow: gx3sim_ir::TrialIr = serde_json::from_str(relay).unwrap();
    fast.trial.scan_ms = 100.0;
    slow.trial.scan_ms = 250.0;
    let mut isolated = [
        ScanRunner::new(Engine::new(&fast).unwrap()),
        ScanRunner::new(Engine::new(&slow).unwrap()),
    ];
    let mut shared = MultiPlc::new(vec![
        Engine::new(&fast).unwrap(),
        Engine::new(&slow).unwrap(),
    ])
    .unwrap();
    for (station, value) in [(0, 123), (1, 456)] {
        let write = DeviceWrite {
            area: "D".into(),
            start: 0,
            values: vec![value],
            unit: AccessUnit::Word,
        };
        shared
            .io(station)
            .accept(std::slice::from_ref(&write))
            .unwrap();
        isolated[station].io().accept(&[write]).unwrap();
    }
    let mut seen = Vec::new();
    while let Some(time) = shared
        .next_time()
        .filter(|time| *time < Duration::from_millis(600))
    {
        let ends = shared.advance().unwrap();
        let digests = shared.end_digests(&ends);
        assert_eq!(ends.len(), digests.len());
        for ((station, end), digest) in ends.into_iter().zip(digests) {
            let solo = &mut isolated[station];
            assert_eq!(end.scan, solo.scan().unwrap().scan);
            assert_eq!(digest.unwrap(), solo.end_digest().unwrap());
            seen.push((time.as_millis(), station, end.scan));
        }
    }
    assert_eq!(
        seen,
        [
            (0, 0, 0),
            (0, 1, 0),
            (100, 0, 1),
            (200, 0, 2),
            (250, 1, 1),
            (300, 0, 3),
            (400, 0, 4),
            (500, 0, 5),
            (500, 1, 2),
        ]
    );
    let read = DeviceRange {
        area: "D".into(),
        start: 0,
        points: 1,
        unit: AccessUnit::Word,
    };
    assert_eq!(
        shared.io(0).read(std::slice::from_ref(&read)).unwrap(),
        [[123]]
    );
    assert_eq!(shared.io(1).read(&[read]).unwrap(), [[456]]);
}

fn linked_pair() -> MultiPlc {
    let engine = |period| {
        let mut ir: gx3sim_ir::TrialIr =
            serde_json::from_str(include_str!("fixtures/relay.json")).unwrap();
        ir.trial.scan_ms = period;
        Engine::new(&ir).unwrap()
    };
    MultiPlc::new(vec![engine(100.0), engine(150.0)]).unwrap()
}

fn route(area: LinkArea, cpu_area: &str, address: u32) -> Route {
    let endpoint = |station| Endpoint {
        station,
        area: cpu_area.into(),
        start: address,
    };
    Route {
        area,
        start: 0x1100,
        points: 1,
        source: endpoint(0),
        receivers: vec![endpoint(1)],
    }
}

fn network(number: u16, period_ms: u64, routes: Vec<Route>) -> Network {
    Network {
        members: Vec::new(),
        number,
        period: Duration::from_millis(period_ms),
        routes,
    }
}

#[test]
fn station_failure_preserves_only_earlier_ends_at_the_same_time() {
    check_station_failure(MultiPlc::step_into);
    check_station_failure(MultiPlc::step_parallel_into);
}

fn check_station_failure(
    advance: fn(&mut MultiPlc, &mut Step) -> Result<(), gx3sim_engine::multi::StationError>,
) {
    let mut relay: gx3sim_ir::TrialIr =
        serde_json::from_str(include_str!("fixtures/relay.json")).unwrap();
    relay.trial.scan_ms = 1.0;
    let fault = gx3sim_ir::read_ir(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fbd-divzero.json.gz"),
    )
    .unwrap();
    let mut route = route(LinkArea::Lw, "D", 0);
    route.receivers[0].station = 2;
    let mut plc = MultiPlc::new(vec![
        Engine::new(&relay).unwrap(),
        Engine::new(&fault).unwrap(),
        Engine::new(&relay).unwrap(),
    ])
    .unwrap()
    .with_networks(vec![network(1, 1, vec![route])])
    .unwrap();
    let mut step = Step::default();
    advance(&mut plc, &mut step).unwrap();
    assert_eq!((step.ends.len(), step.transfers.len()), (3, 1));
    let last_station_end = plc.end_digest(2).unwrap();
    let write = DeviceWrite {
        area: "D".into(),
        start: 40,
        values: vec![77],
        unit: AccessUnit::Word,
    };
    for station in 0..3 {
        assert_eq!(
            plc.io(station)
                .accept(std::slice::from_ref(&write))
                .unwrap(),
            1
        );
    }

    let error = advance(&mut plc, &mut step).unwrap_err();
    assert_eq!(error.station, 1);
    assert!(error.message.contains("division_by_zero"), "{error:?}");
    let [(station, end)] = step.ends.as_slice() else {
        panic!("only the first station should publish an END");
    };
    assert_eq!((*station, end.scan, end.applied_through), (0, 1, 1));
    assert_eq!(plc.end_digests(&step.ends), [plc.end_digest(0)]);
    assert!(step.transfers.is_empty());
    assert_eq!([0, 1, 2].map(|station| plc.scan_number(station)), [2, 1, 1]);
    let time = Duration::from_millis(1);
    assert_eq!(
        [0, 1, 2].map(|station| plc.station_end_time(station)),
        [Some(time), Some(Duration::ZERO), Some(Duration::ZERO)]
    );
    assert_eq!(plc.next_time(), Some(time));
    assert_eq!(plc.last_time(), None);
    assert!(plc.checkpoint().is_err());
    assert!(plc.io(1).accept(std::slice::from_ref(&write)).is_err());
    assert_eq!(plc.io(2).accept(&[write]).unwrap(), 2);
    assert_eq!(plc.end_digest(2).unwrap(), last_station_end);
}

#[test]
fn parallel_rejects_live_io_without_advancing_or_invalidating_a_checkpoint() {
    let mut pair = linked_pair();
    pair.step().unwrap();
    let before = pair.checkpoint().unwrap();
    let io = pair.io(1);
    let mut step = Step::default();
    let error = pair.step_parallel_into(&mut step).unwrap_err();
    assert_eq!(error.station, 1);
    assert!(step.ends.is_empty());
    assert_eq!(pair.checkpoint().unwrap(), before);
    drop(io);
    pair.step_parallel_into(&mut step).unwrap();
    assert_eq!(step.ends[0].0, 0);
}

#[test]
fn cyclic_refresh_uses_committed_senders_and_is_visible_at_next_receiver_scan() {
    let mut pair = linked_pair()
        .with_networks(vec![
            network(2, 250, vec![route(LinkArea::Lw, "D", 1)]),
            network(
                1,
                200,
                vec![route(LinkArea::Lb, "X", 0), route(LinkArea::Lw, "D", 0)],
            ),
        ])
        .unwrap();
    let send = pair.io(0);
    let receive = pair.io(1);
    let write = |area: &str, start, value, unit| DeviceWrite {
        area: area.into(),
        start,
        unit,
        values: vec![value],
    };
    let read = |area: &str, start, unit| {
        receive
            .read(&[DeviceRange {
                area: area.into(),
                start,
                points: 1,
                unit,
            }])
            .unwrap()[0][0]
    };
    let bit = AccessUnit::Bit;
    let word = AccessUnit::Word;
    send.accept(&[
        write("X", 0, 1, bit),
        write("D", 0, 321, word),
        write("D", 1, 9876, word),
    ])
    .unwrap();
    let zero = pair.step().unwrap();
    assert_eq!(
        zero.ends.iter().map(|(plc, _)| *plc).collect::<Vec<_>>(),
        [0, 1]
    );
    assert_eq!(
        zero.transfers
            .iter()
            .map(|t| (t.network, t.area, t.start, t.values[0]))
            .collect::<Vec<_>>(),
        [
            (1, LinkArea::Lb, 0x1100, 1),
            (1, LinkArea::Lw, 0x1100, 321),
            (2, LinkArea::Lw, 0x1100, 9876)
        ]
    );
    assert_eq!(read("X", 0, bit), 0);
    assert_eq!(read("D", 1, word), 0);

    let mut phases = Vec::new();
    while let Some(now) = pair
        .next_time()
        .filter(|t| *t <= Duration::from_millis(300))
    {
        let step = pair.step().unwrap();
        phases.push((now.as_millis(), step.ends.len(), step.transfers.len()));
        match now.as_millis() {
            100 => {
                send.accept(&[write("X", 0, 0, bit), write("D", 0, 654, word)])
                    .unwrap();
            }
            150 => {
                assert_eq!(read("Y", 0, bit), 1);
                assert_eq!(read("D", 10, word), 321);
                assert_eq!(read("D", 1, word), 9876);
            }
            200 => {
                assert_eq!(step.transfers[0].values, [0]);
                assert_eq!(step.transfers[1].values, [654]);
                assert_eq!(read("D", 0, word), 321);
                send.accept(&[write("D", 1, 42, word)]).unwrap();
            }
            250 => {
                assert_eq!(step.transfers[0].values, [9876]);
            }
            300 => {
                assert_eq!(read("Y", 0, bit), 0);
                assert_eq!(read("D", 10, word), 654);
                assert_eq!(read("D", 1, word), 9876);
            }
            _ => (),
        }
    }
    assert_eq!(
        phases,
        [
            (100, 1, 0),
            (150, 1, 0),
            (200, 1, 2),
            (250, 0, 1),
            (300, 2, 0)
        ]
    );
}

#[test]
fn rejects_overlapping_or_invalid_link_assignments() {
    let fail = |networks| linked_pair().with_networks(networks).err().unwrap();
    assert!(fail(vec![network(
        1,
        200,
        vec![route(LinkArea::Lw, "D", 0), route(LinkArea::Lw, "W", 0),]
    )])
    .contains("重複"));
    assert!(fail(vec![
        network(1, 200, vec![route(LinkArea::Lw, "D", 0)]),
        network(2, 200, vec![route(LinkArea::Lw, "D", 0)]),
    ])
    .contains("重複"));
    assert!(fail(vec![network(1, 200, vec![route(LinkArea::Lb, "D", 0)])]).contains("デバイス幅"));
    let mut unknown = route(LinkArea::Lw, "D", 0);
    unknown.receivers[0].station = 2;
    assert!(fail(vec![network(1, 200, vec![unknown])]).contains("未登録"));
    let mut fixed = route(LinkArea::Lb, "SM", 399);
    fixed.points = 3;
    assert!(fail(vec![network(1, 200, vec![fixed])]).contains("special_relay_write: SM400"));
}

#[test]
fn received_spans_cross_pages_and_are_reapplied_without_a_new_transfer() {
    let span = |area, cpu, start, points| {
        let mut span = route(area, cpu, start);
        span.points = points;
        span.receivers[0].start = start + 1;
        span
    };
    let mut pair = linked_pair()
        .with_networks(vec![network(
            1,
            500,
            vec![
                span(LinkArea::Lw, "D", 62, 4),
                span(LinkArea::Lb, "B", 62, 3),
            ],
        )])
        .unwrap();
    let word = AccessUnit::Word;
    let bit = AccessUnit::Bit;
    let send = pair.io(0);
    let receive = pair.io(1);
    let write = |area: &str, start, unit, values: &[u16]| DeviceWrite {
        area: area.into(),
        start,
        unit,
        values: values.to_vec(),
    };
    send.accept(&[
        write("D", 62, word, &[12, 0, 65535, 34]),
        write("B", 62, bit, &[0, 1, 0]),
    ])
    .unwrap();
    assert_eq!(pair.step().unwrap().transfers.len(), 2);

    let ranges = [
        DeviceRange {
            area: "D".into(),
            start: 63,
            points: 4,
            unit: word,
        },
        DeviceRange {
            area: "B".into(),
            start: 63,
            points: 3,
            unit: bit,
        },
    ];
    assert_eq!(
        receive.read(&ranges).unwrap(),
        [vec![0, 0, 0, 0], vec![0, 0, 0]]
    );
    receive
        .accept(&[write("D", 64, word, &[99]), write("B", 64, bit, &[0])])
        .unwrap();
    while pair.next_time().unwrap() <= Duration::from_millis(300) {
        let time = pair.next_time().unwrap().as_millis();
        assert!(pair.step().unwrap().transfers.is_empty());
        if time == 150 {
            assert_eq!(
                receive.read(&ranges).unwrap(),
                [vec![12, 99, 65535, 34], vec![0, 0, 0]]
            );
        }
    }
    assert_eq!(
        receive.read(&ranges).unwrap(),
        [vec![12, 0, 65535, 34], vec![0, 1, 0]]
    );
}

#[test]
fn checkpoint_preserves_pending_link_samples_cpu_ends_and_independent_clocks() {
    let document = |period| {
        let mut doc: gx3sim_ir::TrialIr =
            serde_json::from_str(include_str!("fixtures/relay.json")).unwrap();
        doc.trial.scan_ms = period;
        doc
    };
    let stations = [document(100.0), document(450.0), document(475.0)];
    let docs = stations.iter().collect::<Vec<_>>();
    let mut bit = route(LinkArea::Lb, "X", 0);
    bit.points = 2;
    bit.receivers.push(Endpoint {
        station: 2,
        area: "X".into(),
        start: 0,
    });
    let networks = [
        network(2, 250, vec![bit]),
        network(1, 350, vec![route(LinkArea::Lw, "D", 0)]),
    ];
    let mut original = MultiPlc::new(docs.iter().map(|doc| Engine::new(doc).unwrap()).collect())
        .unwrap()
        .with_networks(networks.to_vec())
        .unwrap();
    assert!(original.checkpoint().is_err());
    let mut resumed: Option<MultiPlc> = None;
    let range = |area: &str| DeviceRange {
        area: area.into(),
        unit: AccessUnit::Bit,
        start: 0,
        points: 1,
    };
    let mut tick = Step::default();
    for _ in 0..35 {
        let now = original.next_time().unwrap();
        original.step_parallel_into(&mut tick).unwrap();
        if let Some(copy) = &mut resumed {
            assert_eq!(copy.next_time(), Some(now));
            let observed = copy.step().unwrap();
            let ends = |step: &gx3sim_engine::multi::Step| {
                step.ends
                    .iter()
                    .map(|(station, end)| (*station, end.scan))
                    .collect::<Vec<_>>()
            };
            let sends = |step: &gx3sim_engine::multi::Step| {
                step.transfers
                    .iter()
                    .map(|t| (t.network, t.area, t.start, t.source, t.values.clone()))
                    .collect::<Vec<_>>()
            };
            assert_eq!(ends(&tick), ends(&observed));
            assert_eq!(sends(&tick), sends(&observed));
            for station in 0..docs.len() {
                assert_eq!(
                    copy.end_digest(station).unwrap(),
                    original.end_digest(station).unwrap()
                );
                assert_eq!(
                    copy.station_end_time(station),
                    original.station_end_time(station)
                );
                assert_eq!(copy.scan_number(station), original.scan_number(station));
            }
            // At 400 ms the sender cleared X0. Both slower receivers still
            // consume the sample of X0=1 taken at 250 ms and pulse Y0 once.
            if let 450 | 475 = now.as_millis() {
                let station = if now.as_millis() == 450 { 1 } else { 2 };
                assert_eq!(copy.io(0).read(&[range("X")]).unwrap(), [[0]]);
                assert_eq!(copy.io(station).read(&[range("Y")]).unwrap(), [[1]]);
            }
        }
        if let 250 | 400 = now.as_millis() {
            let bytes = original.checkpoint().unwrap();
            let restore = MultiPlc::from_checkpoint(&docs, &networks, &bytes).unwrap();
            assert_eq!(restore.last_time(), Some(now));
            assert_eq!(restore.next_time(), original.next_time());
            resumed = Some(restore);
            let mut wrong_routes = networks.clone();
            wrong_routes[0].routes[0].receivers[0].start = 10;
            assert!(MultiPlc::from_checkpoint(&docs, &wrong_routes, &bytes).is_err());
            assert!(MultiPlc::from_checkpoint(&docs[..2], &networks, &bytes).is_err());
            assert!(
                MultiPlc::from_checkpoint(&docs, &networks, &bytes[..bytes.len() - 1]).is_err()
            );
        }
    }
}

#[test]
fn outage_holds_last_transmission_and_resumes_from_first_new_end_after_restore() {
    use gx3sim_engine::multi::StationOutage;
    use gx3sim_ir::{Input, InputValue, TimedInput};

    let doc = |period| {
        let mut doc: gx3sim_ir::TrialIr =
            serde_json::from_str(include_str!("fixtures/relay.json")).unwrap();
        doc.trial.scan_ms = period;
        doc.trial.timed_inputs.clear();
        doc.trial.inputs.clear();
        doc
    };
    let input = |value| Input {
        operand: "D0".into(),
        type_code: "A16".into(),
        value: InputValue::Integer(value),
    };
    let mut sender = doc(100.0);
    sender.trial.inputs.push(input(13));
    sender.trial.timed_inputs.push(TimedInput {
        start_ms: 200.0,
        input: input(24),
    });
    let receiver = doc(150.0);
    let docs = [&sender, &receiver];
    let ms = Duration::from_millis;
    let mut reverse = route(LinkArea::Lw, "D", 1);
    reverse.start = 0x1200;
    reverse.source.station = 1;
    reverse.receivers[0].station = 0;
    let networks = [network(1, 70, vec![route(LinkArea::Lw, "D", 0), reverse])];
    let outage = StationOutage {
        station: 0,
        start: ms(110),
        end: ms(260),
    };
    let create = || {
        MultiPlc::new(docs.iter().map(|doc| Engine::new(doc).unwrap()).collect())
            .unwrap()
            .with_networks(networks.to_vec())
            .unwrap()
    };
    let mut overlapping = outage.clone();
    overlapping.start = ms(200);
    assert!(create()
        .with_outages(vec![outage.clone(), overlapping])
        .is_err());
    let mut plc = create().with_outages(vec![outage]).unwrap();
    let mut restored = None;
    let mut received = Vec::new();
    let mut sent = Vec::new();
    let read = DeviceRange {
        area: "D".into(),
        start: 0,
        points: 1,
        unit: AccessUnit::Word,
    };
    while let Some(now) = plc.next_time().filter(|&now| now <= ms(450)) {
        let mut step = Step::default();
        plc.step_parallel_into(&mut step).unwrap();
        let output = |step: &Step| {
            step.transfers
                .iter()
                .map(|transfer| (transfer.source, transfer.values.clone()))
                .collect::<Vec<_>>()
        };
        if let Some(copy) = &mut restored {
            let copy: &mut MultiPlc = copy;
            assert_eq!(copy.next_time(), Some(now));
            let other = copy.step().unwrap();
            assert_eq!(
                other
                    .ends
                    .iter()
                    .map(|(s, e)| (*s, e.scan))
                    .collect::<Vec<_>>(),
                step.ends
                    .iter()
                    .map(|(s, e)| (*s, e.scan))
                    .collect::<Vec<_>>()
            );
            assert_eq!(output(&other), output(&step));
            for station in 0..docs.len() {
                assert_eq!(
                    copy.station_end_time(station),
                    plc.station_end_time(station)
                );
                assert_eq!(copy.end_digest(station), plc.end_digest(station));
            }
        }
        if now == ms(210) {
            assert_eq!(plc.station_end_time(0), Some(ms(100)));
            assert_eq!(plc.scan_number(0), 2);
            let bytes = plc.checkpoint().unwrap();
            assert!(bytes.starts_with(b"GX3MULTI\x02"));
            restored = Some(MultiPlc::from_checkpoint(&docs, &networks, &bytes).unwrap());
        }
        if now == ms(280) {
            // The link has a due cycle after rejoin but before the CPU's fresh END.
            assert_eq!(output(&step), [(1, vec![0])]);
        }
        for transfer in &step.transfers {
            if transfer.source == 0 {
                sent.push((now.as_millis(), transfer.values[0]));
            }
        }
        if step.ends.iter().any(|(station, _)| *station == 1) {
            let word = plc.observe_end(1, std::slice::from_ref(&read)).unwrap();
            received.push((now.as_millis(), word[0].as_ref().unwrap()[0]));
        }
    }
    assert_eq!(sent, [(0, 13), (70, 13), (350, 24), (420, 24)]);
    assert_eq!(received, [(0, 0), (150, 13), (300, 13), (450, 24)]);
}

#[test]
fn one_station_loses_its_power_while_the_others_go_on() {
    use gx3sim_ir::{Input, InputValue, LatchRange};

    let doc = |period, latch: Option<(u32, u64)>| {
        let mut doc: gx3sim_ir::TrialIr = serde_json::from_str(include_str!("fixtures/relay.json")).unwrap();
        doc.trial.scan_ms = period;
        doc.trial.timed_inputs.clear();
        // SM213 reads the clock into SD210 to SD216 at every END.
        doc.trial.inputs = vec![Input {
            operand: "SM213".into(),
            type_code: "Abl".into(),
            value: InputValue::Bool(true),
        }];
        doc.latch_ranges =
            latch.map(|(start, end)| vec![LatchRange { area: "D".into(), start, end }]);
        doc
    };
    // D110 is latched, D111 is not. LW1100 carries D110 to the other station, LW1200 comes back to D1.
    let docs = [doc(100.0, Some((110, 111))), doc(150.0, None)];
    let ms = Duration::from_millis;
    let mut back = route(LinkArea::Lw, "D", 1);
    back.start = 0x1200;
    (back.source.station, back.receivers[0].station) = (1, 0);
    let networks = vec![network(1, 70, vec![route(LinkArea::Lw, "D", 110), back])];
    let create = || {
        MultiPlc::new(docs.iter().map(|doc| Engine::new(doc).unwrap()).collect())
            .unwrap()
            .with_networks(networks.clone())
            .unwrap()
    };
    let read = |plc: &MultiPlc, station, start| {
        let range = DeviceRange { area: "D".into(), start, points: 1, unit: AccessUnit::Word };
        plc.observe_end(station, &[range]).unwrap()[0].as_ref().unwrap()[0]
    };
    let seconds = |plc: &MultiPlc| {
        let range = DeviceRange { area: "SD".into(), start: 215, points: 1, unit: AccessUnit::Word };
        plc.observe_end(0, &[range]).unwrap()[0].as_ref().unwrap()[0]
    };
    let write = |start, value| DeviceWrite { area: "D".into(), start, values: vec![value], unit: AccessUnit::Word };

    let mut plc = create();
    assert!(plc.cycle_power(0, &docs[0], ms(0)).unwrap_err().contains("確定時刻"));
    plc.io(0).accept(&[write(110, 21), write(111, 22)]).unwrap();
    plc.io(1).accept(&[write(1, 33)]).unwrap();
    while plc.next_time().unwrap() <= ms(210) {
        plc.step().unwrap();
    }
    assert_eq!([read(&plc, 0, 110), read(&plc, 0, 111), read(&plc, 0, 1)], [21, 22, 33]);
    assert_eq!(plc.scan_number(0), 3);
    assert!(plc.cycle_power(1, &docs[1], ms(210)).unwrap_err().contains("ラッチ範囲"));
    assert!(plc.cycle_power(2, &docs[1], ms(210)).is_err());

    let old = plc.io(0);
    assert_eq!(plc.cycle_power(0, &docs[0], ms(2_410)), Ok(ms(2_500)));
    assert!(plc.cycle_power(0, &docs[0], ms(2_410)).unwrap_err().contains("途中"));
    assert!(old.accept(&[write(111, 1)]).is_err());
    assert!(plc.checkpoint().unwrap_err().contains("電源"));

    let (mut ends, mut sent, mut returned) = (Vec::new(), Vec::new(), Vec::new());
    while let Some(now) = plc.next_time().filter(|&now| now <= ms(2_700)) {
        let step = plc.step().unwrap();
        for (station, end) in &step.ends {
            if *station == 0 {
                ends.push((now.as_millis(), end.scan));
                returned.push([read(&plc, 0, 110), read(&plc, 0, 111), read(&plc, 0, 1)]);
                if end.scan == 0 {
                    // 2026-11-26 12:00:00 and 2.5 s, as on a PLC that never stopped.
                    assert_eq!(seconds(&plc), 2);
                }
            } else {
                // The value sent last stays while the sender is off.
                assert_eq!(read(&plc, 1, 110), 21, "{now:?}");
            }
        }
        sent.extend(step.transfers.iter().filter(|own| own.source == 0).map(|own| (now.as_millis(), own.values[0])));
    }
    assert_eq!(ends, [(2_500, 0), (2_600, 1), (2_700, 2)]);
    assert_eq!(sent, [(2_520, 21), (2_590, 21), (2_660, 21)]);
    // What the others sent arrives after the first scan, as at the start of a trial.
    assert_eq!(returned, [[21, 0, 0], [21, 0, 33], [21, 0, 33]]);
    assert_eq!(plc.scan_number(1), 19);

    // An outage of the same station must not overlap the pause; before or after it is fine.
    for (start, end, on, accepted) in [
        (150, 350, 210, false),
        (300, 350, 290, false),
        (350, 500, 290, true),
        (110, 210, 290, true),
    ] {
        let outage = gx3sim_engine::multi::StationOutage { station: 0, start: ms(start), end: ms(end) };
        let mut plc = create().with_outages(vec![outage]).unwrap();
        while plc.next_time().unwrap() <= ms(210) {
            plc.step().unwrap();
        }
        let result = plc.cycle_power(0, &docs[0], ms(on));
        assert_eq!(result.is_ok(), accepted, "{start}..{end}: {result:?}");
    }

    // Without a pause the next scan in its phase is the first one.
    assert_eq!(plc.cycle_power(0, &docs[0], plc.last_time().unwrap()), Ok(ms(2_800)));
}

#[test]
fn members_see_which_stations_are_off_the_link() {
    let mut doc: gx3sim_ir::TrialIr = serde_json::from_str(include_str!("fixtures/relay.json")).unwrap();
    doc.trial.scan_ms = 100.0;
    doc.trial.timed_inputs.clear();
    doc.latch_ranges = Some(Vec::new());
    let docs = [&doc, &doc, &doc];
    let ms = Duration::from_millis;
    let member = |station, number| Member {
        station,
        number,
        relays: ("SB".into(), 0),
        registers: ("SW".into(), 0),
    };
    let mut other = route(LinkArea::Lw, "D", 110);
    other.start = 0x1200;
    (other.source.station, other.receivers[0].station) = (2, 0);
    let mut net = network(7, 100, vec![route(LinkArea::Lw, "D", 110), other]);
    // The third station carries data but is no member, so nobody sees its state.
    net.members = vec![member(0, 1), member(1, 18)];
    let create = |net: Network| {
        MultiPlc::new(docs.iter().map(|doc| Engine::new(doc).unwrap()).collect())
            .unwrap()
            .with_networks(vec![net])
    };
    // SB47, SB49, SBA0, SBB0; SW40, SW42, SWA0, SWA1, SWB0, SWB1
    let status = |plc: &MultiPlc, station| {
        let one = |area: &str, start| {
            let unit = if area == "SB" { AccessUnit::Bit } else { AccessUnit::Word };
            let range = DeviceRange { area: area.into(), start, points: 1, unit };
            plc.observe_end(station, &[range]).unwrap()[0].as_ref().unwrap()[0]
        };
        (
            [0x47, 0x49, 0xa0, 0xb0].map(|start| one("SB", start)),
            [0x40, 0x42, 0xa0, 0xa1, 0xb0, 0xb1].map(|start| one("SW", start)),
        )
    };
    let until = |plc: &mut MultiPlc, end| {
        while plc.next_time().unwrap() <= ms(end) {
            plc.step().unwrap();
        }
    };
    let normal = |number| ([0; 4], [7, number, 0, 0, 0, 0]);
    let without_18 = ([0, 0, 1, 1], [7, 1, 0, 2, 0, 2]);

    let mut plc = create(net.clone()).unwrap();
    until(&mut plc, 0);
    assert_eq!(status(&plc, 0), ([0; 4], [0; 6]), "nothing is read in the first scan");
    until(&mut plc, 200);
    assert_eq!([status(&plc, 0), status(&plc, 1)], [normal(1), normal(18)]);
    assert_eq!(status(&plc, 2), ([0; 4], [0; 6]));

    assert!(plc.resume(1).unwrap_err().contains("止めた局"));
    plc.suspend(1).unwrap();
    assert!(plc.suspend(1).unwrap_err().contains("すでに"));
    assert!(plc.suspend(3).is_err());
    plc.suspend(2).unwrap();
    // The link sees it in the next cycle, the CPU in the scan after that.
    until(&mut plc, 300);
    assert_eq!(status(&plc, 0), normal(1));
    until(&mut plc, 400);
    assert_eq!(status(&plc, 0), without_18);
    assert_eq!((plc.scan_number(0), plc.scan_number(1)), (5, 3));

    // A saved state carries the stop and what is still to be refreshed.
    let saved = plc.checkpoint().unwrap();
    let mut changed = net.clone();
    changed.members[1].number = 19;
    assert!(MultiPlc::from_checkpoint(&docs, &[changed], &saved).is_err());
    let restored = MultiPlc::from_checkpoint(&docs, &[net.clone()], &saved).unwrap();
    for mut plc in [plc, restored] {
        until(&mut plc, 500);
        assert_eq!(status(&plc, 0), without_18);
        plc.resume(1).unwrap();
        plc.resume(2).unwrap();
        // The first scan still finds the own station off the link, and the others as they were.
        until(&mut plc, 600);
        assert_eq!((plc.scan_number(1), status(&plc, 1)), (4, ([1, 1, 0, 0], [7, 18, 0, 0, 0, 0])));
        assert_eq!(status(&plc, 0), without_18);
        until(&mut plc, 700);
        assert_eq!([status(&plc, 0), status(&plc, 1)], [normal(1), normal(18)]);

        // Stopped and let go at one boundary: nothing happens.
        plc.suspend(1).unwrap();
        plc.resume(1).unwrap();
        until(&mut plc, 900);
        assert_eq!((plc.scan_number(1), status(&plc, 0)), (7, normal(1)));

        // A station without power is off the link too, and starts again with nothing read.
        plc.cycle_power(1, &doc, ms(1_150)).unwrap();
        assert!(plc.suspend(1).unwrap_err().contains("電源"));
        until(&mut plc, 1_100);
        assert_eq!(status(&plc, 0), without_18);
        until(&mut plc, 1_200);
        assert_eq!(status(&plc, 1), ([0; 4], [0; 6]));
        until(&mut plc, 1_300);
        assert_eq!([status(&plc, 0), status(&plc, 1)], [normal(1), normal(18)]);
    }

    let refused = |change: fn(&mut Network), part: &str| {
        let mut net = net.clone();
        change(&mut net);
        let error = create(net).err().unwrap();
        assert!(error.contains(part), "{error}");
    };
    refused(|net| net.members[0].number = 0, "局番");
    refused(|net| net.members[0].number = 121, "局番");
    refused(|net| net.members[0].number = 18, "重複");
    refused(|net| net.members[0].station = 3, "未登録");
    refused(|net| net.members[0].station = 1, "重複");
    refused(|net| net.members[0].relays.0 = "W".into(), "ビット");
}

#[test]
fn the_link_status_shows_only_a_stop_that_a_link_cycle_met() {
    let mut doc: gx3sim_ir::TrialIr = serde_json::from_str(include_str!("fixtures/relay.json")).unwrap();
    doc.trial.scan_ms = 10.0;
    doc.trial.timed_inputs.clear();
    let ms = Duration::from_millis;
    let bits = [(1, 0xb0, 1), (16, 0xb0, 1 << 15), (17, 0xb1, 1), (120, 0xb7, 1 << 7)];
    for (number, register, bit) in bits {
        let mut net = network(1, 100, vec![route(LinkArea::Lw, "D", 110)]);
        // The first station has its module at SB200 and SW200.
        net.members = [(0, 2, 0x200), (1, number, 0)]
            .map(|(station, number, start)| Member {
                station,
                number,
                relays: ("SB".into(), start),
                registers: ("SW".into(), start),
            })
            .into();
        let mut plc = MultiPlc::new(vec![Engine::new(&doc).unwrap(), Engine::new(&doc).unwrap()])
            .unwrap()
            .with_networks(vec![net])
            .unwrap();
        let word = |plc: &MultiPlc, station, start| {
            let range = DeviceRange { area: "SW".into(), start, points: 1, unit: AccessUnit::Word };
            plc.observe_end(station, &[range]).unwrap()[0].as_ref().unwrap()[0]
        };
        let own = |plc: &MultiPlc| {
            let range = DeviceRange { area: "SB".into(), start: 0x49, points: 1, unit: AccessUnit::Bit };
            plc.observe_end(1, &[range]).unwrap()[0].as_ref().unwrap()[0]
        };
        // When the other station sees the fault, and when the station sees its own.
        let run = |plc: &mut MultiPlc, until| {
            let (mut other, mut mine) = (Vec::new(), Vec::new());
            while let Some(now) = plc.next_time().filter(|&now| now <= ms(until)) {
                for (station, _) in plc.step().unwrap().ends {
                    if station == 0 && word(plc, 0, 0x200 + register) != 0 {
                        assert_eq!(word(plc, 0, 0x200 + register), bit);
                        other.push(now.as_millis());
                    } else if station == 1 && own(plc) != 0 {
                        mine.push(now.as_millis());
                    }
                }
            }
            (other, mine)
        };
        assert_eq!(run(&mut plc, 20), (vec![], vec![]));
        plc.suspend(1).unwrap();
        assert_eq!(run(&mut plc, 40), (vec![], vec![]));
        plc.resume(1).unwrap();
        assert_eq!(run(&mut plc, 250), (vec![], vec![]), "between two link cycles");

        // The cycle at 300 ms meets this one, and the cycle at 400 ms finds the station back.
        plc.suspend(1).unwrap();
        assert_eq!(run(&mut plc, 320), (vec![310, 320], vec![]));
        plc.resume(1).unwrap();
        let ten = |from: u128| (from..=400).step_by(10).collect::<Vec<_>>();
        assert_eq!(run(&mut plc, 600), (ten(330), ten(330)));
    }
}

#[test]
fn a_running_stop_does_not_mix_with_a_planned_one() {
    let mut plc = linked_pair()
        .with_outages(vec![gx3sim_engine::multi::StationOutage {
            station: 0,
            start: Duration::from_secs(1),
            end: Duration::from_secs(2),
        }])
        .unwrap();
    assert!(plc.suspend(0).unwrap_err().contains("設定"));
    // Before the first scan the other one can be stopped from the start.
    plc.suspend(1).unwrap();
    while plc.next_time().unwrap() < Duration::from_secs(3) {
        assert!(plc.step().unwrap().ends.iter().all(|(station, _)| *station == 0));
    }
    assert!(plc.resume(0).is_err());
    plc.suspend(0).unwrap();
}
