//! Saved drawing geometry and direct connections in one FBD worksheet.
use crate::archive::Archive;
use crate::symbols::Symbols;
use crate::tree::{Reader, XmlEvent};
use crate::Result;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CStr;

type Point = [i32; 2];

#[derive(Serialize)]
struct Node {
    local_id: String,
    node_kind: String,
    type_name: String,
    instance_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    callee_pou: Option<String>,
    execution_order: String,
    position: Option<Point>,
    size: Option<Point>,
    expression: String,
    device: Option<String>,
    pins: Vec<Pin>,
}

#[derive(Serialize)]
struct Pin {
    name: String,
    direction: &'static str,
    position: Option<Point>,
    data_type: Option<String>,
}

#[derive(Serialize)]
struct Wire {
    source_id: String,
    source_formal: String,
    target_id: String,
    target_formal: String,
    target_group: String,
    negated: bool,
    points: Vec<Point>,
    source_resolved: bool,
}

fn pair(reader: &Reader<'_>, first: &CStr, second: &CStr) -> Result<Option<Point>> {
    let number =
        |attr| -> Result<Option<i32>> { Ok(reader.attribute(attr)?.and_then(|s| s.parse().ok())) };
    Ok(number(first)?.zip(number(second)?).map(|(x, y)| [x, y]))
}

fn watch(raw: &str) -> Option<String> {
    let upper = raw.trim().to_ascii_uppercase();
    let (address, suffix) = upper.split_once(':').unwrap_or((&upper, ""));
    let device = crate::device::parse(address)?;
    match (device.bit, suffix) {
        (true, "") | (false, "" | "U") => Some(device.name()),
        (false, "E") => Some(format!("{}:E", device.name())),
        _ => None,
    }
}

/// Shared label declarations for reading multiple drawings from a standard save.
pub struct FbdLayoutReader<'a> {
    archive: &'a Archive,
    symbols: Symbols,
}

impl<'a> FbdLayoutReader<'a> {
    pub fn new(archive: &'a Archive) -> Result<Self> {
        Ok(Self {
            archive,
            symbols: Symbols::open(archive)?,
        })
    }

    /// Read a scheduled worksheet using its archive member path and saved worksheet ID.
    pub fn sheet(&self, body_member: &str, row_id: &str) -> Result<Value> {
        layout(
            &crate::fbd_sheet_xml(self.archive, body_member, row_id)?,
            &self.symbols,
        )
    }

    /// Resolve the static label paths shown in a function drawing to interpreter
    /// operands. Duplicate or out-of-scope declarations do not establish a match.
    pub fn function_sheet(&self, body_member: &str, row_id: &str, scope: &str) -> Result<Value> {
        let mut drawing = self.sheet(body_member, row_id)?;
        let mut aliases = BTreeMap::new();
        for node in drawing["nodes"].as_array().into_iter().flatten() {
            let Some(expression) = node["expression"].as_str().filter(|name| !name.is_empty())
            else {
                continue;
            };
            if let Some(operand) = self.static_label_operand(expression, scope) {
                aliases.insert(operand, expression.to_owned());
            }
        }
        drawing["trace_aliases"] = json!(aliases);
        Ok(drawing)
    }

    fn static_label_operand(&self, expression: &str, scope: &str) -> Option<String> {
        let mut components = expression.trim().split('.').peekable();
        let base = components.next()?;
        let unique = |name: &str, table: &dyn Fn(&str) -> bool| {
            let mut declarations = self.symbols.declarations().filter(|(_, label)| {
                !label.array && label.name.eq_ignore_ascii_case(name) && table(&label.table)
            });
            let found = declarations.next()?;
            declarations.next().is_none().then_some(found)
        };
        let (id, mut declaration) =
            unique(base, &|table| table == scope || self.symbols.global(table))?;
        let mut operand = if components.peek().is_some() {
            format!("l{{id={id}}}")
        } else {
            id.to_owned()
        };
        for member in components {
            let table = declaration.target_table.as_deref()?;
            let (member_id, next) = unique(member, &|owner| owner == table)?;
            operand = format!("I{{b={operand}:m=pl{{id={member_id}}}}}");
            declaration = next;
        }
        Some(operand)
    }
}

fn layout(xml: &[u8], symbols: &Symbols) -> Result<Value> {
    let mut reader = Reader::new(xml, Some(c"UTF-16LE"), "FBD 図面")?;
    let mut path = Vec::<String>::new();
    let mut nodes = Vec::<Node>::new();
    let mut wires = Vec::<Wire>::new();
    let mut diagnostics = Vec::new();
    let mut owner = None;
    let mut formal = String::new();
    let mut negated = false;
    let mut diagrams = 0;
    while let Some((event, depth)) = reader.next(true)? {
        path.truncate(depth as usize);
        if let XmlEvent::Element(name) = event {
            path.push(name.to_owned());
        }
        let tags: Vec<_> = path.iter().map(String::as_str).collect();
        let tags = tags.strip_prefix(&["body"]).unwrap_or(&tags);
        let ["LD" | "FBD", tail @ ..] = tags else {
            continue;
        };
        if let XmlEvent::Text(text) = event {
            if matches!(tail, [_, "expression"] | ["contact" | "coil", "variable"]) {
                if let Some(node) = owner.and_then(|i: usize| nodes.get_mut(i)) {
                    node.expression.push_str(text);
                }
            }
            continue;
        }
        if tail.is_empty() {
            diagrams += 1;
            continue;
        }
        if let [kind] = tail {
            owner = None;
            let Some(id) = reader.attribute(c"localId")? else {
                diagnostics.push(format!("{kind} の localId がありません"));
                continue;
            };
            owner = Some(nodes.len());
            nodes.push(Node {
                local_id: id,
                node_kind: kind.to_string(),
                type_name: reader.attribute(c"typeName")?.unwrap_or_default(),
                instance_name: reader.attribute(c"instanceName")?.unwrap_or_default(),
                callee_pou: None,
                execution_order: reader.attribute(c"executionOrderId")?.unwrap_or_default(),
                size: pair(&reader, c"width", c"height")?,
                position: None,
                expression: String::new(),
                device: None,
                pins: Vec::new(),
            });
            continue;
        }
        let Some(node) = owner.map(|i| &mut nodes[i]) else {
            continue;
        };
        match tail {
            [_, "position"] => node.position = pair(&reader, c"x", c"y")?,
            ["block", "inputVariables" | "outputVariables" | "inOutVariables", "variable"] => {
                formal = reader.attribute(c"formalParameter")?.unwrap_or_default();
                negated = reader.attribute(c"negated")?.as_deref() == Some("true");
            }
            ["block", "inputVariables" | "outputVariables" | "inOutVariables", "variable", port @ ("connectionPointIn" | "connectionPointOut")] =>
            {
                node.pins.push(Pin {
                    name: formal.clone(),
                    direction: if *port == "connectionPointIn" {
                        "In"
                    } else {
                        "Out"
                    },
                    position: None,
                    data_type: None,
                });
            }
            ["block", "inputVariables" | "outputVariables" | "inOutVariables", "variable", "connectionPointIn" | "connectionPointOut", "relPosition"] => {
                if let Some(pin) = node.pins.last_mut() {
                    pin.position = pair(&reader, c"x", c"y")?;
                }
            }
            [_, "connectionPointIn", "connection"]
            | ["block", "inputVariables" | "inOutVariables", "variable", "connectionPointIn", "connection"] =>
            {
                let block_pin = tail.len() == 5;
                wires.push(Wire {
                    source_id: reader.attribute(c"refLocalId")?.unwrap_or_default(),
                    source_formal: reader.attribute(c"formalParameter")?.unwrap_or_default(),
                    target_id: node.local_id.clone(),
                    target_formal: if block_pin {
                        formal.clone()
                    } else {
                        String::new()
                    },
                    target_group: if block_pin {
                        tail[1].to_string()
                    } else {
                        String::new()
                    },
                    negated: block_pin && negated,
                    points: Vec::new(),
                    source_resolved: false,
                });
            }
            [_, "connectionPointIn", "connection", "position"]
            | ["block", "inputVariables" | "inOutVariables", "variable", "connectionPointIn", "connection", "position"] => {
                if let Some(point) = pair(&reader, c"x", c"y")? {
                    if let Some(wire) = wires.last_mut() {
                        wire.points.push(point);
                    }
                } else {
                    return Err("FBD 配線座標を読み取れません".into());
                }
            }
            _ => (),
        }
    }
    if diagrams != 1 {
        return Err(format!("FBD 図面が一意に対応しません ({diagrams})"));
    }
    let mut indices = BTreeMap::new();
    let mut devices = BTreeSet::new();
    for (i, node) in nodes.iter_mut().enumerate() {
        if indices.insert(node.local_id.clone(), i).is_some() {
            return Err(format!("FBD localId {} が重複しています", node.local_id));
        }
        if node.position.is_none() || node.size.is_none() {
            diagnostics.push(format!(
                "{} の描画位置または寸法を読み取れません",
                node.local_id
            ));
        }
        for pin in node.pins.iter().filter(|pin| pin.position.is_none()) {
            diagnostics.push(format!(
                "{} の端子 {} の座標がありません",
                node.local_id, pin.name
            ));
        }
        if let Some(name) = watch(&node.expression) {
            devices.insert(name.clone());
            node.device = Some(name);
        }
        if node.node_kind == "block" {
            let callee = if node.instance_name.is_empty() {
                symbols.function(&node.type_name)
            } else {
                symbols.fb(&node.type_name)
            };
            node.callee_pou = callee.map(|(id, _)| id.to_owned());
        }
    }
    for wire in &mut wires {
        if wire.points.len() < 2 {
            diagnostics.push(format!(
                "{} → {} の配線座標が不足しています",
                wire.source_id, wire.target_id
            ));
        }
        let Some(&src) = indices.get(&wire.source_id) else {
            diagnostics.push(format!(
                "{} の接続元 {} がありません",
                wire.target_id, wire.source_id
            ));
            continue;
        };
        let has_source_pin = nodes[src]
            .pins
            .iter()
            .any(|p| p.name == wire.source_formal && p.direction == "Out");
        wire.source_resolved = nodes[src].node_kind != "block" || has_source_pin;
        if !wire.source_resolved {
            diagnostics.push(format!(
                "{} の出力端子 {} がありません",
                wire.source_id, wire.source_formal
            ));
        }
    }
    for node in &mut nodes {
        if node.node_kind != "block" {
            continue;
        }
        let table = symbols
            .fb(&node.type_name)
            .or_else(|| symbols.function(&node.type_name))
            .and_then(|(_, p)| p.table.as_deref())
            .or_else(|| symbols.library_fb(&node.type_name).map(|(table, _)| table));
        let Some(table) = table else { continue };
        for pin in &mut node.pins {
            let mut matches = symbols
                .declarations()
                .map(|(_, d)| d)
                .filter(|d| d.table == table && d.name.eq_ignore_ascii_case(&pin.name));
            if let Some(d) = matches.next().filter(|_| matches.next().is_none()) {
                let ty = match d.type_id {
                    1 => "BOOL",
                    2 => "WORD",
                    3 => "DWORD",
                    4 => "INT",
                    5 => "DINT",
                    6 => "REAL",
                    7 => "LREAL",
                    _ => &d.type_name,
                };
                if !ty.is_empty() && !d.array {
                    pin.data_type = Some(ty.into());
                }
            }
        }
    }
    Ok(json!({"nodes":nodes,"wires":wires,"devices":devices,"diagnostics":diagnostics}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(gx3sim_private_regressions)]
    use std::path::PathBuf;

    #[test]
    fn keeps_saved_bends_and_reports_unmatched_source() {
        let text = r#"<body><LD><outVariable localId="2" height="4" width="13"><position x="10" y="20"/><connectionPointIn><connection refLocalId="9"><position x="10" y="22"/><position x="5" y="22"/><position x="5" y="17"/></connection></connectionPointIn><expression>d00102:e</expression></outVariable></LD></body>"#;
        let xml = text
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        let drawing = layout(&xml, &Symbols::default()).unwrap();
        assert_eq!(drawing["nodes"][0]["device"], "D102:E");
        assert_eq!(
            drawing["wires"][0]["points"],
            json!([[10, 22], [5, 22], [5, 17]])
        );
        assert_eq!(drawing["wires"][0]["source_resolved"], false);
        assert_eq!(drawing["diagnostics"].as_array().unwrap().len(), 1);
    }

    #[cfg(gx3sim_private_regressions)]
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../private-regressions/gx3sim-reader/fbd_layout-1.rs"));
}
