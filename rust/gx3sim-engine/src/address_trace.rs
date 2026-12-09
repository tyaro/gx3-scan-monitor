//! Opt-in collection of effective addresses during a single scan.
use serde::Serialize;
use std::cell::RefCell;

const LIMIT: usize = 4096;

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Access {
    Read,
    Write,
    Resolve,
}

#[derive(Serialize)]
pub struct Resolution {
    pub access: Access,
    pub kind: &'static str,
    pub operand: Option<String>,
    pub effective_address: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub mil_type: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index_register: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index_value: Option<i16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub word_bit: Option<u8>,
}

#[derive(Serialize)]
struct Event {
    scheduled_block: Option<(i64, i64)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scheduled_sheet: Option<gx3sim_ir::Key>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ld_row: Option<gx3sim_ir::Key>,
    #[serde(flatten)]
    resolution: Resolution,
}

#[derive(Default, Serialize)]
pub struct AddressTrace {
    events: Vec<Event>,
    omitted: usize,
    #[serde(skip)]
    scheduled_block: Option<(i64, i64)>,
    #[serde(skip)]
    scheduled_sheet: Option<gx3sim_ir::Key>,
    #[serde(skip)]
    ld_row: Option<gx3sim_ir::Key>,
}

impl AddressTrace {
    pub fn resolutions(&self) -> impl Iterator<Item = &Resolution> {
        self.events.iter().map(|event| &event.resolution)
    }

    pub fn omitted(&self) -> usize {
        self.omitted
    }
}

thread_local! {
    static ACTIVE: RefCell<Option<AddressTrace>> = const { RefCell::new(None) };
}

pub(crate) fn collect<T>(run: impl FnOnce() -> T) -> (T, AddressTrace) {
    struct Restore(Option<AddressTrace>);
    impl Drop for Restore {
        fn drop(&mut self) {
            ACTIVE.replace(self.0.take());
        }
    }
    let previous = Restore(ACTIVE.replace(Some(AddressTrace::default())));
    let result = run();
    let trace = ACTIVE.take().unwrap_or_default();
    drop(previous);
    (result, trace)
}

pub(crate) fn enter_block(block: (i64, i64), sheet: Option<&gx3sim_ir::Key>) {
    ACTIVE.with_borrow_mut(|active| {
        if let Some(trace) = active {
            trace.scheduled_block = Some(block);
            trace.scheduled_sheet = sheet.cloned();
        }
    });
}

pub(crate) struct LdRowScope(Option<gx3sim_ir::Key>);

impl Drop for LdRowScope {
    fn drop(&mut self) {
        ACTIVE.with_borrow_mut(|active| {
            if let Some(trace) = active {
                trace.ld_row = self.0.take();
            }
        });
    }
}

pub(crate) fn enter_ld_row(key: &gx3sim_ir::Key) -> Option<LdRowScope> {
    ACTIVE.with_borrow_mut(|active| {
        active
            .as_mut()
            .map(|trace| LdRowScope(trace.ld_row.replace(key.clone())))
    })
}

pub(crate) fn active() -> bool {
    ACTIVE.with_borrow(Option::is_some)
}

pub(crate) fn record(resolution: impl FnOnce() -> Resolution) {
    ACTIVE.with_borrow_mut(|active| {
        if let Some(trace) = active {
            if trace.events.len() < LIMIT {
                trace.events.push(Event {
                    scheduled_block: trace.scheduled_block,
                    scheduled_sheet: trace.scheduled_sheet.clone(),
                    ld_row: trace.ld_row.clone(),
                    resolution: resolution(),
                });
            } else {
                trace.omitted = trace.omitted.saturating_add(1);
            }
        }
    });
}
