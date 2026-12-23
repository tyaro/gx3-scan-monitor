//! Bounded, read-only observations of function calls during one synchronous scan.
use crate::memory::{Arg, Code, Memory, Scalar};
use gx3sim_ir::{fbd::FunctionFrame, LabelShapes};
use serde::Serialize;
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};

const MAX_CALLS: usize = 24;
const MAX_NESTED: usize = 96;
const MAX_EVENTS: usize = 256;
const MAX_EVENTS_PER_NESTED: usize = 512;
const MAX_NESTED_EVENTS: usize = MAX_NESTED * MAX_EVENTS;
pub(crate) const MAX_ROWS: usize = 64;

#[derive(Serialize)]
pub struct Trace {
    pub pou: String,
    pub calls: Vec<Call>,
    pub omitted_calls: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub nested: Vec<Call>,
    #[serde(skip)]
    nested_events: usize,
}

impl Trace {
    fn call_mut(&mut self, id: usize) -> Option<&mut Call> {
        if id < MAX_CALLS {
            self.calls.get_mut(id)
        } else {
            self.nested.get_mut(id - MAX_CALLS)
        }
    }

    fn event_limit(&self, id: usize) -> usize {
        if id < MAX_CALLS {
            MAX_EVENTS
        } else if self.nested_events < MAX_NESTED_EVENTS {
            MAX_EVENTS_PER_NESTED
        } else {
            0
        }
    }
}

#[derive(Serialize)]
pub struct Call {
    id: usize,
    pou: String,
    site: String,
    inputs: Vec<Reading>,
    exit: Vec<Reading>,
    caller_result: Option<Reading>,
    omitted_rows: usize,
    events: Vec<Event>,
    omitted_events: usize,
}

#[derive(Serialize)]
struct Event {
    source: Option<(i64, i64)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    circuit: Option<Circuit>,
    #[serde(flatten)]
    detail: EventDetail,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum EventDetail {
    Invocation {
        call: usize,
    },
    Write {
        before: Reading,
        after: Reading,
        #[serde(skip_serializing_if = "Option::is_none")]
        target: Option<String>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        reads: Vec<CircuitRead>,
        #[serde(skip_serializing_if = "Option::is_none")]
        transfer: Option<(String, String)>,
    },
    CircuitStep {
        rail: Option<bool>,
        status: &'static str,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        reads: Vec<CircuitRead>,
        #[serde(skip_serializing_if = "Option::is_none")]
        transfer: Option<(String, String)>,
    },
    Branch {
        control: &'static str,
        outcome: &'static str,
        arm: Option<usize>,
        value: Option<i64>,
    },
}

#[derive(Clone, Serialize)]
struct CircuitRead {
    target: Option<String>,
    reading: Reading,
}

#[derive(Default)]
struct CircuitData {
    reads: Vec<CircuitRead>,
    transfer: Option<(String, String)>,
}

#[derive(Clone, Serialize)]
#[serde(tag = "language")]
pub(crate) enum Circuit {
    #[serde(rename = "LD")]
    Ld {
        body: String,
        row: String,
        cell: String,
        operation: &'static str,
    },
    #[serde(rename = "FBD")]
    Fbd {
        sheet: usize,
        position: usize,
        operation: String,
    },
}

#[derive(Clone, Serialize)]
pub(crate) struct Reading {
    row: i64,
    code: Option<&'static str>,
    value: Option<Value>,
    reason: Option<String>,
}

impl Reading {
    pub(crate) fn new(row: i64, code: Option<Code>, result: Result<Scalar, String>) -> Self {
        let (value, reason) = match result {
            Ok(value) => {
                let value = match value {
                    Scalar::Bool(v) => json!(v),
                    Scalar::Int(v) => json!(v),
                    Scalar::Float(v) => json!(v.as_f64()),
                    Scalar::LongReal(v) => json!(v),
                };
                (Some(value), None)
            }
            Err(error) => (None, Some(error)),
        };
        Self {
            row,
            code: code.map(Code::name),
            value,
            reason,
        }
    }

    pub(crate) fn text(result: Result<Vec<u8>, String>) -> Self {
        Self::text_row(0, result)
    }

    pub(crate) fn text_row(row: i64, result: Result<Vec<u8>, String>) -> Self {
        match result {
            Ok(bytes) => {
                let preview = &bytes[..bytes.len().min(128)];
                let mut value = String::from_utf8(preview.to_vec())
                    .unwrap_or_else(|_| format!("16#{}", hex::encode_upper(preview)));
                if preview.len() < bytes.len() {
                    value.push('…');
                }
                Self {
                    row,
                    code: Some("Ass"),
                    value: Some(json!(value)),
                    reason: None,
                }
            }
            Err(error) => Self::new(row, Some(Code::Text), Err(error)),
        }
    }
}

thread_local! {
    static ACTIVE: RefCell<Option<Trace>> = const { RefCell::new(None) };
    static CALL: Cell<Option<usize>> = const { Cell::new(None) };
    static SOURCE: Cell<Option<(i64, i64)>> = const { Cell::new(None) };
    static CIRCUIT: RefCell<Option<Circuit>> = const { RefCell::new(None) };
    static CIRCUIT_DATA: RefCell<CircuitData> = RefCell::new(CircuitData::default());
    static WRITING: Cell<bool> = const { Cell::new(false) };
}

fn scoped<T: Copy, R>(slot: &Cell<T>, value: T, run: impl FnOnce() -> R) -> R {
    struct Restore<'a, T: Copy>(&'a Cell<T>, T);
    impl<T: Copy> Drop for Restore<'_, T> {
        fn drop(&mut self) {
            self.0.set(self.1);
        }
    }
    let _previous = Restore(slot, slot.replace(value));
    run()
}

pub(crate) fn with_call<T>(index: Option<usize>, run: impl FnOnce() -> T) -> T {
    CALL.with(|slot| {
        scoped(slot, index, || {
            let _previous = enter_circuit(None);
            run()
        })
    })
}

pub(crate) struct CircuitScope(Option<Circuit>, CircuitData);

impl Drop for CircuitScope {
    fn drop(&mut self) {
        CIRCUIT.with(|slot| slot.replace(self.0.take()));
        CIRCUIT_DATA.with(|slot| slot.replace(std::mem::take(&mut self.1)));
    }
}

pub(crate) fn enter_circuit(location: Option<Circuit>) -> CircuitScope {
    CircuitScope(
        CIRCUIT.with(|slot| slot.replace(location)),
        CIRCUIT_DATA.take(),
    )
}

pub(crate) fn tracing() -> bool {
    CALL.get().is_some()
}

pub(crate) fn requested() -> bool {
    ACTIVE.with_borrow(Option::is_some)
}

pub(crate) fn circuit_step(rail: Option<bool>, status: &'static str) {
    if let Some(index) = event_slot() {
        let CircuitData { reads, transfer } = CIRCUIT_DATA.take();
        event(
            index,
            EventDetail::CircuitStep {
                rail,
                status,
                reads,
                transfer,
            },
        );
    }
}

pub(crate) fn circuit_read(
    code: Code,
    target: impl FnOnce() -> Option<String>,
    value: impl FnOnce() -> Result<Scalar, String>,
) {
    if tracing() && CIRCUIT.with_borrow(Option::is_some) {
        CIRCUIT_DATA.with_borrow_mut(|data| {
            if data.reads.len() < 16 {
                data.reads.push(CircuitRead {
                    target: target(),
                    reading: Reading::new(0, Some(code), value()),
                });
            }
        });
    }
}

pub(crate) fn diagram_read(memory: &Memory, arg: &Arg) -> Result<Scalar, String> {
    let result = memory.read(arg);
    circuit_read(arg.code, || arg.trace_target(), || result.clone());
    result
}

pub(crate) fn circuit_transfer(endpoints: impl FnOnce() -> Option<(String, String)>) {
    if tracing() && CIRCUIT.with_borrow(Option::is_some) {
        CIRCUIT_DATA.with_borrow_mut(|data| data.transfer = endpoints());
    }
}

pub(crate) fn statement<T>(source: Option<(i64, i64)>, run: impl FnOnce() -> T) -> T {
    if CALL.get().is_none() {
        return run();
    }
    SOURCE.with(|slot| scoped(slot, source, run))
}

fn event_slot() -> Option<usize> {
    let index = CALL.get()?;
    ACTIVE.with_borrow_mut(|active| {
        let trace = active.as_mut()?;
        let limit = trace.event_limit(index);
        let call = trace.call_mut(index)?;
        if call.events.len() < limit {
            Some(index)
        } else {
            call.omitted_events += 1;
            None
        }
    })
}

fn event(index: usize, detail: EventDetail) {
    ACTIVE.with_borrow_mut(|active| {
        if let Some(trace) = active.as_mut() {
            let limit = trace.event_limit(index);
            let Some(call) = trace.call_mut(index) else {
                return;
            };
            if call.events.len() < limit {
                call.events.push(Event {
                    source: CIRCUIT
                        .with_borrow(|circuit| circuit.is_none())
                        .then(|| SOURCE.get())
                        .flatten(),
                    circuit: CIRCUIT.with_borrow(Clone::clone),
                    detail,
                });
                if index >= MAX_CALLS {
                    trace.nested_events += 1;
                }
            } else {
                call.omitted_events += 1;
            }
        }
    });
}

pub(crate) fn branch(
    control: &'static str,
    outcome: &'static str,
    arm: Option<usize>,
    value: Option<i64>,
) {
    if let Some(index) = event_slot() {
        event(
            index,
            EventDetail::Branch {
                control,
                outcome,
                arm,
                value,
            },
        );
    }
}

pub(crate) fn observe_write<T>(
    memory: &mut T,
    read: impl Fn(&mut T) -> Reading,
    write: impl FnOnce(&mut T) -> Result<(), String>,
) -> Result<(), String> {
    observe_label_write(memory, || None, read, write)
}

/// `observe_write` of a member or an element, which its row alone does not tell.
pub(crate) fn observe_label_write<T>(
    memory: &mut T,
    target: impl FnOnce() -> Option<String>,
    read: impl Fn(&mut T) -> Reading,
    write: impl FnOnce(&mut T) -> Result<(), String>,
) -> Result<(), String> {
    let Some(index) = event_slot() else {
        return write(memory);
    };
    let before = read(memory);
    write(memory)?;
    let after = read(memory);
    event(
        index,
        EventDetail::Write {
            before,
            after,
            target: target(),
            reads: Vec::new(),
            transfer: None,
        },
    );
    Ok(())
}

pub(crate) fn observe_circuit_write<T>(
    memory: &mut T,
    target: impl FnOnce() -> Option<String>,
    read: impl Fn(&mut T) -> Reading,
    write: impl FnOnce(&mut T) -> Result<(), String>,
) -> Result<(), String> {
    if !tracing() || WRITING.get() || CIRCUIT.with_borrow(Option::is_none) {
        return write(memory);
    }
    let Some(index) = event_slot() else {
        return write(memory);
    };
    let before = read(memory);
    WRITING.with(|slot| scoped(slot, true, || write(memory)))?;
    event(
        index,
        EventDetail::Write {
            before,
            after: read(memory),
            target: target(),
            reads: CIRCUIT_DATA.with_borrow(|data| data.reads.clone()),
            transfer: CIRCUIT_DATA.with_borrow(|data| data.transfer.clone()),
        },
    );
    Ok(())
}

/// The scan runs synchronously on its owner thread. Restore the previous slot
/// on every exit, including unwinding, so a trace cannot affect another scan.
pub(crate) fn capture<T>(pou: &str, run: impl FnOnce() -> T) -> (T, Trace) {
    struct Restore(Option<Trace>);
    impl Drop for Restore {
        fn drop(&mut self) {
            ACTIVE.with(|slot| slot.replace(self.0.take()));
        }
    }
    let previous = Restore(ACTIVE.with(|slot| {
        slot.replace(Some(Trace {
            pou: pou.into(),
            calls: Vec::new(),
            omitted_calls: 0,
            nested: Vec::new(),
            nested_events: 0,
        }))
    }));
    let result = run();
    let trace = ACTIVE.with(|slot| slot.take().expect("active scan trace"));
    drop(previous);
    (result, trace)
}

pub(crate) fn begin(pou: &str, site: &str) -> Option<usize> {
    let parent = CALL
        .get()
        .filter(|_| CIRCUIT.with_borrow(|c| matches!(c, Some(Circuit::Fbd { .. }))));
    let parent_slot = if parent.is_some() {
        Some(event_slot()?)
    } else {
        None
    };
    let index = ACTIVE.with_borrow_mut(|active| {
        let trace = active.as_mut()?;
        let (calls, base, limit) = if parent.is_some() {
            (&mut trace.nested, MAX_CALLS, MAX_NESTED)
        } else if trace.pou == pou {
            (&mut trace.calls, 0, MAX_CALLS)
        } else {
            return None;
        };
        if calls.len() == limit {
            if let Some(parent) = parent {
                trace.call_mut(parent)?.omitted_events += 1;
            } else {
                trace.omitted_calls += 1;
            }
            return None;
        }
        let index = base + calls.len();
        calls.push(Call {
            id: index,
            pou: pou.into(),
            site: site.into(),
            inputs: Vec::new(),
            exit: Vec::new(),
            caller_result: None,
            omitted_rows: 0,
            events: Vec::new(),
            omitted_events: 0,
        });
        Some(index)
    })?;
    if let Some(parent) = parent_slot {
        event(parent, EventDetail::Invocation { call: index });
    }
    Some(index)
}

pub(crate) fn inputs(index: usize, readings: Vec<Reading>) {
    ACTIVE.with_borrow_mut(|active| {
        if let Some(call) = active.as_mut().and_then(|trace| trace.call_mut(index)) {
            call.inputs = readings;
        }
    });
}

pub(crate) fn finish(
    index: usize,
    readings: Vec<Reading>,
    result: Option<Reading>,
    omitted: usize,
) {
    ACTIVE.with_borrow_mut(|active| {
        if let Some(call) = active.as_mut().and_then(|trace| trace.call_mut(index)) {
            call.exit = readings;
            call.caller_result = result;
            call.omitted_rows = omitted;
        }
    });
}

pub(crate) struct SharedSite {
    pou: String,
    site: String,
    rows: Vec<(i64, Code, Arg, bool)>,
    omitted: usize,
}

impl SharedSite {
    pub(crate) fn new(frame: &FunctionFrame, labels: &LabelShapes, site: String) -> Self {
        Self::prepare(
            &frame.pou_id,
            &frame.table,
            labels,
            &frame.writes,
            &frame.reads,
            &[],
            site,
        )
    }

    pub(crate) fn diagram(
        pou: &str,
        table: &str,
        labels: &LabelShapes,
        classes: &[(i64, String)],
    ) -> Self {
        Self::prepare(pou, table, labels, &[], &[], classes, String::new())
    }

    pub(crate) fn instance(
        key: &str,
        table: &str,
        instance: &str,
        labels: &LabelShapes,
        classes: &[(i64, String)],
    ) -> Self {
        let mut site = Self::diagram(key, table, labels, classes);
        site.rows.retain_mut(|(row, code, arg, _)| {
            let raw = format!("_lid/{table}/{row}");
            let Ok(bound) = crate::fb::bind_operand(&raw, table, instance)
                .and_then(|bound| Arg::for_ld(&bound, code.name(), false, labels))
            else {
                return false;
            };
            *arg = bound;
            true
        });
        site
    }

    fn prepare(
        pou: &str,
        table: &str,
        labels: &LabelShapes,
        writes: &[(i64, String)],
        reads: &[(i64, String)],
        classes: &[(i64, String)],
        site: String,
    ) -> Self {
        let prefix = format!("_lid/{table}/");
        let mut types = std::collections::BTreeMap::new();
        for (label, (kind, dimensions)) in labels.declarations.range(prefix.clone()..) {
            let Some(row) = label.strip_prefix(&prefix) else {
                break;
            };
            let code = match (kind, dimensions.is_empty()) {
                (Some(1), true) => "Abl",
                (Some(2), true) => "A16",
                (Some(3), true) => "A32",
                (Some(4), true) => "A16s",
                (Some(5), true) => "A32s",
                (Some(6), true) => "Ar32",
                (Some(7), true) => "Ar64",
                _ => continue,
            };
            if let Ok(row) = row.parse() {
                types.insert(row, (code, false));
            }
        }
        for (row, code) in reads {
            types.insert(*row, (code, false));
        }
        for (row, code) in writes {
            types.insert(*row, (code, true));
        }
        for (row, class) in classes {
            if matches!(class.as_str(), "VAR_INPUT" | "VAR_IN_OUT") {
                if let Some((_, input)) = types.get_mut(row) {
                    *input = true;
                }
            }
        }
        let mut rows: Vec<_> = types
            .into_iter()
            .filter_map(|(row, (code, input))| {
                let arg = Arg::parse(&format!("{prefix}{row}"), code, false).ok()?;
                Some((row, Code::parse(code).ok()?, arg, input))
            })
            .collect();
        rows.sort_by_key(|(row, _, _, input)| (!*input && *row != -1, *row));
        let omitted = rows.len().saturating_sub(MAX_ROWS);
        rows.truncate(MAX_ROWS);
        Self {
            pou: pou.into(),
            site,
            rows,
            omitted,
        }
    }

    pub(crate) fn run(
        &self,
        memory: &mut Memory,
        run: impl FnOnce(&mut Memory, Option<usize>) -> Result<(), String>,
    ) -> Result<(), String> {
        self.run_at(memory, &self.site, run)
    }

    pub(crate) fn run_at(
        &self,
        memory: &mut Memory,
        site: &str,
        run: impl FnOnce(&mut Memory, Option<usize>) -> Result<(), String>,
    ) -> Result<(), String> {
        let Some(index) = begin(&self.pou, site) else {
            return run(memory, None);
        };
        let snapshot = |memory: &Memory, inputs_only: bool| {
            self.rows
                .iter()
                .filter(|(_, _, _, input)| !inputs_only || *input)
                .map(|(row, code, arg, _)| Reading::new(*row, Some(*code), memory.read(arg)))
                .collect()
        };
        inputs(index, snapshot(memory, true));
        run(memory, Some(index))?;
        finish(index, snapshot(memory, false), None, self.omitted);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_fbd_invocations_link_to_distinct_child_records() {
        let (_, trace) = capture("root", || {
            with_call(begin("root", "sheet"), || {
                let _circuit = enter_circuit(Some(Circuit::Fbd {
                    sheet: 1,
                    position: 7,
                    operation: "FUNCALL".into(),
                }));
                for (operation, count) in [("first", 320), ("second", MAX_EVENTS_PER_NESTED + 3)] {
                    with_call(begin("child", "FBD · MIL 7"), || {
                        for _ in 0..count {
                            branch("IF", operation, None, None);
                        }
                    });
                }
                circuit_step(Some(true), "evaluated");
            });
        });
        assert_eq!(trace.calls.len(), 1);
        assert_eq!(trace.nested.len(), 2);
        assert_eq!(trace.nested[0].events.len(), 320);
        assert_eq!(trace.nested[0].omitted_events, 0);
        assert_eq!(trace.nested[1].events.len(), MAX_EVENTS_PER_NESTED);
        assert_eq!(trace.nested[1].omitted_events, 3);
        for (event, (child, outcome)) in trace.calls[0]
            .events
            .iter()
            .zip(trace.nested.iter().zip(["first", "second"]))
        {
            assert!(matches!(event.detail, EventDetail::Invocation { call } if call == child.id));
            assert!(matches!(
                event.circuit,
                Some(Circuit::Fbd { position: 7, .. })
            ));
            assert!(
                matches!(child.events[0].detail, EventDetail::Branch { outcome: value, .. } if value == outcome)
            );
            assert!(child.events[0].circuit.is_none());
        }
    }
}
