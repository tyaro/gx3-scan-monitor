//! Display the saved ladder cells independently of executable MIL coverage.
use crate::database::{Database, Value as DbValue};
use crate::mil::{fields, items, req, Template};
use crate::{device, project, Archive, Result, Symbols};
use gx3sim_ir::TrialIr;
use serde_json::{json, Value};
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};

pub struct LdLayoutReader<'a> {
    archive: &'a Archive,
    symbols: OnceCell<Result<Symbols>>,
}

pub struct CalleeDrawings {
    pub is_fb: bool,
    pub rows: Vec<project::LdBlock>,
    pub names: BTreeMap<i64, String>,
    pub table: Option<String>,
}

impl<'a> LdLayoutReader<'a> {
    pub fn new(archive: &'a Archive) -> Self {
        Self {
            archive,
            symbols: OnceCell::new(),
        }
    }

    pub fn sheet(&self, row: &project::LdBlock, ir: Option<&TrialIr>) -> Result<Value> {
        if row.language != project::Language::Ld {
            return Err("LD以外の本文が指定されました".into());
        }
        self.body(&row.body_member, ir)
    }

    pub fn callee_rows(&self, id: &str) -> Result<CalleeDrawings> {
        let symbols = self.symbols.get_or_init(|| Symbols::open(self.archive));
        let symbols = symbols.as_ref().map_err(Clone::clone)?;
        let pou = symbols.pou(id).ok_or("呼出し先の宣言がありません")?;
        let body = symbols.pou_body(self.archive, id)?;
        let is_fb = pou.kind == crate::symbols::PouKind::Fb;
        let names = {
            symbols
                .declarations()
                .filter(|(_, label)| Some(label.table.as_str()) == pou.table.as_deref())
                .map(|(_, label)| (label.row, label.name.clone()))
                .collect()
        };
        Ok(CalleeDrawings {
            is_fb,
            rows: body.sheets,
            names,
            table: pou.table.clone(),
        })
    }

    pub fn body(&self, member: &str, ir: Option<&TrialIr>) -> Result<Value> {
        let db = Database::member(self.archive, member)?;
        let mut diagnostics = Vec::new();
        let symbols = self.symbols.get_or_init(|| Symbols::open(self.archive));
        if let Err(error) = symbols {
            diagnostics.push(format!("ラベル宣言を読み取れません: {error}"));
        }
        let mut rungs = Vec::new();
        let mut devices = BTreeSet::new();
        let executable: BTreeMap<_, _> = ir
            .into_iter()
            .flat_map(|ir| &ir.rows)
            .filter(|r| r.key.0 == member)
            .map(|r| (r.key.1.as_str(), r))
            .collect();
        for (index, row) in db
            .query("SELECT id,pos,blocktype,data FROM LadderBlocks ORDER BY pos,id")?
            .iter()
            .enumerate()
        {
            let id = row[0].text().ok_or("LD行IDがTEXT以外")?;
            let typ = row[2].integer().ok_or("LD行種別が整数以外")?;
            let mut row_devices = BTreeSet::new();
            let mut rung = match row[3]
                .text()
                .ok_or_else(|| "LD本文がTEXT以外".to_owned())
                .and_then(|raw| saved_rung(raw, typ, symbols.as_ref().ok(), &mut row_devices))
            {
                Ok(v) => {
                    devices.extend(row_devices);
                    v
                }
                Err(e) => {
                    diagnostics.push(format!("{id}: {e}"));
                    json!({"kind":"unknown","text":e,"width":0,"height":1,"edges":[]})
                }
            };
            rung["position"] = match &row[1] {
                DbValue::Integer(n) => json!(n),
                DbValue::Real(n) => json!(n),
                _ => Value::Null,
            };
            rung["row_id"] = json!(id);
            rung["block_type"] = json!(typ);
            rung["title"] = json!(format!("回路 {}", index + 1));
            if let Some(r) = executable.get(id) {
                rung["execution"] = json!({"available":r.stop.is_none(),"reason":r.stop});
            }
            rungs.push(rung);
        }
        Ok(json!({"rungs":rungs,"devices":devices,"diagnostics":diagnostics}))
    }
}

fn pair(raw: &str, separator: char) -> Result<(usize, usize)> {
    let (x, y) = raw.split_once(separator).ok_or("LD座標・寸法が不正")?;
    Ok((
        x.parse().map_err(|_| "LD座標・寸法が不正")?,
        y.parse().map_err(|_| "LD座標・寸法が不正")?,
    ))
}

fn display(raw: &str, symbols: Option<&Symbols>) -> String {
    if let Ok(constant) = fields(raw, "c") {
        if let Some(value) = constant.get("t").or_else(|| constant.get("v")) {
            return (*value).to_owned();
        }
    }
    if let (Some(s), Ok(member)) = (symbols, fields(raw, "I")) {
        if let (Some(base), Some(field)) = (
            member.get("b").and_then(|v| s.declaration(v)),
            member.get("m").and_then(|v| s.declaration(v)),
        ) {
            return format!("{}.{}", base.name, field.name);
        }
    }
    symbols
        .and_then(|s| s.declaration(raw))
        .map(|d| d.name.clone())
        .unwrap_or_else(|| raw.to_owned())
}

fn point(raw: &str, devices: &mut BTreeSet<String>) -> Option<String> {
    let name = device::parse(raw)?.name();
    devices.insert(name.clone());
    Some(name)
}

fn monitor_point(raw: &str, operand_type: &str) -> Option<String> {
    let device = device::parse(raw)?;
    let suffix = match (device.bit, operand_type) {
        (true, "" | "Abl") | (false, "" | "A16" | "A16u") => "",
        (false, "A16s") => ":S",
        (false, "A32s") => ":D",
        (false, "A32" | "A32u") => ":UD",
        (false, "Ar32") => ":E",
        // Array, string and wider results cannot be represented by a scalar
        // monitor point. Their base address still appears in the layout.
        _ => return None,
    };
    Some(format!("{}{suffix}", device.name()))
}

fn grid(
    ld: &Template<'_>,
    raw: &str,
    symbols: Option<&Symbols>,
    devices: &mut BTreeSet<String>,
) -> Result<Value> {
    let fg = fields(raw, "fg")?;
    let (w, h) = pair(req(&fg, "dim")?, 'x')?;
    let mut edges = Vec::new();
    for (group, tag) in [("es", "e"), ("vs", "v")] {
        let mut occupied = BTreeSet::new();
        for item in items(fg.get(group).unwrap_or(&"[]"))? {
            let el = fields(item, tag)?;
            let cell = req(&el, "pos")?;
            let (x, y) = pair(cell, ',')?;
            if !occupied.insert((x, y))
                || y >= h
                || (tag == "v" && (x > w || y == 0))
                || (tag == "e" && x >= w)
            {
                return Err(format!("格子の範囲外または重複座標 {cell}"));
            }
            let mut op = String::new();
            let mut args = Vec::new();
            let mut condition = String::new();
            let mut points = Vec::new();
            let mut monitor_points = Vec::new();
            let (kind, start, end) = if tag == "v" {
                ("vertical_wire", [x, y - 1], [x, y])
            } else {
                let raw = req(&el, "s")?;
                let kind = if raw == "-" {
                    "horizontal_wire"
                } else {
                    let ce = fields(raw, "ce")?;
                    let node = req(&ce, "op")?;
                    let (cat, _) = node.split_once('{').ok_or("演算形式が不正")?;
                    let instruction = fields(node, cat)?;
                    op = ld.expand(req(&instruction, "op")?)?;
                    condition = ld.expand(instruction.get("ct").unwrap_or(&""))?;
                    let operand_types = instruction
                        .get("as")
                        .and_then(|raw| ld.types(raw).ok())
                        .unwrap_or_default();
                    for (index, arg) in items(ce.get("args").unwrap_or(&"[]"))?
                        .into_iter()
                        .enumerate()
                    {
                        let value = ld.operand(arg)?;
                        let base = point(&value, devices);
                        let monitor = monitor_point(
                            &value,
                            operand_types.get(index).map(String::as_str).unwrap_or(""),
                        );
                        devices.extend(monitor.iter().cloned());
                        monitor_points.push(monitor);
                        points.push(base);
                        args.push(display(&value, symbols));
                    }
                    match cat {
                        "ct" => "contact",
                        "cl" => "instruction",
                        _ => return Err(format!("未対応の演算形式 {cat}")),
                    }
                };
                (kind, [x, y], [x + 1, y])
            };
            edges.push(json!({"kind":kind,"cell":cell,"start":start,"end":end,"operation":op,"condition":condition,"operands":args,"devices":points,"monitor_points":monitor_points}));
        }
    }
    Ok(json!({"width":w,"height":h,"edges":edges}))
}

fn saved_rung(
    source: &str,
    typ: i64,
    symbols: Option<&Symbols>,
    devices: &mut BTreeSet<String>,
) -> Result<Value> {
    let ld = Template::parse(source)?;
    if ld.body.starts_with("nop{") {
        let nop = fields(&ld.body, "nop")?;
        let count = ld.expand(req(&fields(req(&nop, "nop")?, "fnn")?, "n")?)?;
        return Ok(
            json!({"kind":"statement","text":format!("NOP {count}"),"width":0,"height":1,"edges":[]}),
        );
    }
    match typ {
        0 => {
            let cb = fields(&ld.body, "cb")?;
            let mut rung = grid(&ld, req(&cb, "fg")?, symbols, devices)?;
            rung["kind"] = json!("grid");
            let pointers = crate::mil::saved_pointers(&ld)?
                .into_iter()
                .map(|(operand, cell)| json!({"label":display(&operand,symbols),"cell":cell}))
                .collect::<Vec<_>>();
            if !pointers.is_empty() {
                rung["pointers"] = json!(pointers);
            }
            Ok(rung)
        }
        1 | 2 if ld.body.starts_with("st{") => {
            let st = fields(&ld.body, "st")?;
            let heading = fields(req(&st, "st")?, "c")?;
            Ok(
                json!({"kind":"statement","text":ld.expand(req(&heading,"t")?)?,"width":0,"height":1,"edges":[]}),
            )
        }
        5 => Ok(
            json!({"kind":"boundary","text":ld.expand(&ld.body)?,"width":0,"height":1,"edges":[]}),
        ),
        4 | 6 => {
            let (root, key, kind) = if typ == 4 {
                ("fbcs", "fb", "FB")
            } else {
                ("funcs", "fun", "FUN")
            };
            let call = fields(&ld.body, root)?;
            let decl = fields(req(&call, key)?, key)?;
            let name = ld.expand(req(&decl, "dn")?)?;
            let instance = decl
                .get("in")
                .map(|v| ld.expand(v))
                .transpose()?
                .unwrap_or_default();
            let callee_pou = symbols
                .and_then(|symbols| {
                    if kind == "FB" {
                        symbols.fb(&name)
                    } else {
                        symbols.function(&name)
                    }
                })
                .map(|(id, _)| id);
            let mut ports = Vec::new();
            for (group, direction) in [("ig", "input"), ("og", "output")] {
                for raw in items(call.get(group).unwrap_or(&"[]"))? {
                    let (tag, _) = raw.split_once('{').ok_or("端子形式が不正")?;
                    let port = fields(raw, tag)?;
                    let formal = ld.operand(req(&port, "l")?)?;
                    let mut p = json!({"direction":direction,"formal":formal,"name":display(&formal,symbols),"actual":null});
                    match tag {
                        "cbag" => p["grid"] = grid(&ld, req(&port, "fg")?, symbols, devices)?,
                        "vag" => {
                            if let Some(v) = port.get("v") {
                                let actual = ld.operand(v)?;
                                p["actual"] = json!(display(&actual, symbols));
                                p["device"] = json!(point(&actual, devices));
                            }
                        }
                        _ => return Err(format!("未対応の端子形式 {tag}")),
                    }
                    ports.push(p);
                }
            }
            let (w, h) = pair(req(&call, "dim")?, 'x')?;
            Ok(
                json!({"kind":"call","width":w,"height":h,"edges":[],"call":{"kind":kind,"name":name,"instance":display(&instance,symbols),"instance_id":instance,"ports":ports,"callee_pou":callee_pou}}),
            )
        }
        _ => Err(format!("未対応の保存行種別 {typ}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(gx3sim_private_regressions)]
    use std::path::Path;

    #[test]
    fn monitor_reads_the_same_register_in_each_operand_context() {
        let source = concat!(
            "V1:0:cb{fg=fg{dim=4x1:es=[",
            "e{pos=0,0:s=ce{op=ct{op==:as=[as{vt=A16s}:as{vt=A32s}]}:args=[d{s=D:a=0:vt=nn}:d{s=D:a=0:vt=nn}]}}:",
            "e{pos=1,0:s=ce{op=ct{op==:as=[as{vt=A32u}:as{vt=Ar32}]}:args=[d{s=D:a=0:vt=nn}:d{s=D:a=0:vt=nn}]}}:",
            "e{pos=2,0:s=ce{op=cl{op=D/:as=[as{vt=A32s}:as{vt=A32s}:as{vt=A32sa}]}:args=[d{s=D:a=0:vt=nn}:d{s=D:a=2:vt=nn}:d{s=D:a=4:vt=nn}]}}",
            "]}}"
        );
        let mut devices = BTreeSet::new();
        let layout = saved_rung(source, 0, None, &mut devices).unwrap();
        assert_eq!(
            layout["edges"][0]["monitor_points"],
            json!(["D0:S", "D0:D"])
        );
        assert_eq!(
            layout["edges"][1]["monitor_points"],
            json!(["D0:UD", "D0:E"])
        );
        assert_eq!(
            layout["edges"][2]["monitor_points"],
            json!(["D0:D", "D2:D", null])
        );
        assert_eq!(layout["edges"][2]["devices"][2], "D4");
        assert!(devices.contains("D0:E") && !devices.contains("D4:D"));
    }

    #[cfg(gx3sim_private_regressions)]
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../private-regressions/gx3sim-reader/ld_layout-1.rs"));
}
