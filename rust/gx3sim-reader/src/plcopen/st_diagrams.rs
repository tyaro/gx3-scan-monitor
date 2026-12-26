//! Generate an off-line comparison project from a small device-based ST program.
use super::syntax::{self, Expr, Statement};
use crate::Result;
use gx3sim_ir::plcopen::Binary;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

fn address(name: &str) -> Result<(char, u32)> {
    let (area, number) = name
        .split_at_checked(1)
        .ok_or("デバイス名が空または不正です")?;
    if !matches!(area, "D" | "M") || !number.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("{name}: 試作ではM・Dデバイスを指定してください"));
    }
    Ok((
        area.chars().next().unwrap(),
        number
            .parse()
            .map_err(|_| format!("{name}: 番地が不正です"))?,
    ))
}

fn connections(ids: &[usize]) -> String {
    let mut xml = String::from("<ConnectionPointIn>");
    for id in ids {
        write!(xml, r#"<Connection refConnectionPointOutId="{id}" />"#).unwrap();
    }
    xml.push_str("</ConnectionPointIn>");
    xml
}

fn point(id: usize) -> String {
    format!(r#"<ConnectionPointOut connectionPointOutId="{id}" />"#)
}

fn source(xml: &mut String, name: &str, id: usize) {
    write!(
        xml,
        r#"<FbdObject xsi:type="DataSource" identifier="{name}">{}</FbdObject>"#,
        point(id)
    )
    .unwrap();
}

fn sink(xml: &mut String, name: &str, id: usize) {
    write!(
        xml,
        r#"<FbdObject xsi:type="DataSink" identifier="{name}">{}</FbdObject>"#,
        connections(&[id])
    )
    .unwrap();
}

fn block(xml: &mut String, name: &str, inputs: &[(&str, usize)], id: usize) {
    write!(
        xml,
        r#"<FbdObject xsi:type="Block" typeName="{name}"><InputVariables>"#
    )
    .unwrap();
    for (pin, input) in inputs {
        write!(
            xml,
            r#"<InputVariable parameterName="{pin}">{}</InputVariable>"#,
            connections(&[*input])
        )
        .unwrap();
    }
    xml.push_str("</InputVariables><OutputVariables>");
    if name == "ADD_E" {
        xml.push_str(r#"<OutputVariable parameterName="ENO" />"#);
    }
    write!(xml, r#"<OutputVariable parameterName="{name}">{}</OutputVariable></OutputVariables></FbdObject>"#, point(id)).unwrap();
}

#[derive(Clone, Copy)]
struct Guard<'a> {
    expr: &'a Expr,
    inverted: bool,
}

struct Network<'a> {
    xml: &'a mut String,
    next: usize,
    remap: &'a BTreeMap<(char, u32), String>,
}

impl Network<'_> {
    fn id(&mut self) -> usize {
        self.next += 1;
        self.next
    }

    fn operand(&self, expr: &Expr, area: char) -> Result<String> {
        match expr {
            Expr::Name(name) if address(name)?.0 == area => {
                Ok(self.remap.get(&address(name)?).unwrap_or(name).clone())
            }
            Expr::Number { .. } if area == 'D' => Ok(int_constant(expr)?.to_string()),
            _ => Err(format!("単体の{area}デバイスまたは対応する定数が必要です")),
        }
    }

    fn data(&mut self, expr: &Expr, area: char) -> Result<usize> {
        let value = self.operand(expr, area)?;
        let id = self.id();
        source(self.xml, &value, id);
        Ok(id)
    }

    fn fbd_expr(&mut self, expr: &Expr, area: char) -> Result<usize> {
        if let Expr::Not(value) = expr {
            if area != 'M' {
                return Err("NOTにはBOOL式を指定してください".into());
            }
            let input = self.fbd_expr(value, area)?;
            let id = self.id();
            block(self.xml, "NOT", &[("IN", input)], id);
            return Ok(id);
        }
        let Expr::Binary(op, left, right) = expr else {
            return self.data(expr, area);
        };
        let name = match (op, area) {
            (Binary::And, 'M') => "AND",
            (Binary::Or, 'M') => "OR",
            (Binary::Add, 'D') => "ADD",
            _ => return Err("FBD試作で未対応の演算です".into()),
        };
        let left = self.fbd_expr(left, area)?;
        let right = self.fbd_expr(right, area)?;
        let id = self.id();
        block(self.xml, name, &[("IN1", left), ("IN2", right)], id);
        Ok(id)
    }

    fn contacts(
        &mut self,
        expr: &Expr,
        incoming: &[usize],
        parallel: &mut bool,
    ) -> Result<Vec<usize>> {
        match expr {
            Expr::Binary(Binary::And, left, right) => {
                let left = self.contacts(left, incoming, parallel)?;
                self.contacts(right, &left, parallel)
            }
            Expr::Binary(Binary::Or, left, right) if !*parallel => {
                *parallel = true;
                let mut result = self.contacts(left, incoming, parallel)?;
                result.extend(self.contacts(right, incoming, parallel)?);
                Ok(result)
            }
            Expr::Name(_) | Expr::Not(_) => {
                let (operand, negated) = match expr {
                    Expr::Not(operand) => (operand.as_ref(), true),
                    operand => (operand, false),
                };
                let name = self.operand(operand, 'M')?;
                let id = self.id();
                write!(self.xml, r#"<LdObject xsi:type="Contact" operand="{name}" negated="{negated}">{}{}</LdObject>"#, connections(incoming), point(id)).unwrap();
                Ok(vec![id])
            }
            _ => Err("LD試作で未対応のBOOL式です（並列合流は1箇所まで）".into()),
        }
    }

    fn enabled_add(&mut self, target: &str, expr: &Expr, condition: Guard<'_>) -> Result<()> {
        let Expr::Binary(Binary::Add, left, right) = expr else {
            return Err("ADD_EにはINT加算を指定してください".into());
        };
        let mut enable = self.fbd_expr(condition.expr, 'M')?;
        if condition.inverted {
            let result = self.id();
            block(self.xml, "NOT", &[("IN", enable)], result);
            enable = result;
        }
        let left = self.data(left, 'D')?;
        let right = self.data(right, 'D')?;
        let id = self.id();
        block(
            self.xml,
            "ADD_E",
            &[("EN", enable), ("IN1", left), ("IN2", right)],
            id,
        );
        sink(self.xml, target, id);
        Ok(())
    }

    fn ladder(
        &mut self,
        target: &str,
        expr: &Expr,
        area: char,
        condition: Option<Guard<'_>>,
    ) -> Result<()> {
        let rail = self.id();
        write!(
            self.xml,
            r#"<LdObject xsi:type="LeftPowerRail">{}</LdObject>"#,
            point(rail)
        )
        .unwrap();
        if area == 'M' {
            let inputs = self.contacts(expr, &[rail], &mut false)?;
            write!(
                self.xml,
                r#"<LdObject xsi:type="Coil" operand="{target}">{}</LdObject>"#,
                connections(&inputs)
            )
            .unwrap();
        } else {
            let Expr::Binary(Binary::Add, left, right) = expr else {
                return Err("LDのDデバイスへの代入にはINT加算を指定してください".into());
            };
            let enable = if let Some(condition) = condition {
                let path = if condition.inverted {
                    let name = self.operand(condition.expr, 'M')?;
                    let id = self.id();
                    write!(self.xml, r#"<LdObject xsi:type="Contact" operand="{name}" negated="true">{}{}</LdObject>"#, connections(&[rail]), point(id)).unwrap();
                    vec![id]
                } else {
                    let mut parallel = true; // The ladder instruction accepts a series of contacts.
                    self.contacts(condition.expr, &[rail], &mut parallel)?
                };
                let [id] = path.as_slice() else {
                    return Err("INT加算の実行条件は直列接点を指定してください".into());
                };
                *id
            } else {
                // GX Works3 requires a contact before this ladder instruction.
                let id = self.id();
                write!(
                    self.xml,
                    r#"<LdObject xsi:type="Contact" operand="SM400">{}{}</LdObject>"#,
                    connections(&[rail]),
                    point(id)
                )
                .unwrap();
                id
            };
            let left = self.data(left, area)?;
            let right = self.data(right, area)?;
            let id = self.id();
            block(
                self.xml,
                "ADD",
                &[("EN", enable), ("IN1", left), ("IN2", right)],
                id,
            );
            sink(self.xml, target, id);
        }
        Ok(())
    }
}

fn visit_operands(expr: &Expr, visit: &mut impl FnMut(&str) -> Result<()>) -> Result<()> {
    match expr {
        Expr::Name(name) => visit(name),
        Expr::Not(value) => visit_operands(value, visit),
        Expr::Binary(_, left, right) => {
            visit_operands(left, visit)?;
            visit_operands(right, visit)
        }
        Expr::Number { .. } => int_constant(expr).map(|_| ()),
        _ => Err("試作で未対応のST式です".into()),
    }
}

/// The diagrams take decimal INT constants only.
fn int_constant(expr: &Expr) -> Result<i16> {
    match expr {
        Expr::Number { value, hex: false } => i16::try_from(*value).ok(),
        _ => None,
    }
    .ok_or_else(|| "図面にできる定数は、INT の範囲の10進数だけです".into())
}

fn branch_add(statements: &[Statement]) -> Result<(&String, &Expr)> {
    match statements {
        [Statement::Assign(name, expression @ Expr::Binary(Binary::Add, ..))]
            if address(name)?.0 == 'D' =>
        {
            Ok((name, expression))
        }
        _ => Err("IF／ELSEの各枝にはDデバイスへのINT加算1件を指定してください".into()),
    }
}

fn series_condition(expr: &Expr) -> bool {
    match expr {
        Expr::Name(_) => true,
        Expr::Not(value) => matches!(value.as_ref(), Expr::Name(_)),
        Expr::Binary(Binary::And, left, right) => series_condition(left) && series_condition(right),
        _ => false,
    }
}

fn simple_branch(condition: &Expr, yes: &[Statement], no: &[Statement]) -> bool {
    let Ok((target, _)) = branch_add(yes) else {
        return false;
    };
    (no.is_empty() && series_condition(condition))
        || (matches!(condition, Expr::Name(device) if address(device).is_ok_and(|value| value.0 == 'M'))
            && branch_add(no).is_ok_and(|(other, _)| address(target) == address(other)))
}

type Devices = BTreeSet<(char, u32)>;

fn collect_branch_devices(
    statements: &[Statement],
    targets: &mut Devices,
    devices: &mut Devices,
) -> Result<()> {
    for statement in statements {
        match statement {
            Statement::Assign(name, expression) => {
                targets.insert(address(name)?);
                visit_operands(expression, &mut |name| {
                    devices.insert(address(name)?);
                    Ok(())
                })?;
            }
            Statement::If(condition, yes, no) => {
                visit_operands(condition, &mut |name| {
                    devices.insert(address(name)?);
                    Ok(())
                })?;
                collect_branch_devices(yes, targets, devices)?;
                collect_branch_devices(no, targets, devices)?;
            }
            _ => return Err("ST図面生成は代入とIFに対応しています".into()),
        }
    }
    Ok(())
}

fn invert(expression: Expr) -> Expr {
    match expression {
        Expr::Not(value) => *value,
        value => Expr::Not(Box::new(value)),
    }
}

struct BranchLowering {
    statements: Vec<Statement>,
    targets: Devices,
    reserved: Devices,
    offsets: [u32; 3],
    next_m: u32,
}

impl BranchLowering {
    fn save_bool(&mut self, expression: Expr) -> Result<String> {
        while self.next_m < 4096 {
            let number = self.next_m;
            self.next_m += 1;
            let slots = self.offsets.map(|offset| number.checked_add(offset));
            let [Some(st), Some(ld), Some(fbd)] = slots else {
                continue;
            };
            if [st, ld, fbd]
                .iter()
                .all(|&n| n < 4096 && !self.reserved.contains(&('M', n)))
            {
                self.reserved.extend([st, ld, fbd].map(|n| ('M', n)));
                let name = format!("M{number}");
                self.statements
                    .push(Statement::Assign(name.clone(), expression));
                return Ok(name);
            }
        }
        Err("分岐の評価に使える試走用Mデバイスがありません".into())
    }

    fn bool_operand(&mut self, expression: &Expr) -> Result<Expr> {
        match expression {
            Expr::Name(_) => Ok(expression.clone()),
            Expr::Not(inner) => Ok(invert(self.bool_operand(inner)?)),
            Expr::Binary(op @ (Binary::And | Binary::Or), left, right) => {
                let left = self.bool_operand(left)?;
                let right = self.bool_operand(right)?;
                self.save_bool(Expr::binary(*op, left, right))
                    .map(Expr::Name)
            }
            _ => Err("分岐の条件にはMデバイス・AND・OR・NOTを指定してください".into()),
        }
    }

    fn validate(&self, expression: &Expr, written: &Devices) -> Result<()> {
        visit_operands(expression, &mut |name| {
            let device = address(name)?;
            if self.targets.contains(&device) && !written.contains(&device) {
                return Err(format!(
                    "{name}: すべての経路で代入される前に参照しています"
                ));
            }
            Ok(())
        })
    }

    fn lower(
        &mut self,
        statements: &[Statement],
        guard: Option<&str>,
        written: &mut Devices,
    ) -> Result<()> {
        for statement in statements {
            match statement {
                Statement::Assign(name, expression) => {
                    let device = address(name)?;
                    self.validate(expression, written)?;
                    let assignment = Statement::Assign(name.clone(), expression.clone());
                    if let Some(guard) = guard {
                        if !matches!((device.0, expression), ('D', Expr::Binary(Binary::Add, ..))) {
                            return Err(
                                "分岐内の代入にはDデバイスへのINT加算を指定してください".into()
                            );
                        }
                        self.statements.push(Statement::If(
                            Expr::Name(guard.into()),
                            vec![assignment],
                            Vec::new(),
                        ));
                    } else {
                        self.statements.push(assignment);
                    }
                    written.insert(device);
                }
                Statement::If(condition, yes, no) => {
                    self.validate(condition, written)?;
                    let condition = self.bool_operand(condition)?;
                    // Save branch decisions before processing either body.
                    let yes_condition = guard.map_or_else(
                        || condition.clone(),
                        |parent| {
                            Expr::binary(Binary::And, Expr::Name(parent.into()), condition.clone())
                        },
                    );
                    let yes_guard = self.save_bool(yes_condition)?;
                    let no_guard = if no.is_empty() {
                        None
                    } else {
                        let inverse = invert(condition);
                        let active = guard.map_or_else(
                            || inverse.clone(),
                            |parent| {
                                Expr::binary(
                                    Binary::And,
                                    Expr::Name(parent.into()),
                                    inverse.clone(),
                                )
                            },
                        );
                        Some(self.save_bool(active)?)
                    };
                    let mut written_yes = written.clone();
                    self.lower(yes, Some(&yes_guard), &mut written_yes)?;
                    if let Some(no_guard) = no_guard {
                        self.lower(no, Some(&no_guard), written)?;
                    }
                    written.retain(|device| written_yes.contains(device));
                }
                _ => return Err("ST図面生成は代入とIFに対応しています".into()),
            }
        }
        Ok(())
    }
}

fn program(xml: &mut String, name: &str, language: &str, body: &str) {
    write!(xml, r#"<Program name="{name}"><MainBody><BodyContent xsi:type="{language}">{body}</BodyContent></MainBody></Program>"#).unwrap();
}

/// Produce a three-program PLCopen XML trial from an ST body. The offsets are
/// explicit so the original and generated programs never share output devices.
pub fn generate_st_diagrams(source: &str, ld_offset: u32, fbd_offset: u32) -> Result<String> {
    let statements = syntax::st(source, &Default::default())?;
    if statements.is_empty() || statements.len() > 64 {
        return Err("ST試作では1〜64件の代入を指定してください".into());
    }
    let lowered;
    let statements = if statements.iter().any(|statement| {
        matches!(statement, Statement::If(condition, yes, no) if !simple_branch(condition, yes, no))
    }) {
        let mut targets = Devices::new();
        let mut reserved = Devices::new();
        collect_branch_devices(&statements, &mut targets, &mut reserved)?;
        let offsets = [0, ld_offset, fbd_offset];
        for &(area, number) in &targets {
            reserved.extend(offsets.iter().filter_map(|offset| {
                number.checked_add(*offset).map(|shifted| (area, shifted))
            }));
        }
        let mut lowering = BranchLowering { statements: Vec::new(), targets, reserved, offsets, next_m: 2000 };
        lowering.lower(&statements, None, &mut Devices::new())?;
        if lowering.statements.len() > 64 {
            return Err("変換後の代入が64件を超えています".into());
        }
        lowered = lowering.statements;
        &lowered
    } else {
        &statements
    };
    let mut assignments = Vec::new();
    for statement in statements {
        match statement {
            Statement::Assign(name, expression) => assignments.push((name, expression, None)),
            Statement::If(condition, yes, no) => {
                let (name, expression) = branch_add(yes)?;
                assignments.push((
                    name,
                    expression,
                    Some(Guard {
                        expr: condition,
                        inverted: false,
                    }),
                ));
                if !no.is_empty() {
                    // The branches are emitted as separate networks. Re-reading a
                    // BOOL device is safe here because the two branches write only D.
                    if !matches!(condition, Expr::Name(device) if address(device)?.0 == 'M') {
                        return Err("IF／ELSEの条件は単体のMデバイスを指定してください".into());
                    }
                    let (other_name, other_expression) = branch_add(no)?;
                    if address(name)? != address(other_name)? {
                        return Err("IF／ELSEの両枝には同じDデバイスを割り付けてください".into());
                    }
                    assignments.push((
                        other_name,
                        other_expression,
                        Some(Guard {
                            expr: condition,
                            inverted: true,
                        }),
                    ));
                }
            }
            _ => return Err("ST試作は順次代入に対応しています".into()),
        }
    }
    let targets = assignments
        .iter()
        .map(|(target, _, _)| address(target))
        .collect::<Result<BTreeSet<_>>>()?;
    let mut reserved = targets.clone();
    let mut written = BTreeSet::new();
    for (index, (target, expression, condition)) in assignments.iter().enumerate() {
        let mut validate = |name: &str| {
            let device = address(name)?;
            if targets.contains(&device) && !written.contains(&device) {
                return Err(format!("{name}: 代入前の出力デバイスを参照しています"));
            }
            reserved.insert(device);
            Ok(())
        };
        if let Some(condition) = condition {
            visit_operands(condition.expr, &mut validate)?;
        }
        visit_operands(expression, &mut validate)?;
        // Both arms read the device state at IF entry.
        let next_is_else = assignments
            .get(index + 1)
            .and_then(|(_, _, guard)| *guard)
            .is_some_and(|guard| guard.inverted);
        if !next_is_else {
            written.insert(address(target)?);
        }
    }

    let mut xml = String::from(
        r#"<?xml version="1.0" encoding="utf-8"?>
<Project xmlns="www.iec.ch/public/TC65SC65BWG7TF10" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" schemaVersion="1.000">
<FileHeader companyName="GX3 Simulator" productName="GX3 Simulator" productVersion="1.000" />
<ContentHeader name="StDiagramTrial" creationDateTime="2000-01-01T00:00:00Z" />
<Types><GlobalNamespace>"#,
    );
    program(
        &mut xml,
        "SourceTrial",
        "ST",
        &format!(
            "<ST>{}</ST>",
            source
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        ),
    );
    for (name, language, container, offset) in [
        ("LadderTrial", "LD", "Rung", ld_offset),
        ("FunctionTrial", "FBD", "Network", fbd_offset),
    ] {
        let mut remap = BTreeMap::new();
        for &(area, number) in &targets {
            let shifted = number
                .checked_add(offset)
                .ok_or("出力番地のオフセットが範囲外です")?;
            let shifted_name = format!("{area}{shifted}");
            if !reserved.insert((area, shifted)) {
                return Err(format!("{shifted_name}: 試走用の出力番地が重複します"));
            }
            remap.insert((area, number), shifted_name);
        }
        let mut diagram = String::new();
        for (index, &(target, expression, condition)) in assignments.iter().enumerate() {
            let device = address(target)?;
            let area = device.0;
            writeln!(diagram, r#"<{container} evaluationOrder="{}">"#, index + 1).unwrap();
            let mut network = Network {
                xml: &mut diagram,
                next: 0,
                remap: &remap,
            };
            if area == 'M'
                && !matches!(
                    expression,
                    Expr::Name(_) | Expr::Not(_) | Expr::Binary(Binary::And | Binary::Or, ..)
                )
            {
                return Err(format!(
                    "{target}: 試作のBOOL代入にはMデバイス・AND・OR・NOTを指定してください"
                ));
            }
            if language == "LD" {
                network.ladder(&remap[&device], expression, area, condition)
            } else if let Some(condition) = condition {
                network.enabled_add(&remap[&device], expression, condition)
            } else {
                network
                    .fbd_expr(expression, area)
                    .map(|wire| sink(network.xml, &remap[&device], wire))
            }
            .map_err(|error| format!("{language} 代入{} {target}: {error}", index + 1))?;
            writeln!(diagram, "</{container}>").unwrap();
        }
        program(&mut xml, name, language, &diagram);
    }
    xml.push_str(r#"</GlobalNamespace></Types><Instances><Configuration name="StDiagramTrial">"#);
    for (index, name) in ["SourceTrial", "LadderTrial", "FunctionTrial"]
        .into_iter()
        .enumerate()
    {
        write!(xml, r#"<Resource name="{name}File" resourceTypeName="prgFile"><AddData><Data name="http://www.mitsubishielectric.com/xml/ResourceExecutionType" handleUnknown="implementation"><ResourceExecutionType type="scan" /></Data></AddData><ProgramInstance name="{name}" typeName="pou" evaluationOrder="{}" /></Resource>"#, index + 1).unwrap();
    }
    xml.push_str("</Configuration></Instances></Project>\n");
    Ok(xml)
}
