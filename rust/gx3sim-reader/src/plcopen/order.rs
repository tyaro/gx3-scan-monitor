//! When an operand is read, if a function called in the same expression writes what the operand reads.
//!
//! GX Works3 reads a variable or a device that is an operand itself where the operation is, which is after the
//! call, and keeps what is calculated before the call: `D100 + BUMP(1)` and `(D100 + 1) + BUMP(1)`. These were
//! compared with its CPU simulator (samples/st-function-forms.gx3). What was not compared is refused.
use super::{
    cells::{any_overlap, bit_rows, overlap, whole_rows, Rows},
    lower::{element_rows, place_rows},
    syntax::{Argument, Expr},
};
use gx3sim_ir::plcopen::{Binary, Element, Place, Step, Value};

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

/// Whether all that the steps change in a calculation are labels and devices alone, as in what was compared.
fn compared(source: &Expr, value: &Value, steps: &[Step]) -> bool {
    !changed(value, steps)
        || alone(source, value)
        || !logical(source)
            && matches!((source, value), (Expr::Binary(_, left, right), Value::Binary(_, own, other))
                if compared(left, own, steps) && compared(right, other, steps))
}

/// An operand of arithmetic or a comparison, or an input of a function, that the steps of a later call change.
pub(super) fn operand(source: &Expr, value: &Value, steps: &[Step]) -> Option<Read> {
    match (source, value) {
        _ if alone(source, value) => Some(Read::AfterCall),
        (Expr::Element(own), Value::Element(element)) if kept_element(element, &own.indexes, steps) => Some(Read::BeforeCall),
        (Expr::Binary(..), _) if compared(source, value, steps) => Some(Read::BeforeCall),
        _ => None,
    }
}

/// The left operand of a BOOL AND or OR. `right` has the call.
pub(super) fn condition(op: Binary, source: &Expr, value: &Value, right: &Expr, steps: &[Step]) -> Option<Read> {
    if alone(source, value) {
        return Some(Read::AfterCall);
    }
    let (left, other) = comparison(source).filter(|_| compared(source, value, steps))?;
    let right = match right {
        Expr::Not(inner) => inner,
        _ => right,
    };
    let args = match comparison(right)? {
        (Expr::Call(_, args), Expr::Number { .. }) => args,
        _ => return None,
    };
    let outputs = args.iter().any(|arg| matches!(arg, Argument::Output(..)));
    let plain = |side: &Expr| matches!(side, Expr::Number { .. }) || matches!(side, Expr::Name(name) if !name.contains(['[', '.']));
    match op {
        // A function with outputs is called at its place.
        _ if outputs => Some(Read::BeforeCall),
        // The call of one without goes before the whole condition.
        Binary::And if plain(left) && plain(other) => Some(Read::AfterCall),
        _ => None,
    }
}
