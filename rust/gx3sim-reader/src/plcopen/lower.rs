use super::{
    structs::Shape,
    syntax::{Argument, Expr, Statement},
    Class, DeclType, Kind, Pou,
};
use crate::{device, Result};
use gx3sim_ir::plcopen::{Place, Step, Type, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

/// An array, a structure, or a part of one: rows of consecutive label cells.
#[derive(Clone)]
struct Aggregate {
    shape: Shape,
    first_row: i64,
}

struct Scope {
    id: usize,
    variables: BTreeMap<String, Place>,
    aggregates: BTreeMap<String, Aggregate>,
    instances: BTreeMap<String, String>,
}

pub(super) struct Lower<'a> {
    pous: &'a BTreeMap<String, Pou>,
    active: Vec<&'a str>,
    instances: BTreeMap<(usize, String), usize>,
    next_scope: usize,
    next_label: usize,
    budget: usize,
}

impl<'a> Lower<'a> {
    pub(super) fn new(pous: &'a BTreeMap<String, Pou>) -> Self {
        Self {
            pous,
            active: vec![],
            instances: BTreeMap::new(),
            next_scope: 0,
            next_label: 0,
            budget: 50_000,
        }
    }

    fn tick(&mut self) -> Result<()> {
        self.budget = self
            .budget
            .checked_sub(1)
            .ok_or("PLCopen XMLの実行計画が大きすぎます")?;
        Ok(())
    }

    fn new_scope(&mut self) -> usize {
        self.next_scope += 1;
        self.next_scope
    }

    fn cell(&mut self, ty: Type) -> Place {
        self.next_label += 1;
        Place {
            name: format!("_lid/0/{}", self.next_label),
            ty,
        }
    }

    fn frame(&self, pou: &Pou, id: usize) -> Result<Scope> {
        let mut frame = Scope {
            id,
            variables: BTreeMap::new(),
            aggregates: BTreeMap::new(),
            instances: BTreeMap::new(),
        };
        let mut next_array_row = pou.declarations.len() as i64 + 1;
        for (index, decl) in pou.declarations.iter().enumerate() {
            match &decl.ty {
                DeclType::Scalar(ty) => {
                    frame.variables.insert(
                        decl.name.clone(),
                        Place {
                            name: format!("_lid/{id}/{}", index + 1),
                            ty: *ty,
                        },
                    );
                }
                DeclType::Array { .. } | DeclType::Struct(_) => {
                    let shape = Shape::of(&decl.ty).ok_or("配列か構造体が必要です")?;
                    let first_row = next_array_row;
                    next_array_row += i64::from(shape.size());
                    frame.aggregates.insert(decl.name.clone(), Aggregate { shape, first_row });
                }
                DeclType::Fb(name)
                    if pou.kind != Kind::Function
                        && self.pous.get(name).is_some_and(|p| p.kind == Kind::Fb) =>
                {
                    frame.instances.insert(decl.name.clone(), name.clone());
                }
                DeclType::Fb(name) => return Err(format!("{}: 未対応のFB宣言 {name}", pou.name)),
            }
        }
        Ok(frame)
    }

    pub(super) fn program(&mut self, pou: &'a Pou) -> Result<Vec<Step>> {
        let id = self.new_scope();
        let mut frame = self.frame(pou, id)?;
        let mut steps = Vec::new();
        self.body(pou, &mut frame, &mut steps)?;
        Ok(steps)
    }

    fn body(&mut self, pou: &'a Pou, frame: &mut Scope, steps: &mut Vec<Step>) -> Result<()> {
        if self.active.len() >= 16 || self.active.contains(&pou.name.as_str()) {
            return Err(format!("{}: 再帰呼出しまたは深すぎる呼出し", pou.name));
        }
        for decl in &pou.declarations {
            if decl.class == Class::Temp
                || (pou.kind == Kind::Function && decl.class != Class::Input)
            {
                let place = frame.variables[&decl.name].clone();
                let initial = match place.ty {
                    Type::Bool => Value::Bool(false),
                    Type::Int => Value::Int(0),
                    Type::Dint => Value::Dint(0),
                    Type::Real => Value::Real(0.0),
                };
                steps.push(Step::Assign {
                    target: place,
                    value: initial,
                });
            }
        }
        self.active.push(&pou.name);
        let result = self.statements(&pou.body, frame, steps);
        self.active.pop();
        result.map_err(|error| format!("{}: {error}", pou.name))
    }

    fn statements(
        &mut self,
        source: &[Statement],
        frame: &mut Scope,
        steps: &mut Vec<Step>,
    ) -> Result<()> {
        let input_types = self.diagram_input_types(source, frame)?;
        for statement in source {
            self.tick()?;
            match statement {
                Statement::Assign(name, Expr::Name(source))
                    if Self::whole(frame, name)?.is_some() || Self::whole(frame, source)?.is_some() =>
                {
                    match (Self::whole(frame, name)?, Self::whole(frame, source)?) {
                        (Some(target), Some(from)) if target.shape == from.shape => {
                            self.copy(frame.id, &from, frame.id, &target, steps)?;
                        }
                        _ => return Err(format!("{name}: 代入先と {source} の型・添字範囲が一致しません")),
                    }
                }
                Statement::Assign(name, expr) => {
                    let value = self.value(expr, frame, steps)?;
                    self.store(frame, name, value, steps)?;
                }
                // Only an IN_OUT pin can take a whole array or structure, by its name.
                Statement::DiagramSource(_, Expr::Name(name)) if Self::whole(frame, name)?.is_some() => {}
                Statement::DiagramSource(wire, expr) => {
                    let value = match (expr, input_types.get(wire.as_str())) {
                        (Expr::Name(name), Some(&ty)) => {
                            Value::Read(Self::wired_place(frame, name, ty)?)
                        }
                        _ => self.value(expr, frame, steps)?,
                    };
                    self.store(frame, wire, value, steps)?;
                }
                Statement::DiagramSink(name, expr) => {
                    let value = self.value(expr, frame, steps)?;
                    let target = Self::wired_place(frame, name, value.ty()?)?;
                    if target.ty != value.ty()? {
                        return Err(format!("{name}: 代入先と値の型が一致しません"));
                    }
                    steps.push(Step::Assign { target, value });
                }
                Statement::If(cond, yes, no) => {
                    let condition = self.value(cond, frame, steps)?;
                    if condition.ty()? != Type::Bool {
                        return Err("条件には BOOL が必要です".into());
                    }
                    let (mut yes_steps, mut no_steps) = (vec![], vec![]);
                    self.statements(yes, frame, &mut yes_steps)?;
                    self.statements(no, frame, &mut no_steps)?;
                    steps.push(Step::If {
                        condition,
                        yes: yes_steps,
                        no: no_steps,
                    });
                }
                Statement::Call(target, params) => {
                    self.call(target, params, frame, steps, false)?;
                }
                Statement::BlockType(instance, expected) => {
                    if frame.instances.get(instance) != Some(expected) {
                        return Err(format!(
                            "FBインスタンス {instance} の宣言型が {expected} と一致しません"
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    fn diagram_input_types<'s>(
        &self,
        source: &'s [Statement],
        frame: &Scope,
    ) -> Result<BTreeMap<&'s str, Type>> {
        // Capture each device where its source is evaluated, using its connected pin type.
        let raw_sources = source
            .iter()
            .filter_map(|statement| match statement {
                Statement::DiagramSource(wire, Expr::Name(name))
                    if !frame.variables.contains_key(name) && device::parse(name).is_some() =>
                {
                    Some((wire.as_str(), name.as_str()))
                }
                _ => None,
            })
            .collect::<BTreeMap<_, _>>();
        let mut types = BTreeMap::new();
        if raw_sources.is_empty() {
            return Ok(types);
        }
        let mut pending = source.iter().rev().collect::<Vec<_>>();
        while let Some(statement) = pending.pop() {
            let (name, args) = match statement {
                Statement::Call(name, args) => (name, args),
                Statement::If(_, yes, no) => {
                    pending.extend(no.iter().rev());
                    pending.extend(yes.iter().rev());
                    continue;
                }
                _ => continue,
            };
            let callee = self.pous.get(frame.instances.get(name).unwrap_or(name));
            for arg in args {
                let Argument::Input(Some(pin), Expr::Name(wire)) = arg else {
                    continue;
                };
                let Some(device) = raw_sources.get(wire.as_str()) else {
                    continue;
                };
                let ty = if let Some(pou) = callee {
                    pou.declarations.iter().find_map(|decl| match decl.ty {
                        DeclType::Scalar(ty) if decl.class == Class::Input && decl.name == *pin => {
                            Some(ty)
                        }
                        _ => None,
                    })
                } else if let Some((_, ty)) = super::syntax::diagram_operator(name) {
                    Some(ty)
                } else if name == "NOT" {
                    Some(Type::Bool)
                } else if matches!(name.as_str(), "MOVE" | "MOV") {
                    Some(Type::Int)
                } else {
                    None
                };
                if let Some(ty) = ty {
                    if types
                        .insert(wire.as_str(), ty)
                        .is_some_and(|previous| previous != ty)
                    {
                        return Err(format!(
                            "回路の同一デバイス結線 {device} に異なる型の端子が接続されています"
                        ));
                    }
                }
            }
        }
        Ok(types)
    }

    fn wired_place(frame: &Scope, name: &str, ty: Type) -> Result<Place> {
        let mut place = Self::place(frame, name)?;
        if !frame.variables.contains_key(name)
            && device::parse(name).is_some()
            && matches!(ty, Type::Dint | Type::Real)
        {
            if place.ty != Type::Int {
                return Err(format!("{name}: {ty:?} にはワードデバイスが必要です"));
            }
            place.ty = ty;
        }
        Ok(place)
    }

    /// The rows of `LABEL[1].MEMBER`. None: not an array or a structure.
    fn part(frame: &Scope, name: &str) -> Result<Option<Aggregate>> {
        let (label, path) = name.split_at(name.find(['[', '.']).unwrap_or(name.len()));
        let Some(root) = frame.aggregates.get(label) else {
            return if path.is_empty() {
                Ok(None)
            } else {
                Err(format!("{name}: 未宣言の配列または構造体 {label}"))
            };
        };
        let (row, shape) = root.shape.follow(name, path)?;
        Ok(Some(Aggregate {
            shape: shape.clone(),
            first_row: root.first_row + i64::from(row),
        }))
    }

    /// Like `part`, for an operand that names more than one elementary value.
    fn whole(frame: &Scope, name: &str) -> Result<Option<Aggregate>> {
        Ok(Self::part(frame, name)?.filter(|part| !matches!(part.shape, Shape::Scalar(_))))
    }

    fn place(frame: &Scope, name: &str) -> Result<Place> {
        if let Some(place) = frame.variables.get(name) {
            return Ok(place.clone());
        }
        if let Some(part) = Self::part(frame, name)? {
            let Shape::Scalar(ty) = part.shape else {
                return Err(format!("{name}: 配列・構造体の全体はここでは使えません"));
            };
            return Ok(Place {
                name: format!("_lid/{}/{}", frame.id, part.first_row),
                ty,
            });
        }
        let device =
            device::parse(name).ok_or_else(|| format!("未宣言の変数またはデバイス {name}"))?;
        Ok(Place {
            name: device.name(),
            ty: if device.bit { Type::Bool } else { Type::Int },
        })
    }

    fn store(
        &mut self,
        frame: &mut Scope,
        name: &str,
        value: Value,
        steps: &mut Vec<Step>,
    ) -> Result<()> {
        self.tick()?;
        let ty = value.ty()?;
        if name.starts_with('$') && !frame.variables.contains_key(name) {
            frame.variables.insert(name.to_owned(), self.cell(ty));
        }
        let target = Self::place(frame, name)?;
        if target.ty != ty {
            return Err(format!("{name}: 代入先と値の型が一致しません"));
        }
        steps.push(Step::Assign { target, value });
        Ok(())
    }

    fn capture(&mut self, value: Value, steps: &mut Vec<Step>) -> Result<Value> {
        self.tick()?;
        let target = self.cell(value.ty()?);
        steps.push(Step::Assign {
            target: target.clone(),
            value,
        });
        Ok(Value::Read(target))
    }

    fn value(&mut self, source: &Expr, frame: &mut Scope, steps: &mut Vec<Step>) -> Result<Value> {
        self.tick()?;
        Ok(match source {
            Expr::Bool(value) => Value::Bool(*value),
            Expr::Int(value) => Value::Int(*value),
            Expr::Name(name) => Value::Read(Self::place(frame, name)?),
            Expr::Not(value) => Value::Not(Box::new(self.value(value, frame, steps)?)),
            Expr::Binary(op, left, right) => {
                let left = self.value(left, frame, steps)?;
                // A function in the right operand can change the left operand's device.
                let left = if contains_call(right) {
                    self.capture(left, steps)?
                } else {
                    left
                };
                Value::Binary(
                    *op,
                    Box::new(left),
                    Box::new(self.value(right, frame, steps)?),
                )
            }
            Expr::Call(name, args) => self
                .call(name, args, frame, steps, true)?
                .ok_or_else(|| format!("{name}: 戻り値がありません"))?,
        })
    }

    fn call(
        &mut self,
        target: &str,
        args: &[Argument],
        caller: &mut Scope,
        steps: &mut Vec<Step>,
        expression: bool,
    ) -> Result<Option<Value>> {
        if (super::syntax::diagram_operator(target).is_some() || matches!(target, "MOVE" | "MOV" | "NOT"))
            && !self.pous.contains_key(target)
            && !caller.instances.contains_key(target)
        {
            return self.builtin(target, args, caller, steps, expression);
        }
        let ty = caller
            .instances
            .get(target)
            .map(String::as_str)
            .unwrap_or(target);
        let pou = self
            .pous
            .get(ty)
            .ok_or_else(|| format!("未定義の呼出し先 {target}"))?;
        if (pou.kind == Kind::Fb && (!caller.instances.contains_key(target) || expression))
            || pou.kind == Kind::Program
        {
            return Err(format!("無効な呼出し {target}"));
        }
        let id = if pou.kind == Kind::Fb {
            let key = (caller.id, target.to_owned());
            if let Some(&id) = self.instances.get(&key) {
                id
            } else {
                let id = self.new_scope();
                self.instances.insert(key, id);
                id
            }
        } else {
            self.new_scope()
        };
        let mut callee = self.frame(pou, id)?;
        let inputs = pou
            .declarations
            .iter()
            .filter(|decl| matches!(decl.class, Class::Input | Class::InOut))
            .collect::<Vec<_>>();
        let mut next = 0;
        let mut fed = BTreeSet::new();
        let mut outputs = BTreeMap::new();
        let mut input_values = Vec::new();
        let mut aggregate_ports = Vec::new();
        let mut inout_rows = Vec::new();
        for arg in args {
            match arg {
                Argument::Input(pin, value) | Argument::InOut(pin, value) => {
                    let decl = if let Some(pin) = pin {
                        inputs.iter().find(|decl| &decl.name == pin).copied()
                    } else {
                        let decl = inputs.get(next).copied();
                        next += 1;
                        decl
                    }
                    .ok_or_else(|| format!("{target}: 未定義の入力ピン {pin:?}"))?;
                    if !fed.insert(decl.name.as_str()) {
                        return Err(format!("{target}: 入力ピン {} が重複しています", decl.name));
                    }
                    let wired = matches!(arg, Argument::InOut(..));
                    let value = if decl.class == Class::InOut {
                        let Expr::Name(actual) = value else {
                            return Err(format!("{target}: VAR_IN_OUT {} には書込み可能な変数が必要です", decl.name));
                        };
                        if actual.starts_with('$') {
                            return Err(format!("{target}: {} はIN_OUT用の結線で接続してください", decl.name));
                        }
                        let part = Self::part(caller, actual)?;
                        if let Some(part) = &part {
                            let rows = part.first_row..part.first_row + i64::from(part.shape.size());
                            if inout_rows
                                .iter()
                                .any(|used: &Range<i64>| used.start < rows.end && rows.start < used.end)
                            {
                                return Err(format!("{target}: VAR_IN_OUT {} の {actual} は、ほかのVAR_IN_OUTと重なっています", decl.name));
                            }
                            inout_rows.push(rows);
                        }
                        if let Some(formal) = callee.aggregates.get(&decl.name) {
                            let part = part.ok_or_else(|| {
                                format!("{target}: VAR_IN_OUT {} には配列か構造体のラベルが必要です", decl.name)
                            })?;
                            if part.shape != formal.shape {
                                return Err(format!("{target}: VAR_IN_OUT {} と {actual} の要素型・添字範囲が一致しません", decl.name));
                            }
                            aggregate_ports.push((part, formal.clone()));
                            continue;
                        }
                        let wired_type = if wired {
                            let DeclType::Scalar(ty @ (Type::Bool | Type::Int | Type::Dint | Type::Real)) = decl.ty else {
                                return Err(format!("{target}: {} はBOOL・INT・DINT・REAL型のVAR_IN_OUT端子が必要です", decl.name));
                            };
                            Some(ty)
                        } else {
                            None
                        };
                        outputs.insert(decl.name.as_str(), (actual, wired_type));
                        match wired_type {
                            Some(ty) => {
                                let place = Self::wired_place(caller, actual, ty)?;
                                if place.ty != ty {
                                    return Err(format!("{target}: VAR_IN_OUT {} と {actual} の型が一致しません", decl.name));
                                }
                                Value::Read(place)
                            }
                            None => self.value(value, caller, steps)?,
                        }
                    } else {
                        if wired {
                            return Err(format!("{target}: {} はVAR_IN_OUT端子ではありません", decl.name));
                        }
                        self.value(value, caller, steps)?
                    };
                    let value = self.capture(value, steps)?;
                    input_values.push((&decl.name, value));
                }
                Argument::Output(pin, actual) => {
                    let pin = pin.as_str();
                    if !pou.declarations.iter().any(|decl| {
                        decl.name == pin && matches!(decl.class, Class::Output | Class::Result)
                    }) || outputs.insert(pin, (actual, None)).is_some()
                    {
                        return Err(format!("{target}: 未定義または重複した出力ピン {pin}"));
                    }
                }
            }
        }
        if fed.len() != inputs.len() {
            return Err(format!("{target}: 接続されていない入力ピンがあります"));
        }
        for (name, value) in input_values {
            self.store(&mut callee, name, value, steps)?;
        }
        for (actual, formal) in &aggregate_ports {
            self.copy(caller.id, actual, callee.id, formal, steps)?;
        }
        self.body(pou, &mut callee, steps)?;
        for (actual, formal) in &aggregate_ports {
            self.copy(callee.id, formal, caller.id, actual, steps)?;
        }
        // Read all outputs before changing their actual destinations.
        let output_values = outputs
            .into_iter()
            .map(|(pin, actual)| {
                let value = self.capture(Value::Read(Self::place(&callee, pin)?), steps)?;
                Ok((actual, value))
            })
            .collect::<Result<Vec<_>>>()?;
        for ((actual, wired_type), value) in output_values {
            if let Some(ty) = wired_type {
                self.tick()?;
                let target = Self::wired_place(caller, actual, ty)?;
                steps.push(Step::Assign { target, value });
            } else {
                self.store(caller, actual, value, steps)?;
            }
        }
        Ok(pou
            .declarations
            .iter()
            .find(|decl| decl.class == Class::Result)
            .map(|decl| Self::place(&callee, &decl.name).map(Value::Read))
            .transpose()?)
    }

    /// Copy between two parts of the same shape.
    fn copy(
        &mut self,
        source_scope: usize,
        source: &Aggregate,
        target_scope: usize,
        target: &Aggregate,
        steps: &mut Vec<Step>,
    ) -> Result<()> {
        self.budget = usize::try_from(source.shape.size())
            .ok()
            .and_then(|size| self.budget.checked_sub(size))
            .ok_or("PLCopen XMLの実行計画が大きすぎます")?;
        let mut leaves = Vec::new();
        source.shape.leaves(&mut leaves);
        for (offset, ty) in (0..).zip(leaves) {
            steps.push(Step::Assign {
                target: Place {
                    name: format!("_lid/{target_scope}/{}", target.first_row + offset),
                    ty,
                },
                value: Value::Read(Place {
                    name: format!("_lid/{source_scope}/{}", source.first_row + offset),
                    ty,
                }),
            });
        }
        Ok(())
    }

    fn builtin(
        &mut self,
        name: &str,
        args: &[Argument],
        frame: &mut Scope,
        steps: &mut Vec<Step>,
        expression: bool,
    ) -> Result<Option<Value>> {
        let operator = super::syntax::diagram_operator(name);
        let inputs: &[&str] = if operator.is_some() {
            &["IN1", "IN2"]
        } else {
            &["IN"]
        };
        let mut values = BTreeMap::new();
        let mut output = None;
        let mut next = 0;
        for arg in args {
            match arg {
                Argument::Input(pin, value) => {
                    let pin = if let Some(pin) = pin {
                        inputs.iter().copied().find(|input| pin == input)
                    } else {
                        let pin = inputs.get(next).copied();
                        next += 1;
                        pin
                    }
                    .ok_or_else(|| format!("{name}: 未定義の入力ピン {pin:?}"))?;
                    let value = self.value(value, frame, steps)?;
                    let value = self.capture(value, steps)?;
                    if values.insert(pin, value).is_some() {
                        return Err(format!("{name}: 入力ピン {pin} が重複しています"));
                    }
                }
                Argument::Output(pin, actual) if matches!(pin.as_str(), "OUT") || pin == name => {
                    if output.replace(actual).is_some() {
                        return Err(format!("{name}: 出力ピンが重複しています"));
                    }
                }
                Argument::Output(pin, _) => return Err(format!("{name}: 未定義の出力ピン {pin}")),
                Argument::InOut(..) => return Err(format!("{name}: VAR_IN_OUT端子がありません")),
            }
        }
        let mut take = |pin| {
            values
                .remove(pin)
                .ok_or_else(|| format!("{name}: 入力 {pin} がありません"))
        };
        let result = if let Some((op, ty)) = operator {
            let left = take("IN1")?;
            let right = take("IN2")?;
            if left.ty()? != ty || right.ty()? != ty {
                return Err(format!("{name} の入力には {ty:?} が必要です"));
            }
            Value::Binary(op, Box::new(left), Box::new(right))
        } else if name == "NOT" {
            Value::Not(Box::new(take("IN")?))
        } else {
            take("IN")?
        };
        if let Some(output) = output {
            self.store(frame, output, result.clone(), steps)?;
        } else if !expression {
            return Err(format!("{name}: 出力が接続されていません"));
        }
        Ok(Some(result))
    }
}

fn contains_call(expr: &Expr) -> bool {
    match expr {
        Expr::Call(..) => true,
        Expr::Binary(_, left, right) => contains_call(left) || contains_call(right),
        Expr::Not(inner) => contains_call(inner),
        _ => false,
    }
}
