//! Compare an LD contact inside an FBD worksheet with its saved rail instructions.
use super::{
    source::{Block, Connection, Diagram, Variable},
    wiring::{actual, Call},
    Result,
};
use crate::{mil::MilEntry, symbols::Symbols};
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct Contact {
    order: u32,
    name: &'static str,
    pub expression: Option<String>,
    pub inputs: Vec<Connection>,
}
fn name(op: &str, condition: &str) -> Option<&'static str> {
    match (op, condition) {
        ("A", "a") => Some("\0CONTACT/NO"),
        ("B", "a") => Some("\0CONTACT/NC"),
        ("A", "p") => Some("\0CONTACT/RISING"),
        ("A", "f") => Some("\0CONTACT/FALLING"),
        _ => None,
    }
}
const JOIN: &str = "\0CONTACT/JOIN";
impl Contact {
    pub fn new(order: u32, attrs: &BTreeMap<String, String>) -> Result<Self> {
        if attrs.keys().any(|k| {
            !matches!(
                k.as_str(),
                "localId" | "width" | "height" | "executionOrderId" | "edge" | "negated"
            )
        }) {
            return Err("unsupported FBD contact attribute".into());
        }
        let (op, condition) = match (
            attrs.get("edge").map(String::as_str),
            attrs.get("negated").map(String::as_str),
        ) {
            (None, None) => ("A", "a"),
            (None, Some("true")) => ("B", "a"),
            (Some("rising"), None) => ("A", "p"),
            (Some("falling"), None) => ("A", "f"),
            _ => return Err("unsupported FBD contact mode".into()),
        };
        Ok(Self {
            order,
            name: name(op, condition).unwrap(),
            expression: None,
            inputs: Vec::new(),
        })
    }
}

fn block<const N: usize>(name: &str, order: u32, pins: [(&str, Connection); N]) -> Block {
    Block {
        name: name.into(),
        order,
        inputs: pins
            .into_iter()
            .map(|(k, c)| (k.to_owned(), Some(c)))
            .collect(),
        outputs: BTreeSet::from(["Q".to_owned()]),
        ..Default::default()
    }
}

pub(super) fn lower(
    d: &mut Diagram,
    contacts: BTreeMap<u32, Contact>,
    rails: BTreeMap<u32, Option<String>>,
) -> Result<()> {
    if contacts.is_empty() && rails.is_empty() {
        return Ok(());
    }
    let ids: BTreeSet<_> = contacts.keys().copied().collect();
    let mut next = d
        .variables
        .keys()
        .chain(d.blocks.keys())
        .chain(contacts.keys())
        .chain(rails.keys())
        .copied()
        .max()
        .unwrap_or(0);
    let mut fresh = || {
        next = next.checked_add(1).ok_or("FBD contact ID overflow")?;
        Ok::<_, String>(next)
    };
    let normalize = |c: &mut Connection| -> Result<()> {
        if ids.contains(&c.source) {
            if c.formal.is_some() {
                return Err("named port on contact output".into());
            }
            c.formal = Some("Q".into());
        } else if let Some(rail) = rails.get(&c.source) {
            if c.formal.is_none() || c.formal != *rail {
                return Err("incorrect FBD rail output".into());
            }
            c.formal = None;
        }
        Ok(())
    };
    for link in d
        .variables
        .values_mut()
        .filter_map(|v| v.reference.as_mut())
        .chain(
            d.blocks
                .values_mut()
                .flat_map(|b| b.inputs.values_mut().flatten()),
        )
    {
        normalize(link)?;
    }
    for (id, c) in contacts {
        let mut inputs = c.inputs;
        for l in &mut inputs {
            normalize(l)?;
        }
        let power = match inputs.as_slice() {
            [one] => one.clone(),
            [a, b] => {
                let join = fresh()?;
                d.blocks.insert(
                    join,
                    block(JOIN, c.order, [("IN1", a.clone()), ("IN2", b.clone())]),
                );
                Connection {
                    source: join,
                    formal: Some("Q".into()),
                }
            }
            _ => return Err(format!("unsupported contact fan-in at {id}")),
        };
        let variable = fresh()?;
        let expression = c
            .expression
            .filter(|v| !v.trim().is_empty())
            .ok_or("missing contact variable")?;
        d.variables.insert(
            variable,
            Variable {
                input: true,
                expression: Some(expression),
                ..Default::default()
            },
        );
        d.blocks.insert(
            id,
            block(
                c.name,
                c.order,
                [
                    ("POWER", power),
                    (
                        "VAR",
                        Connection {
                            source: variable,
                            formal: None,
                        },
                    ),
                ],
            ),
        );
    }
    for (id, pin) in rails {
        if pin.is_none() {
            return Err("missing power rail output".into());
        }
        d.variables.insert(
            id,
            Variable {
                input: true,
                expression: Some("TRUE".into()),
                ..Default::default()
            },
        );
    }
    Ok(())
}

fn bit<'a>(e: &'a MilEntry, logic: &str) -> Option<(&'a str, &'a str, &'a str, usize)> {
    match e {
        MilEntry::Instruction {
            position,
            kind,
            operation,
            logic_type,
            condition,
            operands,
            operand_types,
        } if kind == "lct"
            && logic_type == logic
            && operand_types.as_slice() == ["Abl"]
            && operands.len() == 1 =>
        {
            Some((operation, condition, &operands[0], *position))
        }
        _ => None,
    }
}

pub(super) struct Network {
    pub length: usize,
    pub calls: Vec<Call>,
    pub inverted_output: Option<(String, String)>,
}

/// Reconstruct only a complete rail network (load, contacts and one BOOL OUT).
pub(super) fn network(seq: &[MilEntry], symbols: &Symbols, scope: &str) -> Result<Option<Network>> {
    let Some((op, cond, input, _)) = seq.first().and_then(|e| bit(e, "l")) else {
        return Ok(None);
    };
    if (op, cond) != ("A", "a") || !seq.get(1).is_some_and(|e| bit(e, "a").is_some()) {
        return Ok(None);
    }
    let mut rail = actual(input, symbols, scope)?;
    let mut stack = Vec::new();
    let mut invert = false;
    let mut calls = Vec::new();
    for (i, e) in seq.iter().enumerate().skip(1) {
        let (position, name, inputs) = if let Some((op, cond, raw, p)) = bit(e, "a") {
            let Some(name) = name(op, cond) else {
                return Ok(None);
            };
            (
                p,
                name,
                vec![
                    ("POWER".into(), rail),
                    ("VAR".into(), actual(raw, symbols, scope)?),
                ],
            )
        } else if let Some(("A", "a", raw, _)) = bit(e, "l") {
            stack.push(rail);
            rail = actual(raw, symbols, scope)?;
            continue;
        } else if let MilEntry::Instruction {
            position,
            kind,
            operation,
            logic_type,
            condition,
            operands,
            operand_types,
        } = e
        {
            if operation == "INV"
                && kind == "sct"
                && operands.is_empty()
                && operand_types.is_empty()
                && logic_type.is_empty()
                && condition == "a"
                && stack.is_empty()
                && !invert
                && matches!(seq.get(i+1),Some(MilEntry::Instruction{operation,..}) if operation=="OUT")
            {
                invert = true;
                continue;
            }
            if kind == "cl"
                && operation == "OUT"
                && condition == "a"
                && logic_type.is_empty()
                && operand_types.as_slice() == ["Abl"]
                && operands.len() == 1
                && stack.is_empty()
            {
                let Some(call): Option<&mut Call> = calls.last_mut() else {
                    return Ok(None);
                };
                let dest = actual(&operands[0], symbols, scope)?;
                let inverted = if invert {
                    if !dest.starts_with("tl{id=_iid/") {
                        return Err("inverted contact requires a temporary".into());
                    }
                    Some((dest, call.outputs[0].1.clone()))
                } else {
                    call.outputs[0].1 = dest;
                    None
                };
                return Ok(Some(Network {
                    length: i + 1,
                    calls,
                    inverted_output: inverted,
                }));
            }
            if kind != "sct"
                || operation != "ORB"
                || !operands.is_empty()
                || !operand_types.is_empty()
                || condition != "a"
                || !logic_type.is_empty()
            {
                return Ok(None);
            }
            let Some(left) = stack.pop() else {
                return Ok(None);
            };
            (
                *position,
                JOIN,
                vec![("IN1".into(), left), ("IN2".into(), rail)],
            )
        } else {
            return Ok(None);
        };
        rail = format!("tl{{id=_iid/contact-{position}}}");
        calls.push(Call {
            name: name.into(),
            inputs,
            outputs: vec![("Q".into(), rail.clone())],
            ..Default::default()
        });
    }
    Ok(None)
}
