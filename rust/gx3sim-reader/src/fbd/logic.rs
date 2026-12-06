//! Boolean and comparison boxes compiled directly as a load, contacts and OUT.
use super::{
    source::Diagram,
    wiring::{actual, Call},
    Result,
};
use crate::{mil::MilEntry, symbols::Symbols};
use gx3sim_ir::fbd::LogicPinRead;

pub(super) struct Boxed {
    pub length: usize,
    pub call: Call,
    pub inputs: Vec<LogicPinRead>,
    pub write: usize,
}

pub(super) fn boxed(
    entries: &[MilEntry],
    diagram: &Diagram,
    symbols: &Symbols,
    scope: &str,
) -> Result<Option<Boxed>> {
    let mut args: Vec<(String, String)> = Vec::new();
    let mut inputs: Vec<LogicPinRead> = Vec::new();
    let mut op = "";
    for (i, entry) in entries.iter().enumerate() {
        let MilEntry::Instruction {
            position,
            kind,
            operation,
            logic_type,
            condition,
            operands,
            operand_types,
            ..
        } = entry
        else {
            return Ok(None);
        };
        if condition != "a" {
            return Ok(None);
        }
        if i > 0
            && kind == "cl"
            && operation == "OUT"
            && logic_type.is_empty()
            && operand_types == &["Abl"]
            && operands.len() == 1
        {
            if op.is_empty() && args.len() == 1 && args[0].1.starts_with('\u{1}') {
                op = "NOT";
                args[0].0 = "IN".into();
                args[0].1.remove(0);
                inputs[0].pin = "IN".into();
            }
            if !diagram
                .blocks
                .values()
                .any(|b| b.name.eq_ignore_ascii_case(op) && b.inputs.len() == args.len())
            {
                return Ok(None);
            }
            return Ok(Some(Boxed {
                length: i + 1,
                call: Call {
                    name: op.into(),
                    inputs: args,
                    outputs: vec![(op.into(), actual(&operands[0], symbols, scope)?)],
                    ..Default::default()
                },
                inputs,
                write: *position,
            }));
        }
        if kind != "lct" || (i == 0 && logic_type != "l") {
            return Ok(None);
        }
        if i == 0
            && matches!(operation.as_str(), "EQ" | "NE" | "LE" | "LT" | "GE" | "GT")
            && operands.len() == 2
            && operand_types.len() == 2
            && operand_types[0] == operand_types[1]
        {
            op = operation;
            for (n, raw) in operands.iter().enumerate() {
                let pin = format!("IN{}", n + 1);
                args.push((pin.clone(), actual(raw, symbols, scope)?));
                inputs.push(LogicPinRead {
                    pin,
                    position: *position,
                    operand: n,
                    inverted: false,
                });
            }
            continue;
        }
        if operand_types != &["Abl"]
            || operands.len() != 1
            || !matches!(operation.as_str(), "A" | "B")
        {
            return Ok(None);
        }
        if i > 0 {
            let next = match logic_type.as_str() {
                "a" => "AND",
                "o" => "OR",
                _ => return Ok(None),
            };
            if !op.is_empty() && op != next {
                return Ok(None);
            }
            op = next;
        }
        let raw = actual(&operands[0], symbols, scope)?;
        let pin = format!("IN{}", i + 1);
        inputs.push(LogicPinRead {
            pin: pin.clone(),
            position: *position,
            operand: 0,
            inverted: operation == "B",
        });
        args.push((
            pin,
            if operation == "B" {
                format!("\u{1}{raw}")
            } else {
                raw
            },
        ));
    }
    Ok(None)
}
