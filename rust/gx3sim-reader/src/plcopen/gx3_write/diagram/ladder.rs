use super::{
    call_operand, link, local, operand, port, read_call, DeclType, Groups, Operand, Pou, Sheet,
};
use crate::plcopen::Node;
use crate::{
    database::{Database, Value},
    Result,
};
use gx3sim_ir::plcopen::Type;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

const FIRST_RUNG: i64 = 500_000;
const END_RUNG: i64 = 1_000_000;
const RUNG_STRIDE: i64 = 1024;

pub(super) struct Rung {
    kind: i64,
    height: i64,
    data: String,
}

#[derive(Default)]
struct Symbols(Vec<String>);

impl Symbols {
    fn add(&mut self, value: impl Into<String>) -> &'static str {
        self.0.push(value.into());
        "#"
    }

    fn label(&mut self, table: u64, row: usize) -> &'static str {
        self.add(format!("_lid/{table}/{row}"))
    }

    fn value(&mut self, value: Operand<'_>, label: u64) -> String {
        match value {
            Operand::Label(row) => format!("l{{id={}}}", self.label(label, row)),
            Operand::Device(device) => format!(
                "d{{s={}:a={}:vt=nn}}",
                self.add(device.area),
                device.address
            ),
            Operand::Int(value) => format!("c{{s={}:v={value}:si=s}}", self.add("K_1")),
        }
    }

    fn encode(self, grid: &str) -> String {
        let sizes = self
            .0
            .iter()
            .map(|value| value.encode_utf16().count().to_string())
            .collect::<Vec<_>>();
        format!(
            "V1:{}:{}:{}:{grid}",
            self.0.len(),
            sizes.join(":"),
            self.0.join(":")
        )
    }
}

fn cell(
    (column, row): (usize, usize),
    role: &str,
    opcode: &str,
    types: &str,
    operands: &str,
) -> String {
    format!(
        "e{{s=ce{{op={role}{{op={opcode}:ct=a:as=[{types}]}}:args=[{operands}]}}:pos={column},{row}}}"
    )
}

pub(super) fn rung(
    group: &Groups<'_>,
    pou: &Pou,
    pous: &BTreeMap<String, Pou>,
    sheets: &BTreeMap<String, Sheet>,
) -> Result<Rung> {
    let label = sheets[&pou.name].label;
    let mut symbols = Symbols::default();
    let (kind, height, grid) = if group
        .block
        .is_some_and(|block| block.attrs.contains_key("instanceName"))
    {
        call(group, pou, pous, sheets, label, &mut symbols)?
    } else if let Some(rail) = group.rail {
        if let Some(coil) = group.coil {
            let (height, grid) = coil_circuit(group, pou, label, port(rail)?, coil, &mut symbols)?;
            (0, height, grid)
        } else {
            (0, 1, data_circuit(group, pou, label, rail, &mut symbols)?)
        }
    } else {
        call(group, pou, pous, sheets, label, &mut symbols)?
    };
    Ok(Rung {
        kind,
        height,
        data: symbols.encode(&grid),
    })
}

fn data_circuit(
    group: &Groups<'_>,
    pou: &Pou,
    label: u64,
    rail: &crate::plcopen::Node,
    symbols: &mut Symbols,
) -> Result<String> {
    let mut previous = port(rail)?;
    let mut cells = Vec::new();
    for contact in &group.contacts {
        if link(contact)? != previous {
            return Err("LDの接点は電源から直列に接続してください".into());
        }
        previous = port(contact)?;
        let opcode = symbols.add(if contact.flag("negated")? { "b" } else { "a" });
        let value = symbols.value(
            operand(pou, contact.attr("operand")?, Type::Bool, false)?,
            label,
        );
        cells.push(cell((cells.len(), 0), "ct", opcode, "as{vt=Abl}", &value));
    }
    let block = group.block.ok_or("ラングにコイルまたはMOVがありません")?;
    let inputs = block
        .required("InputVariables")?
        .elements("InputVariable")?;
    let (operation, pins, codes) = match block.attr("typeName")? {
        name if name.eq_ignore_ascii_case("MOV") => ("MOV", &["IN"][..], "as{vt=A16}:as{vt=A16}"),
        name if name.eq_ignore_ascii_case("ADD") => ("+", &["IN1", "IN2"][..], "as{vt=A16s}:as{vt=A16s}:as{vt=A16s}"),
        _ => return Err("LDはMOV・ADDに対応しています".into()),
    };
    let (en, inputs) = inputs.split_first().ok_or("LD命令にENがありません")?;
    let out = block.required("OutputVariables")?.required("OutputVariable")?;
    let sink = group.sink.ok_or("LD命令の出力先がありません")?;
    let output_pin = if operation == "MOV" { "OUT" } else { "ADD" };
    if block.attrs.contains_key("instanceName")
        || group.coil.is_some()
        || inputs.len() != pins.len()
        || en.attr("parameterName")? != "EN"
        || out.attr("parameterName")? != output_pin
        || link(en)? != previous
        || link(sink)? != port(out)?
    {
        return Err("LD命令の端子または結線が未対応です".into());
    }
    let opcode = symbols.add(operation);
    let mut operands = Vec::new();
    let mut used = BTreeSet::new();
    for (pin, expected) in inputs.iter().zip(pins) {
        let source = link(pin)?;
        if pin.attr("parameterName")? != *expected {
            return Err("LD命令の入力端子が一致しません".into());
        }
        let actual = group.sources.get(&source).ok_or("LD命令の結線元がありません")?;
        used.insert(source);
        operands.push(symbols.value(operand(pou, actual, Type::Int, false)?, label));
    }
    if used.len() != group.sources.len() {
        return Err("LD命令に未結線の入力があります".into());
    }
    operands.push(symbols.value(operand(pou, sink.attr("identifier")?, Type::Int, true)?, label));
    cells.push(cell((cells.len(), 0), "cl", opcode, codes, &operands.join(":")));
    Ok(format!(
        "cb{{fg=fg{{dim={}x1:es=[{}]}}}}",
        cells.len() + pins.len() + 1,
        cells.join(":")
    ))
}

fn links(node: &Node) -> Result<Vec<u64>> {
    node.required("ConnectionPointIn")?
        .elements("Connection")?
        .into_iter()
        .map(|node| node.number("refConnectionPointOutId"))
        .collect()
}

// Follow single incoming wires back to the rail or to the only allowed join.
fn series(
    mut inputs: Vec<u64>,
    rail: u64,
    contacts: &BTreeMap<u64, &Node>,
) -> Result<(Vec<u64>, Vec<u64>)> {
    let mut seen = BTreeSet::new();
    let mut path = Vec::new();
    while let [id] = inputs.as_slice() {
        if *id == rail {
            break;
        }
        if !seen.insert(*id) {
            return Err("LD接点の結線が循環しています".into());
        }
        let node = contacts
            .get(id)
            .ok_or_else(|| format!("LD結線元 {id} がありません"))?;
        path.push(*id);
        inputs = links(node)?;
    }
    path.reverse();
    Ok((path, inputs))
}

struct ContactGrid {
    width: usize,
    height: i64,
    cells: Vec<String>,
    vertical: String,
}

fn contact_grid(
    all_contacts: &[&Node],
    terminal: &Node,
    rail: u64,
    pou: &Pou,
    label: u64,
    symbols: &mut Symbols,
) -> Result<ContactGrid> {
    let mut contacts = BTreeMap::new();
    for &contact in all_contacts {
        let id = port(contact)?;
        if id == rail || contacts.insert(id, contact).is_some() {
            return Err(format!("LD出力結線ID {id} が重複しています"));
        }
    }
    let (suffix, roots) = series(links(terminal)?, rail, &contacts)?;
    let mut placed = Vec::new();
    let mut vertical = String::new();
    let (mut x, height) = match roots.as_slice() {
        [root] if *root == rail => (0, 1),
        [upper, lower] if upper != lower => {
            let (top, top_source) = series(vec![*upper], rail, &contacts)?;
            let (bottom, bottom_source) = series(vec![*lower], rail, &contacts)?;
            if top_source != [rail] || bottom_source != [rail] {
                return Err("LDの入れ子になった並列分岐は未対応です".into());
            }
            let fork = top.iter().zip(&bottom).take_while(|(a, b)| a == b).count();
            let width = (top.len() - fork).max(bottom.len() - fork);
            if top.len() == fork || bottom.len() == fork {
                return Err("LDの接点を持たない並列枝は未対応です".into());
            }
            placed.extend(
                top[..fork]
                    .iter()
                    .enumerate()
                    .map(|(x, &id)| ((x, 0), Some(id))),
            );
            for (row, branch) in [top, bottom].iter().enumerate() {
                placed.extend(
                    (0..width)
                        .map(|column| ((fork + column, row), branch.get(fork + column).copied())),
                );
            }
            let join = fork + width;
            vertical = format!(":vs=[v{{pos={fork},1}}:v{{pos={join},1}}]");
            (join, 2)
        }
        _ => return Err("LDは直列または合流点が1箇所の2枝並列に対応しています".into()),
    };
    placed.extend(suffix.into_iter().map(|id| {
        let site = (x, 0);
        x += 1;
        (site, Some(id))
    }));
    let used = placed.iter().filter_map(|(_, id)| *id).collect::<Vec<_>>();
    if used.len() != contacts.len() || used.iter().collect::<BTreeSet<_>>().len() != contacts.len()
    {
        return Err("LDに未接続または複数回使用された接点があります".into());
    }
    let mut cells = Vec::new();
    for ((column, row), id) in placed {
        if let Some(id) = id {
            let contact = contacts[&id];
            let opcode = symbols.add(if contact.flag("negated")? { "b" } else { "a" });
            let value = symbols.value(
                operand(pou, contact.attr("operand")?, Type::Bool, false)?,
                label,
            );
            cells.push(cell((column, row), "ct", opcode, "as{vt=Abl}", &value));
        } else {
            cells.push(format!("e{{s=-:pos={column},{row}}}"));
        }
    }
    Ok(ContactGrid {
        width: x,
        height,
        cells,
        vertical,
    })
}
fn coil_circuit(
    group: &Groups<'_>,
    pou: &Pou,
    label: u64,
    rail: u64,
    coil: &Node,
    symbols: &mut Symbols,
) -> Result<(i64, String)> {
    if group.block.is_some() || !group.sources.is_empty() || group.sink.is_some() {
        return Err("コイルの結線が未対応です".into());
    }
    let ContactGrid {
        width: x,
        height,
        mut cells,
        vertical,
    } = contact_grid(&group.contacts, coil, rail, pou, label, symbols)?;
    let opcode = symbols.add("c");
    let target = symbols.value(
        operand(pou, coil.attr("operand")?, Type::Bool, true)?,
        label,
    );
    cells.push(cell((x, 0), "cl", opcode, "as{vt=Abl}", &target));
    // The left power rail already connects parallel rows.
    let vertical = vertical.replace("v{pos=0,1}:", "");
    Ok((
        height,
        format!(
            "cb{{fg=fg{{dim={}x{height}:es=[{}]{vertical}}}}}",
            x + 1,
            cells.join(":")
        ),
    ))
}

fn call(
    group: &Groups<'_>,
    pou: &Pou,
    pous: &BTreeMap<String, Pou>,
    sheets: &BTreeMap<String, Sheet>,
    label: u64,
    symbols: &mut Symbols,
) -> Result<(i64, i64, String)> {
    let call = read_call(group, pou, pous)?;
    let name = call.name.to_ascii_uppercase();
    let callee = &pous[&name];
    let callee_label = sheets[&name].label;
    let dn = symbols.add(call.name);
    let (kind, header) = if let Some(instance) = call.instance {
        let (row, _) = local(pou, instance).ok_or("FBインスタンスがありません")?;
        let pin = symbols.label(label, row);
        (4, format!("fbcs{{fb=fb{{dn={dn}:in={pin}"))
    } else {
        (6, format!("funcs{{fun=fun{{dn={dn}"))
    };
    let instance_row = call
        .instance
        .and_then(|name| local(pou, name).map(|(row, _)| row));
    let bound = symbols.add("1");
    let mut inputs = Vec::new();
    let mut enable_height = 1;
    if let Some(enable) = call.enable {
        let rail = group.rail.ok_or("LDのENの左母線がありません")?;
        let mut contact_symbols = Symbols::default();
        let ContactGrid {
            width,
            height,
            cells,
            vertical,
        } = contact_grid(
            &group.contacts,
            enable,
            port(rail)?,
            pou,
            label,
            &mut contact_symbols,
        )?;
        if width > 5 {
            return Err("LDのENの結線は5列以下に収めてください".into());
        }
        let pin = symbols.add(format!("_lid/{callee_label}/-2"));
        let op = symbols.add("c");
        let instance = symbols.label(label, instance_row.ok_or("ENのFB実体がありません")?);
        let member = symbols.add(format!("_lid/{callee_label}/-2"));
        let coil = cell(
            (width, 0),
            "cl",
            op,
            "as{vt=Abl}",
            &format!("I{{b=l{{id={instance}}}:m=l{{id={member}}}}}"),
        );
        symbols.0.extend(contact_symbols.0);
        let cells = std::iter::once(coil).chain(cells).collect::<Vec<_>>();
        inputs.push(format!(
            "cbag{{l=l{{id={pin}}}:fg=fg{{dim=6x{height}:es=[{}]{vertical}}}}}",
            cells.join(":")
        ));
        enable_height = height;
    }
    inputs.extend(encode_ports(
        call.inputs
            .iter()
            .map(|&(pin, value)| (pin, value, false, false))
            .chain(
                call.inouts
                    .iter()
                    .map(|&(pin, value)| (pin, value, false, true)),
            ),
        callee,
        callee_label,
        instance_row,
        pou,
        label,
        symbols,
    )?);
    // GX Works3 LD emits the writeback only when the right port is assigned.
    let mut outputs = Vec::new();
    if call.enable.is_some() {
        let pin = symbols.add(format!("_lid/{callee_label}/-3"));
        let op = symbols.add("a");
        let instance = symbols.label(label, instance_row.ok_or("ENOのFB実体がありません")?);
        let member = symbols.add(format!("_lid/{callee_label}/-3"));
        let contact = cell(
            (0, 0),
            "ct",
            op,
            "as{vt=Abl}",
            &format!("I{{b=l{{id={instance}}}:m=l{{id={member}}}}}"),
        );
        outputs.push(format!(
            "cbag{{l=l{{id={pin}}}:fg=fg{{dim=6x1:es=[{contact}]}}}}"
        ));
    }
    outputs.extend(encode_ports(
        std::iter::once((call.formal_out, call.target, true, false)).chain(
            call.inouts
                .iter()
                .map(|&(pin, value)| (pin, value, true, true)),
        ),
        callee,
        callee_label,
        instance_row,
        pou,
        label,
        symbols,
    )?);
    let height = inputs.len().max(outputs.len()).max(1) as i64 + enable_height;
    Ok((
        kind,
        height,
        format!(
            "{header}:bd={bound}}}:dim=13x{height}:ig=[{}]:og=[{}]}}",
            inputs.join(":"),
            outputs.join(":")
        ),
    ))
}

fn encode_ports<'a>(
    ports: impl Iterator<Item = (&'a str, &'a str, bool, bool)>,
    callee: &Pou,
    callee_label: u64,
    instance_row: Option<usize>,
    caller: &Pou,
    caller_label: u64,
    symbols: &mut Symbols,
) -> Result<Vec<String>> {
    let mut ports = ports
        .map(|(formal, actual, output, inout)| {
            let Some((row, ty)) = local(callee, formal) else {
                return Err("FB/FUN端子のラベルまたは型がありません".into());
            };
            Ok((row, ty, actual, output, inout))
        })
        .collect::<Result<Vec<_>>>()?;
    ports.sort_by_key(|&(row, _, _, _, _)| row);
    ports
        .into_iter()
        .map(|(row, ty, actual, output, inout)| {
            let pin = symbols.label(callee_label, row);
            if *ty == DeclType::Scalar(Type::Bool) {
                let formal = |symbols: &mut Symbols| {
                    if let Some(instance_row) = instance_row {
                        let instance = symbols.label(caller_label, instance_row);
                        let member = symbols.label(callee_label, row);
                        format!("I{{b=l{{id={instance}}}:m=l{{id={member}}}}}")
                    } else {
                        format!("l{{id={}}}", symbols.label(callee_label, row))
                    }
                };
                let actual = call_operand(caller, actual, ty, output || inout)?;
                let cells = if output {
                    let op = symbols.add("a");
                    let source = formal(symbols);
                    let contact = cell((0, 0), "ct", op, "as{vt=Abl}", &source);
                    let op = symbols.add("c");
                    let target = symbols.value(actual, caller_label);
                    let coil = cell((1, 0), "cl", op, "as{vt=Abl}", &target);
                    format!("{contact}:{coil}")
                } else {
                    let op = symbols.add("c");
                    let target = formal(symbols);
                    let coil = cell((1, 0), "cl", op, "as{vt=Abl}", &target);
                    let op = symbols.add("a");
                    let source = symbols.value(actual, caller_label);
                    let contact = cell((0, 0), "ct", op, "as{vt=Abl}", &source);
                    format!("{coil}:{contact}")
                };
                return Ok(format!(
                    "cbag{{l=l{{id={pin}}}:fg=fg{{dim=6x1:es=[{cells}]}}}}"
                ));
            }
            let value = symbols.value(
                call_operand(caller, actual, ty, output || inout)?,
                caller_label,
            );
            Ok(format!("vag{{l=l{{id={pin}}}:v={value}}}"))
        })
        .collect()
}

pub(super) fn write(data: Vec<u8>, member: &str, rows: &[Rung]) -> Result<Vec<u8>> {
    let db = Database::editable_sheet(data, member, rows.iter().map(|row| row.data.len()).sum())?;
    if db
        .query("SELECT id FROM LadderBlocks WHERE pos >= 1000000")?
        .len()
        != 1
    {
        return Err("ラダーの終端行を一意に特定できません".into());
    }
    db.query("DELETE FROM LadderBlocks WHERE pos < 1000000")?;
    for (index, rung) in rows.iter().enumerate() {
        let pos = FIRST_RUNG + index as i64 * RUNG_STRIDE;
        if pos >= END_RUNG {
            return Err("本文生成のラング数上限を超えました".into());
        }
        let digest = hex::encode(Sha256::digest(
            format!("{member}/{pos}/{}", rung.data).as_bytes(),
        ));
        let guid = format!(
            "_guid/{}-{}-5{}-8{}-{}",
            &digest[..8],
            &digest[8..12],
            &digest[13..16],
            &digest[17..20],
            &digest[20..32]
        );
        db.query_params(
            "INSERT INTO LadderBlocks VALUES (?,?,?,?,?,0,0)",
            &[
                Value::Text(guid),
                Value::Integer(pos),
                Value::Integer(rung.kind),
                Value::Text(rung.data.clone()),
                Value::Integer(rung.height),
            ],
        )?;
    }
    db.edited_bytes()
}
