mod fbd;
mod ladder;

use super::{Class, DeclType, Kind, Pou, Sheet};
use crate::plcopen::Node;
use crate::{
    archive::Archive,
    database::{Database, Value},
    device, Result,
};
use gx3sim_ir::plcopen::Type;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn replace_body(
    archive: &Archive,
    member: &str,
    source: &Node,
    pou: &Pou,
    pous: &BTreeMap<String, Pou>,
    sheets: &BTreeMap<String, Sheet>,
) -> Result<Vec<u8>> {
    let original = archive.read(member)?;
    match pou.language {
        "ST" => {
            let db = Database::open(original.clone(), member)?;
            let rows = db.query("SELECT id FROM StBlocks")?;
            let [row] = rows.as_slice() else {
                return Err("ST本文行を一意に特定できません".into());
            };
            let id = row[0].text().ok_or("ST本文行IDが不正です")?;
            let text = &source.required("ST")?.text;
            let body = if text.trim().is_empty() {
                ";".into()
            } else {
                text.replace("\r\n", "\n").replace('\n', "\r\n")
            };
            Database::update_template_st(original, member, id, &body)
        }
        "LD" => {
            let rows = rungs(source, pou, pous, sheets)?;
            ladder::write(original, member, &rows)
        }
        _ => {
            let networks = networks(source, "Network")?;
            let bytes = fbd::worksheet(&networks, pou, pous)?;
            let db = Database::editable_sheet(original, member, bytes.len())?;
            let rows = db.query_params(
                "UPDATE worksheet SET data=? RETURNING id",
                &[Value::Blob(bytes)],
            )?;
            if rows.len() != 1 {
                return Err("FBD本文行を一意に特定できません".into());
            }
            db.edited_bytes()
        }
    }
}

/// Draws a body without a project to write it into.
pub(super) fn check(
    source: &Node,
    pou: &Pou,
    pous: &BTreeMap<String, Pou>,
    sheets: &BTreeMap<String, Sheet>,
) -> Result<()> {
    match pou.language {
        "ST" => Ok(()),
        "LD" => rungs(source, pou, pous, sheets).map(|_| ()),
        _ => fbd::worksheet(&networks(source, "Network")?, pou, pous).map(|_| ()),
    }
}

fn rungs(
    source: &Node,
    pou: &Pou,
    pous: &BTreeMap<String, Pou>,
    sheets: &BTreeMap<String, Sheet>,
) -> Result<Vec<ladder::Rung>> {
    networks(source, "Rung")?
        .iter()
        .map(|network| ladder::rung(&Groups::read(network, true)?, pou, pous, sheets))
        .collect()
}

fn networks<'a>(source: &'a Node, name: &str) -> Result<Vec<&'a Node>> {
    let mut networks = BTreeMap::new();
    for network in source.elements(name)? {
        let order = network.number("evaluationOrder")?;
        if order == 0 || networks.insert(order, network).is_some() {
            return Err(format!("{name}: evaluationOrder が不正です"));
        }
    }
    Ok(networks.into_values().collect())
}

#[derive(Default)]
struct Groups<'a> {
    rail: Option<&'a Node>,
    contacts: Vec<&'a Node>,
    coil: Option<&'a Node>,
    block: Option<&'a Node>,
    sources: BTreeMap<u64, &'a str>,
    sink: Option<&'a Node>,
}

fn check_modifiers(node: &Node, ld_contact: bool) -> Result<()> {
    if (node.flag("negated")? && !ld_contact)
        || ["storage", "edge", "latch"].iter().any(|key| {
            node.attrs
                .get(*key)
                .is_some_and(|value| !matches!(value.as_str(), "false" | "0" | "none"))
        })
    {
        return Err(format!(
            "{}: 反転・エッジ・ラッチは本文生成で未対応です",
            node.variant()
        ));
    }
    for child in &node.children {
        check_modifiers(child, false)?;
    }
    Ok(())
}

impl<'a> Groups<'a> {
    fn read(network: &'a Node, ladder: bool) -> Result<Self> {
        let mut result = Self::default();
        for node in network.children.iter().filter(|node| !node.metadata()) {
            check_modifiers(
                node,
                ladder && node.tag == "LdObject" && node.variant() == "Contact",
            )?;
            let slot = match (node.tag.as_str(), node.variant()) {
                ("LdObject", "LeftPowerRail") if ladder => &mut result.rail,
                ("LdObject", "Contact") if ladder => {
                    result.contacts.push(node);
                    continue;
                }
                ("LdObject", "Coil") if ladder => &mut result.coil,
                ("FbdObject", "Block") => &mut result.block,
                ("FbdObject", "DataSink") => &mut result.sink,
                ("FbdObject", "DataSource") => {
                    if result
                        .sources
                        .insert(port(node)?, node.attr("identifier")?)
                        .is_some()
                    {
                        return Err("データソースの結線IDが重複しています".into());
                    }
                    continue;
                }
                (_, kind) => return Err(format!("本文生成で未対応の回路要素 {kind}")),
            };
            if slot.replace(node).is_some() {
                return Err(format!("1回路に複数の {} は未対応です", node.variant()));
            }
        }
        Ok(result)
    }
}

fn port(node: &Node) -> Result<u64> {
    node.required("ConnectionPointOut")?
        .number("connectionPointOutId")
}

fn link(node: &Node) -> Result<u64> {
    let point = node.required("ConnectionPointIn")?;
    point.elements("Connection")?;
    point
        .required("Connection")?
        .number("refConnectionPointOutId")
}

struct Call<'a> {
    name: &'a str,
    instance: Option<&'a str>,
    enable: Option<&'a Node>,
    inputs: Vec<(&'a str, &'a str)>,
    inouts: Vec<(&'a str, &'a str)>,
    formal_out: &'a str,
    target: &'a str,
}

fn read_call<'a>(g: &Groups<'a>, pou: &Pou, pous: &BTreeMap<String, Pou>) -> Result<Call<'a>> {
    if g.coil.is_some() || (g.rail.is_none() && !g.contacts.is_empty()) {
        return Err("ユーザーFB/FUNは単独のラングまたはネットワークに置いてください".into());
    }
    let block = g.block.ok_or("回路にブロックがありません")?;
    let name = block.attr("typeName")?;
    let instance = block.attrs.get("instanceName").map(String::as_str);
    let pins = block
        .required("InputVariables")?
        .elements("InputVariable")?;
    let (enable, pins) = match pins.as_slice() {
        [en, rest @ ..] if en.attr("parameterName")? == "EN" => (Some(*en), rest),
        _ => (None, pins.as_slice()),
    };
    if enable.is_some() != g.rail.is_some()
        || (enable.is_some() && (instance.is_none() || g.contacts.is_empty()))
    {
        return Err(format!(
            "{name}: LDのENには電源からの接点とFBインスタンスが必要です"
        ));
    }
    let out = block
        .required("OutputVariables")?
        .required("OutputVariable")?;
    block
        .required("OutputVariables")?
        .elements("OutputVariable")?;
    let formal_out = out.attr("parameterName")?;
    let Signature {
        inputs: expected,
        inouts: expected_inouts,
        outputs,
        ..
    } = call_signature(pou, pous, name, instance, false)?;
    let [output] = outputs.as_slice() else {
        return Err(format!("{name}: LDの出力ピンは1点必要です"));
    };
    if pins.len() != expected.len() || !formal_out.eq_ignore_ascii_case(output) {
        return Err(format!("{name}: 入出力端子が一致しません"));
    }
    let callee = &pous[&name.to_ascii_uppercase()];
    let mut used = BTreeSet::new();
    let mut inputs = Vec::new();
    for (pin, formal) in pins.into_iter().zip(expected) {
        let id = link(pin)?;
        let pin_name = pin.attr("parameterName")?;
        if !pin_name.eq_ignore_ascii_case(formal) {
            return Err(format!("{name}: 入力端子の名称・順序が一致しません"));
        }
        let value = *g
            .sources
            .get(&id)
            .ok_or("入力ピンのデータソースがありません")?;
        let Some((_, ty)) = local(callee, formal) else {
            return Err(format!("{name}: 端子 {formal} の型がありません"));
        };
        call_operand(pou, value, ty, false)?;
        inputs.push((pin_name, value));
        used.insert(id);
    }
    let pins = block
        .one("InOutVariables")?
        .map(|node| node.elements("InOutVariable"))
        .transpose()?
        .unwrap_or_default();
    if pins.len() != expected_inouts.len() {
        return Err(format!("{name}: LDのIN_OUT端子が一致しません"));
    }
    let mut inouts = Vec::new();
    for (pin, formal) in pins.into_iter().zip(expected_inouts) {
        let id = link(pin)?;
        let pin_name = pin.attr("parameterName")?;
        if !pin_name.eq_ignore_ascii_case(formal) || pin.one("ConnectionPointOut")?.is_some() {
            return Err(format!("{name}: LDのIN_OUTは左側の変数に接続してください"));
        }
        let value = *g
            .sources
            .get(&id)
            .ok_or("IN_OUTのデータソースがありません")?;
        inouts.push((pin_name, value));
        used.insert(id);
    }
    let sink = g.sink.ok_or("出力ピンのデータシンクがありません")?;
    if used.len() != g.sources.len() || link(sink)? != port(out)? {
        return Err("ブロックの結線が一致しません".into());
    }
    let target = sink.attr("identifier")?;
    let mut labels = BTreeSet::new();
    let mut words = BTreeSet::new();
    for (formal, actual) in inouts.iter().copied().chain([(formal_out, target)]) {
        let Some((_, ty)) = local(callee, formal) else {
            return Err(format!("{name}: 端子 {formal} の型がありません"));
        };
        let overlap = match call_operand(pou, actual, ty, true)? {
            Operand::Label(row) => !labels.insert(row),
            Operand::Device(device) => {
                let end = device
                    .address
                    .checked_add(u32::from(matches!(
                        ty,
                        DeclType::Scalar(Type::Dint | Type::Real)
                    )))
                    .ok_or_else(|| format!("{name}: LDの書込み先 {actual} が範囲外です"))?;
                (device.address..=end).any(|address| !words.insert((device.area, address)))
            }
            Operand::Int(_) => unreachable!("writable operand cannot be a constant"),
        };
        if overlap {
            return Err(format!("{name}: LDの書込み先 {actual} が重複しています"));
        }
    }
    Ok(Call {
        name,
        instance,
        enable,
        inputs,
        inouts,
        formal_out,
        target,
    })
}

struct Signature<'a> {
    builtin: Option<Type>,
    inputs: Vec<&'a str>,
    inouts: Vec<&'a str>,
    outputs: Vec<&'a str>,
}

fn call_signature<'a>(
    pou: &Pou,
    pous: &'a BTreeMap<String, Pou>,
    name: &'a str,
    instance: Option<&str>,
    fbd: bool,
) -> Result<Signature<'a>> {
    let builtin = if fbd && instance.is_none() {
        crate::plcopen::syntax::diagram_operator(&name.to_ascii_uppercase()).map(|(_, ty)| ty)
    } else {
        None
    };
    if fbd && instance.is_none() && name.eq_ignore_ascii_case("ADD_E") {
        return Ok(Signature {
            builtin: Some(Type::Int),
            inputs: vec!["EN", "IN1", "IN2"],
            inouts: vec![],
            outputs: vec!["ENO", "ADD_E"],
        });
    }
    if fbd && instance.is_none() && name.eq_ignore_ascii_case("NOT") {
        return Ok(Signature {
            builtin: Some(Type::Bool),
            inputs: vec!["IN"],
            inouts: vec![],
            outputs: vec!["NOT"],
        });
    }
    if builtin.is_some() {
        return Ok(Signature {
            builtin,
            inputs: vec!["IN1", "IN2"],
            inouts: vec![],
            outputs: vec![name],
        });
    }
    let (inputs, inouts, outputs) = {
        let callee = pous
            .get(&name.to_ascii_uppercase())
            .ok_or_else(|| format!("未対応のブロック {name}"))?;
        let mut expected = Vec::new();
        let mut inouts = Vec::new();
        let mut outputs = Vec::new();
        for decl in &callee.declarations {
            match decl.class {
                Class::Input if supported_pin(&decl.ty) => expected.push(decl.name.as_str()),
                Class::Output if supported_pin(&decl.ty) => outputs.push(decl.name.as_str()),
                Class::InOut
                    if callee.kind == Kind::Fb
                        && (supported_pin(&decl.ty)
                            || matches!(decl.ty, DeclType::Array { .. })) =>
                {
                    inouts.push(decl.name.as_str())
                }
                Class::Local | Class::Temp => {}
                _ => {
                    return Err(format!(
                        "{name}: 回路からの呼出しは戻り値なしで、LD・FBDの通常端子はBOOL・INT・DINT・REAL、FBのIN_OUTはBOOL・INT・DINT・REALまたは一次元配列に限ります"
                    ));
                }
            }
        }
        match (callee.kind, instance) {
            (Kind::Fb, Some(instance)) => {
                if !matches!(local(pou, instance), Some((_, DeclType::Fb(ty))) if ty.eq_ignore_ascii_case(name))
                {
                    return Err(format!("{instance}: FBインスタンスの型が一致しません"));
                }
            }
            (Kind::Function, None) => {}
            _ => return Err(format!("{name}: FB/FUNの呼出し形式が一致しません")),
        }
        (expected, inouts, outputs)
    };
    Ok(Signature {
        builtin,
        inputs,
        inouts,
        outputs,
    })
}

fn supported_pin(ty: &DeclType) -> bool {
    matches!(
        ty,
        DeclType::Scalar(Type::Bool | Type::Int | Type::Dint | Type::Real)
    )
}

fn local<'a>(pou: &'a Pou, name: &str) -> Option<(usize, &'a DeclType)> {
    pou.declarations
        .iter()
        .filter(|decl| decl.class != Class::Result)
        .enumerate()
        .find(|(_, decl)| decl.name.eq_ignore_ascii_case(name))
        .map(|(index, decl)| (index + 1, &decl.ty))
}

enum Operand<'a> {
    Label(usize),
    Device(device::Device<'a>),
    Int(i16),
}

fn call_operand<'a>(
    pou: &Pou,
    name: &'a str,
    ty: &DeclType,
    writable: bool,
) -> Result<Operand<'a>> {
    if let DeclType::Scalar(ty) = ty {
        return operand(pou, name, *ty, writable);
    }
    if matches!(ty, DeclType::Array { .. }) {
        if let Some((row, actual)) = local(pou, name) {
            if actual == ty {
                return Ok(Operand::Label(row));
            }
        }
    }
    Err(format!(
        "{name}: 端子と要素型・添字範囲が一致する配列ラベルが必要です"
    ))
}

fn operand<'a>(pou: &Pou, name: &'a str, ty: Type, writable: bool) -> Result<Operand<'a>> {
    if let Some((index, DeclType::Scalar(local_type))) = local(pou, name) {
        if *local_type == ty && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
            return Ok(Operand::Label(index));
        }
    } else if let Some(device) = device::parse(name) {
        if device.bit == (ty == Type::Bool) {
            return Ok(Operand::Device(device));
        }
    } else if ty == Type::Int && !writable {
        if let Ok(value) = name.parse() {
            return Ok(Operand::Int(value));
        }
    }
    Err(format!("未対応の {ty:?} オペランド {name}"))
}
