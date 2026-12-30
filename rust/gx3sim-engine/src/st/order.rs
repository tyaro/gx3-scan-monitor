//! The order of a statement with calls that change what the statement reads: a function that writes a device, or
//! that has outputs.
//!
//! The saved MIL gives the order. It calculates each operator and each call at its place and keeps the value in a
//! temporary. A device or a label that is an operand itself is read by the operation that uses it, so
//! `D100 + BUMP(1)` reads D100 after the call and `(D100 + 1) + BUMP(1)` before it (samples/st-function-forms.gx3).
use super::frame::StMemory;
use super::{Compiler, Expression, Result, StNode};
use crate::memory::TransferValue;
use std::cell::RefCell;
use std::sync::{Arc, Mutex};

/// The value that a step gives to the rest of its statement.
#[derive(Clone, Default)]
pub(crate) struct Slot(Arc<Mutex<Option<Value>>>);

#[derive(Clone)]
enum Value {
    Text(Vec<u8>),
    Transfer(TransferValue),
}

impl Slot {
    fn get(&self) -> Result<Value> {
        self.0.lock().map_err(|e| e.to_string())?.clone().ok_or_else(|| "ST temporary is read before it is written".into())
    }

    pub(crate) fn value(&self) -> Result<TransferValue> {
        match self.get()? {
            Value::Transfer(value) => Ok(value),
            Value::Text(_) => Err("type_mismatch: STRING as scalar".into()),
        }
    }

    pub(crate) fn text(&self) -> Result<Vec<u8>> {
        match self.get()? {
            Value::Text(bytes) => Ok(bytes),
            Value::Transfer(_) => Err("type_mismatch: expected byte string".into()),
        }
    }
}

pub(crate) struct Step {
    /// Where the saved operation starts to read its operands, and where it is done.
    place: (i64, i64),
    text: bool,
    value: Expression,
    slot: Slot,
}

pub(crate) fn run(steps: &[Step], mem: &mut impl StMemory) -> Result<()> {
    for step in steps {
        let value = if step.text {
            Value::Text(step.value.text(mem)?)
        } else {
            Value::Transfer(step.value.read_transfer(mem)?)
        };
        *step.slot.0.lock().map_err(|e| e.to_string())? = Some(value);
    }
    Ok(())
}

/// The steps of the statement or the condition that is being compiled, if it needs an order.
pub(super) type Slots = RefCell<Option<Order>>;

pub(super) struct Order {
    /// The whole right side of an assignment stays in the statement, which may need its destination.
    whole: Option<(i64, i64)>,
    whole_place: Option<(i64, i64)>,
    steps: Vec<Step>,
}

impl Compiler<'_> {
    pub(crate) fn ordering(&self) -> bool {
        self.order.borrow().is_some()
    }

    pub(super) fn begin_order(&mut self, whole: Option<&StNode>) {
        self.order = RefCell::new(Some(Order {
            whole: whole.map(|node| (node.start, node.end)),
            whole_place: None,
            steps: Vec::new(),
        }));
    }

    pub(super) fn end_order(&mut self) -> Result<Vec<Step>> {
        let Order { whole_place, mut steps, .. } = self.order.take().ok_or("ST order is not open")?;
        // An operand is compiled before what uses it, and joined conditions share a place.
        steps.sort_by_key(|step| step.place.1);
        let places = steps.iter().map(|step| step.place).chain(whole_place);
        let last = steps.last().map_or(0, |step| step.place.1);
        // The operands of a call are read from the start of its frame on.
        if whole_place.is_some_and(|(_, done)| done < last)
            || places.clone().any(|(start, done)| places.clone().any(|(_, other)| start < other && other < done))
        {
            return Err("unsupported order of ST calls".into());
        }
        Ok(steps)
    }

    /// Keep an operation for its place in the order, and give what reads its value.
    pub(crate) fn in_order(&self, node: &StNode, place: (i64, i64), code: &str, value: Expression) -> Result<Expression> {
        let mut order = self.order.borrow_mut();
        let order = order.as_mut().ok_or("ST order is not open")?;
        if order.whole == Some((node.start, node.end)) {
            order.whole_place = Some(place);
            return Ok(value);
        }
        let slot = Slot::default();
        order.steps.push(Step { place, text: code == "Ass", value, slot: slot.clone() });
        Ok(Expression::Slot(slot))
    }

    /// Whether the statement has a call, other than its own, that may change what the statement reads.
    pub(super) fn changes_operands(&self, node: &StNode, own_call: Option<&StNode>) -> Result<bool> {
        let own = own_call.map(|call| (call.start, call.end));
        for (span, call) in &self.calls {
            if Some(*span) == own || span.0 < node.start || node.end < span.1 {
                continue;
            }
            if call.arguments.iter().any(|argument| argument.direction == "output")
                || call.callee_origin == "project"
                    && (self.compiled_function(&call.callee_pou).is_some() || self.project_function(call)?.uses_devices)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether a function that this body calls uses devices.
    pub(super) fn calls_with_devices(&self) -> Result<bool> {
        for call in self.calls.values().filter(|call| call.callee_origin == "project") {
            if self.compiled_function(&call.callee_pou).is_some() || self.project_function(call)?.uses_devices {
                return Ok(true);
            }
        }
        Ok(false)
    }
}
