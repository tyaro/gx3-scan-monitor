use super::{
    call_operand, call_signature, check_modifiers, link, local, operand, port, DeclType, Node, Pou,
    Result, Type,
};
use std::collections::BTreeMap;
use std::fmt::Write;

const NS: &str = r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xsd="http://www.w3.org/2001/XMLSchema""#;
const CONNECTION_INFO: &str = r#"<addData><data name="connectionInformation" handleUnknown="preserve"><connectionInformation useAutoConnector="false" useUserConnector="false" invisible="false" wasExplicitFeedback="false" /></data></addData>"#;
const DOC_INFO: &str = r#"<addData><data name="docInformation" handleUnknown="preserve"><docInformation gridActive="true" showExecNumber="true"><version>2.1.18.0.1</version><multilineOptions maximumContactWidth="13" minimumContactWidth="13" maximumContactLines="1" contactEllipse="true" maximumInstanceNameWidth="-1" maximumInstanceNameLines="1" instanceNameEllipse="false" maximumVariableWidth="-1" variableEllipse="false" /></docInformation></data></addData>"#;
const VARIABLE_WIDTH: usize = 13;

#[derive(Clone, Copy)]
struct Wire {
    object: usize,
    output: Option<usize>,
}

#[derive(Clone)]
struct Block<'a> {
    name: &'a str,
    instance: Option<&'a str>,
    builtin: bool,
    inputs: Vec<(&'a str, Wire)>,
    inouts: Vec<(&'a str, Wire)>,
    outputs: Vec<&'a str>,
    output_types: Vec<Type>,
}

impl Block<'_> {
    fn regular_rows(&self) -> usize {
        self.inputs.len().max(self.outputs.len())
    }
}

enum Object<'a> {
    Source(&'a str, Type),
    Block(Block<'a>),
    Sink(&'a str, Wire, Type),
}

impl Object<'_> {
    fn inputs(&self) -> impl Iterator<Item = Wire> + '_ {
        let (pins, inouts, sink) = match self {
            Self::Source(..) => (&[][..], &[][..], None),
            Self::Block(block) => (block.inputs.as_slice(), block.inouts.as_slice(), None),
            Self::Sink(_, wire, _) => (&[][..], &[][..], Some(*wire)),
        };
        pins.iter().chain(inouts).map(|(_, wire)| *wire).chain(sink)
    }

    fn size(&self) -> (usize, usize) {
        match self {
            Self::Block(block) => (
                if block.builtin { 13 } else { 26 },
                4 * (block.regular_rows() + block.inouts.len()).max(1) + 4,
            ),
            _ => (VARIABLE_WIDTH, 4),
        }
    }
}

fn read_network<'a>(
    network: &'a Node,
    pou: &Pou,
    pous: &'a BTreeMap<String, Pou>,
) -> Result<Vec<Object<'a>>> {
    let mut objects = Vec::new();
    let mut source_types = BTreeMap::new();
    let mut ports = BTreeMap::new();
    for node in network.children.iter().filter(|node| !node.metadata()) {
        check_modifiers(node, false)?;
        let index = objects.len();
        let input = |pin: &Node| -> Result<Wire> {
            let id = link(pin)?;
            ports
                .get(&id)
                .copied()
                .ok_or_else(|| format!("FBDの結線元 {id} が未評価か、存在しません"))
        };
        let object = match (node.tag.as_str(), node.variant()) {
            ("FbdObject", "DataSource") => {
                let value = node.attr("identifier")?;
                insert_port(
                    &mut ports,
                    port(node)?,
                    Wire {
                        object: index,
                        output: None,
                    },
                )?;
                Object::Source(value, Type::Int)
            }
            ("FbdObject", "DataSink") => {
                let target = node.attr("identifier")?;
                let wire = input(node)?;
                let ty = wire_output_type(&objects, wire).unwrap_or_else(|| {
                    if operand(pou, target, Type::Bool, true).is_ok() {
                        Type::Bool
                    } else {
                        Type::Int
                    }
                });
                operand(pou, target, ty, true)?;
                if let Object::Source(value, _) = objects[wire.object] {
                    check_source(pou, &mut source_types, wire.object, value, ty)?;
                }
                Object::Sink(target, wire, ty)
            }
            ("FbdObject", "Block") => {
                let name = node.attr("typeName")?;
                let instance = node.attrs.get("instanceName").map(String::as_str);
                let signature = call_signature(pou, pous, name, instance, true)?;
                let inputs = node.required("InputVariables")?.elements("InputVariable")?;
                let outputs = node
                    .required("OutputVariables")?
                    .elements("OutputVariable")?;
                if signature.outputs.is_empty() {
                    return Err(format!("{name}: 出力端子がありません"));
                }
                let inputs = pin_order(name, &signature.inputs, &inputs)?
                    .into_iter()
                    .map(|pin| Ok((pin.attr("parameterName")?, input(pin)?)))
                    .collect::<Result<Vec<_>>>()?;
                let outputs = pin_order(name, &signature.outputs, &outputs)?;
                let callee = pous.get(&name.to_ascii_uppercase());
                let declaration = |pin: &str| {
                    callee.and_then(|callee| local(callee, pin).map(|(_, ty)| ty))
                };
                let pin_type = |pin: &str| match declaration(pin) {
                    _ if signature.builtin.is_some() && matches!(pin, "EN" | "ENO") => Type::Bool,
                    Some(DeclType::Scalar(ty)) => *ty,
                    _ => signature.builtin.unwrap_or(Type::Int),
                };
                let inouts = node.one("InOutVariables")?
                    .map(|group| group.elements("InOutVariable"))
                    .transpose()?
                    .unwrap_or_default();
                let inouts = pin_order(name, &signature.inouts, &inouts)?
                    .into_iter()
                    .map(|pin| {
                        check_modifiers(pin, false)?;
                        let formal = pin.attr("parameterName")?;
                        let wire = input(pin)?;
                        let Object::Source(value, _) = objects[wire.object] else {
                            return Err(format!("{name}/{formal}: IN_OUT端子には書込み可能なデータソースが必要です"));
                        };
                        let ty = declaration(formal).ok_or("IN_OUT端子の型がありません")?;
                        call_operand(pou, value, ty, true)?;
                        if let DeclType::Scalar(ty) = ty {
                            check_source(pou, &mut source_types, wire.object, value, *ty)?;
                        } else if pin.one("ConnectionPointOut")?.is_some() {
                            return Err(format!("{name}/{formal}: 配列のIN_OUTは左側に接続してください"));
                        }
                        Ok((formal, wire))
                    })
                    .collect::<Result<Vec<_>>>()?;
                for &(pin, wire) in &inputs {
                    let ty = pin_type(pin);
                    match objects[wire.object] {
                        Object::Source(value, _) => {
                            check_source(pou, &mut source_types, wire.object, value, ty)?;
                        }
                        _ if wire_output_type(&objects, wire) != Some(ty) => {
                            return Err(format!("{name}/{pin}: FBDの結線元と入力端子の型が一致しません"));
                        }
                        _ => {}
                    }
                }
                for (output, pin) in outputs.iter().enumerate() {
                    if let Some(point) = pin.one("ConnectionPointOut")? {
                        insert_port(
                            &mut ports,
                            point.number("connectionPointOutId")?,
                            Wire {
                                object: index,
                                output: Some(output),
                            },
                        )?;
                    }
                }
                Object::Block(Block {
                    name,
                    instance,
                    builtin: signature.builtin.is_some(),
                    inputs,
                    inouts,
                    outputs: outputs
                        .iter()
                        .map(|pin| pin.attr("parameterName"))
                        .collect::<Result<_>>()?,
                    output_types: signature.outputs.iter().map(|pin| pin_type(pin)).collect(),
                })
            }
            (_, kind) => return Err(format!("FBD本文生成で未対応の回路要素 {kind}")),
        };
        objects.push(object);
    }
    let mut used = vec![false; objects.len()];
    for wire in objects.iter().flat_map(Object::inputs) {
        used[wire.object] = true;
    }
    if !objects
        .iter()
        .any(|object| matches!(object, Object::Sink(..)))
        || objects
            .iter()
            .zip(used)
            .any(|(object, used)| matches!(object, Object::Source(..)) && !used)
    {
        return Err("FBDには出力先と、接続されたデータソースが必要です".into());
    }
    for (index, ty) in source_types {
        if let Object::Source(_, source_type) = &mut objects[index] {
            *source_type = ty;
        }
    }
    Ok(single_block_network(&objects).unwrap_or(objects))
}

fn wire_output_type(objects: &[Object<'_>], wire: Wire) -> Option<Type> {
    match &objects[wire.object] {
        Object::Block(block) => wire.output.map(|pin| block.output_types[pin]),
        _ => None,
    }
}

fn check_source(
    pou: &Pou,
    source_types: &mut BTreeMap<usize, Type>,
    index: usize,
    operand_name: &str,
    ty: Type,
) -> Result<()> {
    operand(pou, operand_name, ty, false)?;
    if source_types.insert(index, ty).is_some_and(|previous| previous != ty) {
        return Err(format!("{operand_name}: FBDの同一結線に異なる型の端子が接続されています"));
    }
    Ok(())
}

// Older worksheets place one source object per input in pin order.
fn single_block_network<'a>(objects: &[Object<'a>]) -> Option<Vec<Object<'a>>> {
    let [sources @ .., Object::Block(block), Object::Sink(target, output, target_ty)] = objects else {
        return None;
    };
    if block.outputs.len() != 1
        || output.object != sources.len()
        || sources
            .iter()
            .any(|object| !matches!(object, Object::Source(..)))
    {
        return None;
    }
    let mut block = block.clone();
    let mut ordered = Vec::with_capacity(block.inputs.len() + 2);
    for (_, wire) in block.inputs.iter_mut().chain(&mut block.inouts) {
        let Object::Source(value, ty) = sources.get(wire.object)? else {
            return None;
        };
        wire.object = ordered.len();
        ordered.push(Object::Source(value, *ty));
    }
    let output = Wire {
        object: ordered.len(),
        output: output.output,
    };
    ordered.push(Object::Block(block));
    ordered.push(Object::Sink(target, output, *target_ty));
    Some(ordered)
}

fn insert_port(ports: &mut BTreeMap<u64, Wire>, id: u64, wire: Wire) -> Result<()> {
    if ports.insert(id, wire).is_some() {
        return Err(format!("FBDの出力結線ID {id} が重複しています"));
    }
    Ok(())
}

fn pin_order<'a>(name: &str, formals: &[&str], pins: &[&'a Node]) -> Result<Vec<&'a Node>> {
    let mut by_name = BTreeMap::new();
    for pin in pins {
        let formal = pin.attr("parameterName")?;
        if by_name.insert(formal.to_ascii_uppercase(), *pin).is_some() {
            return Err(format!("{name}: FBDの端子 {formal} が重複しています"));
        }
    }
    if by_name.len() != formals.len() {
        return Err(format!("{name}: FBDの入出力端子数が宣言と一致しません"));
    }
    formals
        .iter()
        .map(|formal| {
            by_name
                .get(&formal.to_ascii_uppercase())
                .copied()
                .ok_or_else(|| format!("{name}: FBDに端子 {formal} がありません"))
        })
        .collect()
}

#[derive(Clone, Copy)]
struct Position {
    x: usize,
    y: usize,
    column: usize,
}

struct Layout {
    positions: Vec<Position>,
    next_top: usize,
    bypass_y: usize,
    stride: usize,
}

fn layout(objects: &[Object<'_>], top: usize) -> Layout {
    // Retain the on-disk layout of existing single-block worksheets.
    if let [sources @ .., Object::Block(block), Object::Sink(_, wire, _)] = objects {
        if block.outputs.len() == 1
            && wire.object == sources.len()
            && block.inputs.len() + block.inouts.len() == sources.len()
            && sources
                .iter()
                .all(|object| matches!(object, Object::Source(..)))
            && block
                .inputs
                .iter()
                .chain(&block.inouts)
                .enumerate()
                .all(|(index, (_, wire))| index == wire.object)
        {
            let (input_x, block_x) = if block.builtin { (6, 21) } else { (17, 32) };
            let (width, height) = objects[sources.len()].size();
            let mut positions = (0..sources.len())
                .map(|index| {
                    let row = if index < block.inputs.len() {
                        index
                    } else {
                        index - block.inputs.len() + block.regular_rows()
                    };
                    Position {
                        x: input_x,
                        y: top + 4 + row * 4,
                        column: 0,
                    }
                })
                .collect::<Vec<_>>();
            positions.push(Position {
                x: block_x,
                y: top,
                column: 1,
            });
            positions.push(Position {
                x: block_x + width + 2,
                y: top + 4,
                column: 2,
            });
            return Layout {
                positions,
                next_top: top + height + 8,
                bypass_y: 0,
                stride: 0,
            };
        }
    }

    let edges = objects
        .iter()
        .map(|object| object.inputs().count())
        .sum::<usize>();
    let stride = 26 + 2 * edges + 8;
    let mut positions: Vec<Position> = Vec::with_capacity(objects.len());
    let mut column_bottom = vec![top; objects.len()];
    for object in objects {
        let column = object
            .inputs()
            .map(|wire| positions[wire.object].column + 1)
            .max()
            .unwrap_or(0);
        let start = column_bottom[column];
        let y = match object {
            Object::Block(_) => start,
            _ => start + 4,
        };
        positions.push(Position {
            x: 6 + column * stride,
            y,
            column,
        });
        column_bottom[column] = y
            + object.size().1
            + if matches!(object, Object::Block(_)) {
                8
            } else {
                0
            };
    }
    let bypass_y = column_bottom.into_iter().max().unwrap_or(top) + 4;
    Layout {
        positions,
        next_top: bypass_y + 2 * edges + 8,
        bypass_y,
        stride,
    }
}

struct Worksheet {
    xml: String,
    order: usize,
    local_id: usize,
}

struct Routing<'a> {
    objects: &'a [Object<'a>],
    layout: &'a Layout,
    ids: Vec<usize>,
    edge: usize,
}

impl Routing<'_> {
    fn connection(&mut self, xml: &mut String, target: usize, y: usize, wire: Wire) {
        let from = self.layout.positions[wire.object];
        let to = self.layout.positions[target];
        let object = &self.objects[wire.object];
        let source_x = from.x + object.size().0;
        let (source_y, formal) = match (object, wire.output) {
            (Object::Block(block), Some(pin)) => (from.y + 6 + pin * 4, Some(block.outputs[pin])),
            _ => (from.y + 2, None),
        };
        let id = self.ids[wire.object];
        write!(xml, r#"<connection refLocalId="{id}""#).unwrap();
        if let Some(formal) = formal {
            write!(xml, r#" formalParameter="{formal}""#).unwrap();
        }
        xml.push('>');
        position(xml, to.x, y);
        if to.column > from.column + 1 {
            let source_lane = from.x + 28 + self.edge * 2;
            // The edge uses the same lane index in both gaps, so unrelated
            // vertical segments entering or leaving a gap cannot share a lane.
            let target_lane = to.x - self.layout.stride + 28 + self.edge * 2;
            let bypass = self.layout.bypass_y + self.edge * 2;
            position(xml, target_lane, y);
            position(xml, target_lane, bypass);
            position(xml, source_lane, bypass);
            position(xml, source_lane, source_y);
        } else if source_y != y {
            let lane = from.x + 28 + self.edge * 2;
            position(xml, lane, y);
            position(xml, lane, source_y);
        }
        position(xml, source_x, source_y);
        write!(xml, "{CONNECTION_INFO}</connection>").unwrap();
        self.edge += 1;
    }
}

fn device_type_suffix(name: &str, ty: Type) -> &'static str {
    match ty {
        Type::Dint if crate::device::parse(&name.to_ascii_uppercase()).is_some() => ":D",
        Type::Real if crate::device::parse(&name.to_ascii_uppercase()).is_some() => ":E",
        _ => "",
    }
}

fn position(xml: &mut String, x: usize, y: usize) {
    write!(xml, r#"<position x="{x}" y="{y}" />"#).unwrap();
}

impl Worksheet {
    fn network(&mut self, objects: &[Object<'_>], layout: &Layout) {
        let mut routing = Routing {
            objects,
            layout,
            ids: Vec::with_capacity(objects.len()),
            edge: 0,
        };
        for (index, object) in objects.iter().enumerate() {
            self.local_id += 1;
            self.order += 1;
            let id = self.local_id;
            routing.ids.push(id);
            let order = self.order;
            let Position { x, y, .. } = layout.positions[index];
            let (width, height) = object.size();
            let xml = &mut self.xml;
            match object {
                Object::Source(value, ty) => {
                    let suffix = device_type_suffix(value, *ty);
                    write!(xml, r#"<inVariable localId="{id}" height="{height}" width="{width}" executionOrderId="{order}">"#).unwrap();
                    position(xml, x, y);
                    write!(xml, "<expression>{value}{suffix}</expression></inVariable>").unwrap();
                }
                Object::Sink(target, wire, ty) => {
                    let suffix = device_type_suffix(target, *ty);
                    write!(xml, r#"<outVariable localId="{id}" height="{height}" width="{width}" executionOrderId="{order}">"#).unwrap();
                    position(xml, x, y);
                    xml.push_str("<connectionPointIn>");
                    routing.connection(xml, index, y + 2, *wire);
                    write!(
                        xml,
                        "</connectionPointIn><expression>{target}{suffix}</expression></outVariable>"
                    )
                    .unwrap();
                }
                Object::Block(block) => {
                    let name = block.name;
                    write!(xml, r#"<block localId="{id}" width="{width}" height="{height}" typeName="{name}""#).unwrap();
                    if let Some(instance) = block.instance {
                        write!(xml, r#" instanceName="{instance}""#).unwrap();
                    }
                    write!(xml, r#" executionOrderId="{order}">"#).unwrap();
                    position(xml, x, y);
                    xml.push_str("<inputVariables>");
                    for (pin, &(formal, wire)) in block.inputs.iter().enumerate() {
                        let relative_y = 6 + pin * 4;
                        write!(xml, r#"<variable formalParameter="{formal}"><connectionPointIn><relPosition x="0" y="{relative_y}" />"#).unwrap();
                        routing.connection(xml, index, y + relative_y, wire);
                        xml.push_str("</connectionPointIn></variable>");
                    }
                    xml.push_str("</inputVariables>");
                    if block.inouts.is_empty() {
                        xml.push_str("<inOutVariables />");
                    } else {
                        xml.push_str("<inOutVariables>");
                        for (pin, &(formal, wire)) in block.inouts.iter().enumerate() {
                            let relative_y = 6 + (block.regular_rows() + pin) * 4;
                            write!(xml, r#"<variable formalParameter="{formal}"><connectionPointIn><relPosition x="0" y="{relative_y}" />"#).unwrap();
                            routing.connection(xml, index, y + relative_y, wire);
                            write!(xml, r#"</connectionPointIn><connectionPointOut><relPosition x="{width}" y="{relative_y}" /></connectionPointOut></variable>"#).unwrap();
                        }
                        xml.push_str("</inOutVariables>");
                    }
                    xml.push_str("<outputVariables>");
                    for (pin, formal) in block.outputs.iter().enumerate() {
                        let hidden = if block.builtin && *formal != "ENO" {
                            r#" hidden="true""#
                        } else {
                            ""
                        };
                        let relative_y = 6 + pin * 4;
                        write!(xml, r#"<variable formalParameter="{formal}"{hidden}><connectionPointOut><relPosition x="{width}" y="{relative_y}" /></connectionPointOut></variable>"#).unwrap();
                    }
                    let editable = block.instance.is_some();
                    let extensible = block.builtin;
                    write!(xml, r#"</outputVariables><addData><data name="blockInformation" handleUnknown="preserve"><blockInformation canEditLabel="{editable}" extensible="{extensible}" /></data><data name="parameterInformations" handleUnknown="preserve"><parameterInformations>"#).unwrap();
                    for formal in block
                        .inputs
                        .iter()
                        .map(|(formal, _)| *formal)
                        .chain(block.inouts.iter().map(|(formal, _)| *formal))
                        .chain(block.outputs.iter().copied())
                    {
                        self.local_id += 1;
                        let id = self.local_id;
                        write!(xml, r#"<parameterInformation formalParameter="{formal}" localId="{id}" executionOrder="{order}" />"#).unwrap();
                    }
                    xml.push_str("</parameterInformations></data></addData></block>");
                }
            }
        }
    }
}

pub(super) fn worksheet(
    networks: &[&Node],
    pou: &Pou,
    pous: &BTreeMap<String, Pou>,
) -> Result<Vec<u8>> {
    let mut sheet = Worksheet {
        xml: format!(r#"<?xml version="1.0" encoding="utf-16"?><body {NS}><LD>"#),
        order: 0,
        local_id: 0,
    };
    let mut top = 8;
    for network in networks {
        let objects = read_network(network, pou, pous)?;
        let layout = layout(&objects, top);
        sheet.network(&objects, &layout);
        top = layout.next_top;
    }
    write!(sheet.xml, "</LD>{DOC_INFO}</body>").unwrap();
    Ok(sheet
        .xml
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect())
}
