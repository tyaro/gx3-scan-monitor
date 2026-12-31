//! When an operand is read, if a function called in the same expression writes what the operand reads.
//!
//! GX Works3 reads a variable or a device that is an operand itself where the operation is, which is after the
//! call, and keeps what is calculated before the call: `D100 + BUMP(1)` and `(D100 + 1) + BUMP(1)`. These were
//! compared with its CPU simulator (samples/st-function-forms.gx3 and samples/iec-call-order). What was not compared
//! is refused.
use super::{
    cells::{any_overlap, bit_rows, overlap, whole_rows, Rows},
    lower::{element_rows, place_rows},
    syntax::{Argument, Expr},
};
use crate::device;
use gx3sim_ir::plcopen::{Binary, Element, Place, Step, Type, Value};

/// How an operand is read when a call after it writes what it reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Read {
    BeforeCall,
    AfterCall,
}

pub(super) fn refused(name: &str) -> String {
    format!("{name}: 同じ式で呼び出す関数が書き換える値を、この形で読む順は GX Works3 と未比較です。呼出しの前に、値を変数に入れてください")
}

/// The area and the index register of the operand that `Lower::place` makes for `D0Z1`.
fn indexed(place: &Place) -> Option<(&str, i64)> {
    let (area, rest) = place.name.strip_prefix("M{b=d{s=")?.split_once(":a=")?;
    let (_, register) = rest.split_once(":vt=nn}:m=d{s=Zs:a=")?;
    Some((area, register.strip_suffix(":vt=nn}}")?.parse().ok()?))
}

/// An index register can move the device anywhere in its area.
fn place(place: &Place) -> Rows {
    indexed(place).map_or_else(|| place_rows(place), |(area, _)| (area.to_owned(), 0..i64::MAX))
}

/// A bit of a word alone, if the word is one place.
fn bit(word: &Value, bit: u8) -> Option<Rows> {
    let Value::Read(word) = word else { return None };
    let (table, rows) = place_rows(word);
    indexed(word).is_none().then(|| bit_rows(&table, rows.start / 16, bit))
}

fn reads(value: &Value, found: &mut Vec<Rows>) {
    match value {
        Value::Bool(_) | Value::Int(_) | Value::Word(_) | Value::Dint(_) | Value::Real(_) => {}
        Value::Read(own) => {
            found.push(place(own));
            found.extend(indexed(own).map(|(_, register)| whole_rows("Z", register, 1)));
        }
        Value::Element(element) => {
            found.push(element_rows(element));
            element.indexes.iter().for_each(|index| reads(&index.value, found));
        }
        Value::Bit(word, number) => match bit(word, *number) {
            Some(rows) => found.push(rows),
            None => reads(word, found),
        },
        Value::Not(value) | Value::Convert(_, value) => reads(value, found),
        Value::Binary(_, left, right) => {
            reads(left, found);
            reads(right, found);
        }
    }
}

fn writes(steps: &[Step], found: &mut Vec<Rows>) {
    for step in steps {
        match step {
            Step::Assign { target, .. } => found.push(place(target)),
            Step::AssignElement { target, .. } => found.push(element_rows(target)),
            Step::AssignBit { target, .. } => match target {
                Value::Bit(word, number) => found.push(bit(word, *number).unwrap_or_else(|| word_rows(word))),
                other => found.push(word_rows(other)),
            },
            Step::If { yes, no, .. } => {
                writes(yes, found);
                writes(no, found);
            }
            Step::For { control, body, .. } => {
                found.push(place(control));
                writes(body, found);
            }
            Step::Case { arms, otherwise, .. } => {
                arms.iter().for_each(|(_, body)| writes(body, found));
                writes(otherwise, found);
            }
            Step::ReadClock { words, .. } => found.extend(words.iter().map(place)),
            Step::Exit | Step::Interrupts { .. } => {}
        }
    }
}

fn word_rows(word: &Value) -> Rows {
    match word {
        Value::Element(element) => element_rows(element),
        Value::Read(own) => place(own),
        _ => (String::new(), 0..0),
    }
}

/// Whether the steps can write what the value reads.
pub(super) fn changed(value: &Value, steps: &[Step]) -> bool {
    let (mut read, mut written) = (Vec::new(), Vec::new());
    reads(value, &mut read);
    if read.is_empty() {
        return false;
    }
    writes(steps, &mut written);
    any_overlap(&read, &written)
}

/// A label or a device alone, and not a part of an array or a structure, a bit of a word or an indexed device.
fn alone(source: &Expr, value: &Value) -> bool {
    matches!((source, value), (Expr::Name(name), Value::Read(place))
        if !name.contains(['[', '.']) && !place.name.starts_with("M{"))
}

fn comparison(source: &Expr) -> Option<(&Expr, &Expr)> {
    use Binary::*;
    match source {
        Expr::Binary(Equal | NotEqual | Less | LessEqual | Greater | GreaterEqual, left, right) => Some((left, right)),
        _ => None,
    }
}

fn logical(source: &Expr) -> bool {
    matches!(source, Expr::Binary(Binary::And | Binary::Or | Binary::Xor, ..))
}

/// An element whose value stays, with calculated indexes only among what is written.
fn kept_element(element: &Element, sources: &[Expr], steps: &[Step]) -> bool {
    let (own, mut written) = (element_rows(element), Vec::new());
    writes(steps, &mut written);
    !written.iter().any(|rows| overlap(rows, &own))
        && element
            .indexes
            .iter()
            .zip(sources)
            .all(|(index, source)| matches!(source, Expr::Binary(..)) || !changed(&index.value, steps))
}

/// Whether all that the steps change in a calculation is of a form that was compared. `simple` is a call of a
/// function without outputs: with one that has them, only labels and devices alone were compared.
fn compared(source: &Expr, value: &Value, steps: &[Step], simple: bool) -> bool {
    if !changed(value, steps) || alone(source, value) {
        return true;
    }
    match (source, value) {
        (Expr::Binary(_, left, right), Value::Binary(_, own, other)) => {
            !logical(source) && compared(left, own, steps, simple) && compared(right, other, steps, simple)
        }
        (Expr::Negate(inner), Value::Binary(Binary::Subtract, _, own))
        | (Expr::Convert(_, _, inner), Value::Convert(_, own)) => {
            simple && own.ty() != Ok(Type::Bool) && compared(inner, own, steps, simple)
        }
        _ => simple && (fixed(source, value) || moving(source, value)),
    }
}

/// `LIST[1]`, `SPOT.PX` or `D90Z1`: one operand of the CPU.
fn fixed(source: &Expr, value: &Value) -> bool {
    matches!((source, value), (Expr::Name(name), Value::Read(place))
        if indexed(place).is_some() || name.contains(['[', '.']) && !place.name.starts_with("M{"))
}

/// `LIST[I]` or `LIST[I + 1]`.
fn moving(source: &Expr, value: &Value) -> bool {
    let (Expr::Element(source), Value::Element(element)) = (source, value) else { return false };
    let ([index], [own]) = (source.indexes.as_slice(), element.indexes.as_slice()) else { return false };
    !source.path.contains('.') && (alone(index, &own.value) || calculated(index))
}

fn calculated(source: &Expr) -> bool {
    matches!(source, Expr::Binary(..) | Expr::Negate(_) | Expr::Convert(..))
}

/// What GX Works3 calculates before the call for an operand that it reads after it: the index in `LIST[I + 1]`.
pub(super) fn early_index(source: &Expr) -> bool {
    matches!(source, Expr::Element(element) if element.indexes.iter().any(calculated))
}

/// Where an operand is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Site {
    Arithmetic,
    /// A comparison or an XOR.
    Comparison,
    FunctionInput,
    FbInput,
}

/// An operand of a calculation, or an input of a call, that the steps of a later call change. `later` has the call.
pub(super) fn operand<'e>(
    site: Site,
    source: &Expr,
    value: &Value,
    later: impl IntoIterator<Item = &'e Expr>,
    steps: &[Step],
) -> Option<Read> {
    let simple = !later.into_iter().any(has_outputs);
    if site == Site::FbInput {
        return match source {
            _ if !simple => None,
            _ if alone(source, value) || fixed(source, value) => Some(Read::AfterCall),
            _ if moving(source, value) && !early_index(source) => Some(Read::AfterCall),
            _ if calculated(source) && value.ty() != Ok(Type::Bool) && compared(source, value, steps, true) => {
                Some(Read::BeforeCall)
            }
            _ => None,
        };
    }
    match (source, value) {
        _ if alone(source, value) => Some(Read::AfterCall),
        (Expr::Element(own), Value::Element(element)) if kept_element(element, &own.indexes, steps) => Some(Read::BeforeCall),
        _ if simple && site == Site::Arithmetic && (fixed(source, value) || moving(source, value)) => Some(Read::AfterCall),
        _ if calculated(source) && compared(source, value, steps, simple && site != Site::Comparison) => Some(Read::BeforeCall),
        _ => None,
    }
}

/// Whether a call in the expression names a variable for an output.
fn has_outputs(source: &Expr) -> bool {
    match source {
        Expr::Call(_, args) => args.iter().any(|arg| match arg {
            Argument::Input(_, value) => has_outputs(value),
            Argument::Output(..) | Argument::InOut(..) => true,
        }),
        Expr::Element(element) => element.indexes.iter().any(has_outputs),
        Expr::Binary(_, left, right) => has_outputs(left) || has_outputs(right),
        Expr::Not(inner) | Expr::Negate(inner) | Expr::Convert(_, _, inner) => has_outputs(inner),
        _ => false,
    }
}

/// `BUMP(1)`, `BUMP(1) = 11` or `BUMP(1) + 1 = 12`. The first and the last were compared for functions without outputs.
fn condition_call(right: &Expr, simple: bool) -> bool {
    let right = match right {
        Expr::Not(inner) => inner,
        _ => right,
    };
    let call = |side: &Expr| match side {
        Expr::Call(..) => true,
        Expr::Binary(_, left, right) => simple && matches!((&**left, &**right), (Expr::Call(..), Expr::Number { .. })),
        _ => false,
    };
    match comparison(right) {
        Some((left, Expr::Number { .. })) => call(left),
        _ => simple && matches!(right, Expr::Call(..)),
    }
}

/// A contact of the condition: a BOOL alone, a bit of a device, or a comparison of what the CPU can read itself.
fn contact(source: &Expr, value: &Value) -> bool {
    let plain = |side: &Expr, own: &Value| matches!(side, Expr::Number { .. }) || alone(side, own) || fixed(side, own);
    match (source, value) {
        _ if alone(source, value) => true,
        (Expr::Name(name), Value::Bit(word, _)) => {
            matches!(&**word, Value::Read(word) if indexed(word).is_none())
                && name.split_once('.').is_some_and(|(word, _)| device::parse(word).is_some())
        }
        (_, Value::Binary(_, own, other)) => {
            comparison(source).is_some_and(|(left, right)| plain(left, own) && plain(right, other))
        }
        _ => false,
    }
}

/// Contacts that are all joined by `op`.
fn contacts(op: Binary, source: &Expr, value: &Value) -> bool {
    match (source, value) {
        (Expr::Binary(joined, left, right), Value::Binary(_, own, other)) if *joined == op => {
            contacts(op, left, own) && contacts(op, right, other)
        }
        _ => contact(source, value),
    }
}

/// The left operand of a BOOL AND or OR. `right` has the call.
pub(super) fn condition(op: Binary, source: &Expr, value: &Value, right: &Expr, steps: &[Step]) -> Option<Read> {
    if alone(source, value) {
        return Some(Read::AfterCall);
    }
    let simple = !has_outputs(right);
    if !condition_call(right, simple) {
        return None;
    }
    // A function with outputs is called at its place.
    if !simple {
        let kept = match (source, value) {
            (Expr::Not(inner), Value::Not(own)) => alone(inner, own),
            _ => comparison(source).is_some() && compared(source, value, steps, false),
        };
        return kept.then_some(Read::BeforeCall);
    }
    // The call of one without goes before the contacts of the condition, but not before what is calculated for them.
    match (source, value) {
        (Expr::Not(inner), Value::Not(own)) if contact(inner, own) => return Some(Read::AfterCall),
        _ if contacts(op, source, value) => return Some(Read::AfterCall),
        (Expr::Binary(Binary::Or, ..), _) if op == Binary::And => {
            return contacts(Binary::Or, source, value).then_some(Read::BeforeCall);
        }
        _ => {}
    }
    let ((left, right), Value::Binary(_, own, other)) = (comparison(source)?, value) else { return None };
    let early = |side: &Expr, own: &Value| {
        !changed(own, steps) || moving(side, own) || calculated(side) && compared(side, own, steps, true)
    };
    (early(left, own) && early(right, other)).then_some(Read::BeforeCall)
}
