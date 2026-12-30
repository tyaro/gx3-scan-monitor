use super::{
    globals::Constants,
    syntax::{self, Argument, Expr, Statement},
    Decl, DeclType, Node,
};
use crate::Result;
use gx3sim_ir::plcopen::Binary;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn parse<'d>(
    nodes: &Node,
    language: &str,
    declarations: impl Iterator<Item = &'d Decl>,
    constants: &Constants,
) -> Result<Vec<Statement>> {
    let arrays = declarations
        .filter(|decl| matches!(decl.ty, DeclType::Array { .. } | DeclType::Struct(_)))
        .map(|decl| decl.name.as_str())
        .collect::<BTreeSet<_>>();
    let group = if language == "LD" { "Rung" } else { "Network" };
    let mut networks = nodes
        .children
        .iter()
        .filter(|n| !n.metadata())
        .map(|n| {
            if n.tag != group {
                return Err(format!("{language}: 未対応の要素 {}", n.tag));
            }
            Ok((n.number("evaluationOrder")?, n))
        })
        .collect::<Result<Vec<_>>>()?;
    networks.sort_by_key(|(order, _)| *order);
    if networks.windows(2).any(|pair| pair[0].0 == pair[1].0) {
        return Err(format!("{language}: evaluationOrder が重複しています"));
    }
    let mut statements = Vec::new();
    for (index, (_, network)) in networks.into_iter().enumerate() {
        let mut diagram = Diagram {
            index,
            arrays: &arrays,
            constants,
            ports: BTreeMap::new(),
            writable_sources: BTreeMap::new(),
            statements: &mut statements,
        };
        for node in &network.children {
            diagram.object(node, language == "LD")?;
        }
    }
    Ok(statements)
}

#[derive(Clone)]
enum Wire {
    Power,
    /// A whole array or structure, for an input or a VAR_IN_OUT of an FB.
    Array(String),
    Value {
        name: String,
        enable: Option<String>,
    },
}

struct Diagram<'a> {
    index: usize,
    arrays: &'a BTreeSet<&'a str>,
    constants: &'a Constants,
    ports: BTreeMap<u64, Wire>,
    writable_sources: BTreeMap<u64, String>,
    statements: &'a mut Vec<Statement>,
}

impl Diagram<'_> {
    fn save(&mut self, port: &Node, value: Option<Expr>, data_source: bool) -> Result<String> {
        let id = port.number("connectionPointOutId")?;
        let temp = format!("$NET{}/{id}", self.index);
        let wire = if let Some(expr) = value {
            self.statements.push(if data_source {
                Statement::DiagramSource(temp.clone(), expr)
            } else {
                Statement::Assign(temp.clone(), expr)
            });
            Wire::Value {
                name: temp.clone(),
                enable: None,
            }
        } else {
            Wire::Power
        };
        if self.ports.insert(id, wire).is_some() {
            return Err(format!("出力結線ID {id} が重複しています"));
        }
        Ok(temp)
    }

    fn output_name(&mut self, port: &Node, enable: Option<String>) -> Result<String> {
        let id = port.number("connectionPointOutId")?;
        let name = format!("$NET{}/{id}", self.index);
        if self
            .ports
            .insert(
                id,
                Wire::Value {
                    name: name.clone(),
                    enable,
                },
            )
            .is_some()
        {
            return Err(format!("出力結線ID {id} が重複しています"));
        }
        Ok(name)
    }

    fn input(&self, point: &Node, rail: bool) -> Result<Expr> {
        let (value, enable) = self.connected(point, rail)?;
        if enable.is_some() {
            return Err("EN付きブロックの出力はデータ書込み先に接続してください".into());
        }
        Ok(value)
    }

    /// The wire of a whole array or structure, when the point has no other.
    fn array(&self, point: &Node) -> Result<Option<Expr>> {
        let mut links = point.children.iter().filter(|child| !child.metadata());
        let (Some(link), None) = (links.next(), links.next()) else {
            return Ok(None);
        };
        if link.tag != "Connection" {
            return Ok(None);
        }
        Ok(match self.ports.get(&link.number("refConnectionPointOutId")?) {
            Some(Wire::Array(name)) => Some(Expr::Name(name.clone())),
            _ => None,
        })
    }

    fn connected(&self, point: &Node, rail: bool) -> Result<(Expr, Option<String>)> {
        let mut links = point.children.iter().filter(|child| !child.metadata());
        let mut read = || -> Result<Option<(Expr, Option<String>)>> {
            let Some(link) = links.next() else {
                return Ok(None);
            };
            if link.tag != "Connection" {
                return Err(format!("未対応の結線 {}", link.tag));
            }
            let id = link.number("refConnectionPointOutId")?;
            match self.ports.get(&id) {
                Some(Wire::Power) if rail => Ok(Some((Expr::Bool(true), None))),
                Some(Wire::Value { name, enable }) => {
                    Ok(Some((Expr::Name(name.clone()), enable.clone())))
                }
                _ => Err(format!("結線元 {id} が未評価か、対応する出力がありません")),
            }
        };
        let (mut value, enable) = read()?.ok_or("入力ピンの結線がありません")?;
        while let Some((next, next_enable)) = read()? {
            if !rail || enable.is_some() || next_enable.is_some() {
                return Err("データ入力に複数の結線があります".into());
            }
            value = Expr::binary(Binary::Or, value, next);
        }
        Ok((value, enable))
    }

    fn object(&mut self, node: &Node, ladder: bool) -> Result<()> {
        if node.metadata() || node.variant() == "Comment" {
            return Ok(());
        }
        node.no_modifiers()?;
        match node.variant() {
            "LeftPowerRail" if ladder => {
                for port in node.all("ConnectionPointOut") {
                    self.save(port, None, false)?;
                }
            }
            "RightPowerRail" if ladder => {
                for port in node.all("ConnectionPointIn") {
                    self.input(port, true)?;
                }
            }
            "Contact" if ladder => {
                let contact = syntax::expression(node.attr("operand")?, self.constants)?;
                let contact = node.negate(contact)?;
                let rail = self.input(node.required("ConnectionPointIn")?, true)?;
                self.save(
                    node.required("ConnectionPointOut")?,
                    Some(Expr::binary(Binary::And, rail, contact)),
                    false,
                )?;
            }
            "Coil" if ladder => {
                let target = syntax::target(node.attr("operand")?, self.constants)?;
                let rail = self.input(node.required("ConnectionPointIn")?, true)?;
                let rail = if let Some(port) = node.one("ConnectionPointOut")? {
                    Expr::Name(self.save(port, Some(rail), false)?)
                } else {
                    rail
                };
                let value = node.negate(rail)?;
                self.statements.push(Statement::Assign(target, value));
            }
            "DataSource" => {
                let data = syntax::expression(node.attr("identifier")?, self.constants)?;
                let port = node.required("ConnectionPointOut")?;
                if let Expr::Name(name) = &data {
                    let id = port.number("connectionPointOutId")?;
                    self.writable_sources.insert(id, name.clone());
                    if self.arrays.contains(name.as_str()) {
                        let name = format!("$NET{}/{id}", self.index);
                        self.statements.push(Statement::DiagramSource(name.clone(), data));
                        if self.ports.insert(id, Wire::Array(name)).is_some() {
                            return Err(format!("出力結線ID {id} が重複しています"));
                        }
                        return Ok(());
                    }
                }
                self.save(port, Some(data), true)?;
            }
            "DataSink" => {
                let target = syntax::target(node.attr("identifier")?, self.constants)?;
                let (value, enable) = self.connected(node.required("ConnectionPointIn")?, false)?;
                let assign = Statement::DiagramSink(target, value);
                self.statements.push(match enable {
                    Some(name) => Statement::If(Expr::Name(name), vec![assign], vec![]),
                    None => assign,
                });
            }
            "Block" => self.block(node, ladder)?,
            tag => return Err(format!("未対応の回路要素 {tag}")),
        }
        Ok(())
    }

    fn block(&mut self, node: &Node, ladder: bool) -> Result<()> {
        let kind = syntax::ident(node.attr("typeName")?)?;
        let instance = node
            .attrs
            .get("instanceName")
            .map(|name| syntax::ident(name))
            .transpose()?;
        let mut args = Vec::new();
        if let Some(inouts) = node.one("InOutVariables")? {
            if instance.is_none() {
                return Err("回路ブロックの IN_OUT はFB呼出しに対応しています".into());
            }
            for pin in inouts.elements("InOutVariable")? {
                pin.no_modifiers()?;
                if pin.flag("negated")? {
                    return Err("反転したIN_OUT端子は未対応です".into());
                }
                if ladder && pin.one("ConnectionPointOut")?.is_some() {
                    return Err("LDのIN_OUTは左側の変数を指定してください".into());
                }
                let name = syntax::ident(pin.attr("parameterName")?)?;
                let point = pin.required("ConnectionPointIn")?;
                point.elements("Connection")?;
                let source = point.required("Connection")?.number("refConnectionPointOutId")?;
                let actual = self.writable_sources.get(&source)
                    .ok_or("IN_OUT端子には書込み可能なデータソースが必要です")?;
                args.push(Argument::InOut(Some(name), Expr::Name(actual.clone())));
            }
        }
        let enabled_add = !ladder && kind == "ADD_E" && instance.is_none();
        let mut enable = None;
        if let Some(inputs) = node.one("InputVariables")? {
            for pin in inputs.elements("InputVariable")? {
                pin.no_modifiers()?;
                let name = syntax::ident(pin.attr("parameterName")?)?;
                let point = pin.required("ConnectionPointIn")?;
                if name == "EN" && (ladder || enabled_add) {
                    if enable
                        .replace(pin.negate(self.input(point, true)?)?)
                        .is_some()
                    {
                        return Err("ブロックに複数の EN があります".into());
                    }
                } else {
                    let value = match self.array(point)?.filter(|_| instance.is_some()) {
                        Some(value) => value,
                        None => self.input(point, false)?,
                    };
                    args.push(Argument::Input(Some(name), pin.negate(value)?));
                }
            }
        }
        if enabled_add && enable.is_none() {
            return Err("ADD_EにはENの結線が必要です".into());
        }
        let enable = enable.map(|condition| {
            let name = format!("$EN/{}", self.statements.len());
            self.statements
                .push(Statement::Assign(name.clone(), condition));
            name
        });
        if let Some(outputs) = node.one("OutputVariables")? {
            for pin in outputs.elements("OutputVariable")? {
                let name = syntax::ident(pin.attr("parameterName")?)?;
                if pin.flag("negated")? {
                    return Err("反転した出力ピンは未対応です".into());
                }
                if let Some(port) = pin.one("ConnectionPointOut")? {
                    let name = if enabled_add {
                        if name != "ADD_E" {
                            return Err("ADD_E試作は算術結果の出力に対応しています".into());
                        }
                        "ADD".into()
                    } else {
                        name
                    };
                    args.push(Argument::Output(
                        name,
                        Expr::Name(self.output_name(port, enable.clone())?),
                    ));
                }
            }
        }
        if let Some(instance) = &instance {
            // Carry the block's type as well as its instance name for verification.
            self.statements
                .push(Statement::BlockType(instance.clone(), kind.clone()));
        }
        let callee = if enabled_add { "ADD".into() } else { instance.unwrap_or(kind) };
        let call = Statement::Call(callee, args);
        self.statements.push(match enable {
            Some(name) => Statement::If(Expr::Name(name), vec![call], vec![]),
            None => call,
        });
        Ok(())
    }
}
