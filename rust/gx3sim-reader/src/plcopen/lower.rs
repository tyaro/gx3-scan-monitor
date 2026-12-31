use super::{
    cells::{any_overlap, operand_bit, overlap, whole_rows, Cells, Rows},
    globals::{points, Assigned, Globals},
    order::{self, Read, Site},
    structs::Shape,
    syntax::{self, Argument, Expr, Statement},
    Class, Decl, DeclType, Kind, Pou,
};
use crate::{device, Result};
use gx3sim_ir::plcopen::{Binary, Element, Index, Place, Step, Type, Value};
use std::collections::{BTreeMap, BTreeSet};

/// An array, a structure, or a part of one.
#[derive(Clone)]
struct Aggregate {
    cells: Cells,
    shape: Shape,
    /// Its first value in the label.
    row: i64,
}

/// An operand of a scope: an elementary value, an array or a structure. With `indexes`, `row`
/// is that of the first elements, and each index moves it by its stride.
#[derive(Clone)]
struct Located {
    name: String,
    cells: Cells,
    shape: Shape,
    row: i64,
    indexes: Vec<Index>,
}

impl Located {
    fn element(&self, offset: i64, ty: Type) -> Element {
        let row = self.row + offset;
        let bits = self.cells.bit(row).is_some();
        // A row, or a bit of one.
        let place = |row: i64| {
            let (_, own) = self.cells.at(row);
            self.cells.bit(row).map_or(own, |bit| own * 16 + i64::from(bit))
        };
        let first_row = place(row);
        // The members of a structure can lie different distances apart from one element to the next.
        let stride = |index: &Index| match index.count {
            0 | 1 => 0,
            _ => place(row + index.stride) - first_row,
        };
        let indexes = self.indexes.iter().map(|index| Index { stride: stride(index), ..index.clone() }).collect();
        Element { name: self.name.clone(), table: self.cells.at(row).0.to_owned(), first_row, bits, ty, indexes }
    }

    /// Every row it can name.
    fn reach(&self) -> Vec<Rows> {
        match &self.cells {
            Cells::Leaves(leaves) if !self.indexes.is_empty() => self.cells.rows(0, leaves.len() as u32),
            _ => self.cells.rows(self.row, self.shape.size()),
        }
    }

    /// Whether a copy between the two, which have the same shape, would read what it has written.
    fn lies_across(&self, other: &Self) -> bool {
        if self.cells.internal() || other.cells.internal() || self.cells.same_or_apart(&other.cells) {
            return false;
        }
        let same = self.indexes.is_empty()
            && other.indexes.is_empty()
            && (0..i64::from(self.shape.size())).all(|row| self.cells.name(self.row + row) == other.cells.name(other.row + row));
        !same && any_overlap(&self.reach(), &other.reach())
    }

    fn read(&self, offset: i64, ty: Type) -> Value {
        if self.indexes.is_empty() {
            Value::Read(self.place(offset, ty))
        } else {
            Value::Element(Box::new(self.element(offset, ty)))
        }
    }

    fn write(&self, offset: i64, ty: Type, value: Value) -> Step {
        if self.indexes.is_empty() {
            Step::Assign { target: self.place(offset, ty), value }
        } else {
            Step::AssignElement { target: self.element(offset, ty), value }
        }
    }

    fn place(&self, offset: i64, ty: Type) -> Place {
        Place { name: self.cells.name(self.row + offset), ty }
    }
}

impl Aggregate {
    fn rows(&self) -> Vec<Rows> {
        self.cells.rows(self.row, self.shape.size())
    }
}

/// Where an FB writes an output or a VAR_IN_OUT back.
enum Destination<'e> {
    Name(&'e str),
    Element(Element),
}

struct Scope {
    id: usize,
    variables: BTreeMap<String, Place>,
    aggregates: BTreeMap<String, Aggregate>,
    instances: BTreeMap<String, String>,
    /// The inputs of a macro type FB whose argument is a bit of a word: the word and its bit.
    bits: BTreeMap<String, (Place, u8)>,
    /// The inputs of a macro type FB that are an output of an FB instance itself, not a copy.
    read_only: BTreeSet<String>,
    /// The wires of a diagram that start at a whole array or structure.
    whole_sources: BTreeSet<String>,
}

pub(super) struct Lower<'a> {
    pous: &'a BTreeMap<String, Pou>,
    /// What every frame can name besides its own labels.
    globals: Scope,
    active: Vec<&'a str>,
    instances: BTreeMap<(usize, String), usize>,
    next_scope: usize,
    next_label: usize,
    budget: usize,
    /// The rows that keep their values over a CPU restart.
    pub(super) retained: Vec<gx3sim_ir::LabelKey>,
}

/// More than the label area of any CPU.
const MAX_RETAINED: u64 = 1 << 20;

impl<'a> Lower<'a> {
    pub(super) fn new(pous: &'a BTreeMap<String, Pou>, globals: &Globals) -> Result<Self> {
        // The first scope, but only when there are global labels.
        let scope = usize::from(!globals.declarations.is_empty());
        let mut shared = Self::scope(scope, &globals.declarations, |name| Err(format!("未対応の型 {name}")))?;
        for (name, assigned) in &globals.addresses {
            let cells = match (assigned, shared.aggregates.get(name)) {
                (Assigned::Whole(own, step), _) => Cells::Run { table: own.area.clone(), first: own.first, step: *step },
                (Assigned::Members(members), Some(own)) => own.cells.assigned(members),
                _ => return Err(format!("{name}: 番地の割付が不正です")),
            };
            if let Some(place) = shared.variables.get_mut(name) {
                place.name = if let Assigned::Whole(own, _) = assigned { own.operand() } else { cells.name(0) };
            }
            if let Some(own) = shared.aggregates.get_mut(name) {
                own.cells = cells;
            }
        }
        let mut retained = Vec::new();
        retain(&mut retained, scope, &globals.declarations, &shared)?;
        Ok(Self {
            pous,
            globals: shared,
            active: vec![],
            instances: BTreeMap::new(),
            next_scope: scope,
            next_label: 0,
            budget: 50_000,
            retained,
        })
    }

    /// Where the trial keeps every elementary value of the global labels in `names`, which gives
    /// the name as declared of each.
    pub(super) fn global_leaves(&self, names: &BTreeMap<String, String>) -> Vec<(String, Place)> {
        let mut leaves = Vec::new();
        for (name, declared) in names {
            if let Some(place) = self.globals.variables.get(name) {
                leaves.push((declared.clone(), place.clone()));
            } else if let Some(own) = self.globals.aggregates.get(name) {
                let mut rows = Vec::new();
                own.shape.named_leaves(declared.clone(), 0, &mut rows);
                leaves.extend(rows.into_iter().map(|(name, row, ty)| {
                    (name, Place { name: own.cells.name(i64::from(row)), ty })
                }));
            }
        }
        leaves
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

    /// The scope of an FB instance in the scope `owner`.
    fn instance(&mut self, owner: usize, name: &str, pou: &Pou) -> Result<usize> {
        let key = (owner, name.to_owned());
        if let Some(&id) = self.instances.get(&key) {
            return Ok(id);
        }
        let id = self.new_scope();
        self.instances.insert(key, id);
        let own = Self::scope(id, &pou.declarations, |_| Ok(()))?;
        retain(&mut self.retained, id, &pou.declarations, &own)?;
        Ok(id)
    }

    fn frame(&mut self, pou: &Pou, id: usize) -> Result<Scope> {
        let mut frame = Self::scope(id, &pou.declarations, |name| {
            let known = pou.kind != Kind::Function && self.pous.get(name).is_some_and(|p| p.kind == Kind::Fb);
            known.then_some(()).ok_or_else(|| format!("{}: 未対応のFB宣言 {name}", pou.name))
        })?;
        // No label of the POU has the name of a global one.
        let Scope { variables, aggregates, .. } = &self.globals;
        frame.variables.extend(variables.iter().map(|(name, place)| (name.clone(), place.clone())));
        frame.aggregates.extend(aggregates.iter().map(|(name, own)| (name.clone(), own.clone())));
        // The outputs of the FBs its body reads them from, by names such as `UNIT.DEST`.
        let mut named = syntax::Named::default();
        syntax::named(&pou.body, &mut named);
        for (name, ty) in frame.instances.clone().into_iter().filter(|(name, _)| named.labels.contains(name.as_str())) {
            let pous = self.pous;
            let fb = pous.get(&ty).ok_or_else(|| format!("{}: 未対応のFB宣言 {ty}", pou.name))?;
            let mut own = Self::scope(self.instance(id, &name, fb)?, &fb.declarations, |_| Ok(()))?;
            for decl in fb.declarations.iter().filter(|decl| decl.class == Class::Output) {
                let path = format!("{name}.{}", decl.name);
                let read = |found: &&&str| found.strip_prefix(&path).is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '[']));
                if pou.language != "ST" && fb.macro_type && named.paths.iter().any(|found| read(&found)) {
                    let mut wires = Vec::new();
                    output_wires(&pou.body, &name, &decl.name, &mut wires);
                    // A pin whose wire leads nowhere is the same as one without a wire.
                    let used = |wire: &str| {
                        let mut sinks = Vec::new();
                        wire_sinks(&pou.body, wire, &mut sinks);
                        !sinks.is_empty()
                    };
                    if wires.iter().any(|wire| used(wire) && Self::own_sink(pou, fb, decl, wire, &frame).is_none()) {
                        return Err(format!(
                            "{}: {path}: 端子にも結んだ、マクロ型のFBの出力をインスタンスから読む形は、LDで数値の出力を変数1つに結ぶときだけに対応しています",
                            pou.name
                        ));
                    }
                }
                if let Some(place) = own.variables.remove(&decl.name) {
                    frame.variables.insert(path, place);
                } else if let Some(part) = own.aggregates.remove(&decl.name) {
                    frame.aggregates.insert(path, part);
                }
            }
        }
        Ok(frame)
    }

    fn scope(id: usize, declarations: &[Decl], check_fb: impl Fn(&str) -> Result<()>) -> Result<Scope> {
        let mut frame = Scope {
            id,
            variables: BTreeMap::new(),
            aggregates: BTreeMap::new(),
            bits: BTreeMap::new(),
            read_only: BTreeSet::new(),
            whole_sources: BTreeSet::new(),
            instances: BTreeMap::new(),
        };
        let mut next_array_row = declarations.len() as i64 + 1;
        for (index, decl) in declarations.iter().enumerate() {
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
                    let cells = Cells::Run { table: format!("_lid/{id}"), first: next_array_row, step: 1 };
                    next_array_row += i64::from(shape.size());
                    frame.aggregates.insert(decl.name.clone(), Aggregate { cells, shape, row: 0 });
                }
                DeclType::Fb(name) => {
                    check_fb(name)?;
                    frame.instances.insert(decl.name.clone(), name.clone());
                }
            }
        }
        Ok(frame)
    }

    pub(super) fn program(&mut self, pou: &'a Pou) -> Result<Vec<Step>> {
        let id = self.new_scope();
        let mut frame = self.frame(pou, id)?;
        retain(&mut self.retained, id, &pou.declarations, &frame)?;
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
                    Type::Word => Value::Word(0),
                    Type::Dint => Value::Dint(0),
                    Type::Real => Value::Real(0.0),
                };
                steps.push(Step::Assign {
                    target: place,
                    value: initial,
                });
            }
        }
        if pou.language != "ST" {
            let mut named = syntax::Named::default();
            syntax::named(&pou.body, &mut named);
            if let Some(name) = named.labels.iter().find(|name| Self::indexed(frame, name).is_some()) {
                return Err(format!("{}: {name}: Z で修飾したデバイスは、ST の中だけに書けます", pou.name));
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
        let mut fed = BTreeSet::new();
        fed_wires(source, &mut fed);
        for statement in source {
            self.tick()?;
            if let Statement::Assign(name, _)
            | Statement::DiagramSink(name, _)
            | Statement::AssignElement(syntax::Element { path: name, .. }, _)
            | Statement::For { control: name, .. } = statement
            {
                Self::writable(frame, name)?;
            }
            match statement {
                Statement::Assign(name, source) if Self::bit(frame, name).is_some() => {
                    let target = self.value(&Expr::Name(name.clone()), frame, steps)?;
                    self.assign_bit(name, target, source, frame, steps)?;
                }
                Statement::Assign(name, source) => {
                    let target = Self::whole(frame, name)?.map(|part| Self::fixed(name, part));
                    if !self.assign_whole(name, target, source, frame, steps)? {
                        let value = match Self::place(frame, name) {
                            Ok(target) => self.assigned(source, &target, frame, steps)?,
                            // `store` makes the wires of a diagram.
                            Err(_) => self.value(source, frame, steps)?,
                        };
                        self.store(frame, name, value, steps)?;
                    }
                }
                Statement::AssignElement(element, source) => {
                    // The value comes first, and a function in it can change what an index reads.
                    if contains_call(source) && element.indexes.iter().any(|index| !matches!(index, Expr::Name(_))) {
                        return Err(format!(
                            "{}: 計算した添字の要素に、関数の呼出しを含む値は代入できません",
                            element.path
                        ));
                    }
                    if Self::bit(frame, &element.path).is_some() {
                        let target = self.value(&Expr::Element(element.clone()), frame, steps)?;
                        self.assign_bit(&element.path, target, source, frame, steps)?;
                        continue;
                    }
                    let target = self.locate(element, frame)?;
                    let Shape::Scalar(ty) = target.shape else {
                        self.assign_whole(&element.path, Some(target), source, frame, steps)?;
                        continue;
                    };
                    let value = self.typed(source, ty, frame, steps)?;
                    if value.ty()? != ty {
                        return Err(format!("{}: 代入先と値の型が一致しません", element.path));
                    }
                    steps.push(target.write(0, ty, value));
                }
                Statement::For { control, first, last, step, body } => {
                    let target = frame
                        .variables
                        .get(control)
                        .filter(|place| place.ty == Type::Int)
                        .cloned()
                        .ok_or_else(|| format!("{control}: FOR の制御変数には INT のラベルが必要です"))?;
                    // Whether a GX3 reads the register again for every pass has not been compared.
                    let mut named = syntax::Named::default();
                    let ends = [last, step].map(|end| Statement::Assign(String::new(), end.clone()));
                    syntax::named(&ends, &mut named);
                    if let Some(name) = named.labels.into_iter().find(|name| Self::indexed(frame, name).is_some()) {
                        return Err(format!("{name}: FOR の終わりの値と BY に、Z で修飾したデバイスは書けません"));
                    }
                    if contains_call(last) {
                        return Err("FOR の終わりの値に書いた関数の呼出しは未対応です".into());
                    }
                    // GX Works3 copies an array element to a temporary before the body, and reads a
                    // plain variable again after it. A member has not been compared.
                    let step_kept = matches!(step, Expr::Name(name) if name.contains('['));
                    if !matches!(step, Expr::Number { .. } | Expr::Int(_) | Expr::Name(_))
                        || matches!(step, Expr::Name(name) if name.contains('.'))
                    {
                        return Err("FOR の BY には、定数・変数・添字が定数の配列の要素を書いてください".into());
                    }
                    let mut int = |source, steps: &mut _| {
                        let value = self.value(source, frame, steps)?;
                        if value.ty()? != Type::Int {
                            return Err(format!("{control}: FOR の範囲には INT が必要です"));
                        }
                        Ok(value)
                    };
                    let (first, last, step) = (int(first, steps)?, int(last, steps)?, int(step, steps)?);
                    let mut inner = Vec::new();
                    self.statements(body, frame, &mut inner)?;
                    steps.push(Step::For { control: target, first, last, step, step_kept, body: inner });
                }
                Statement::Exit => steps.push(Step::Exit),
                Statement::Case(selector, arms, otherwise) => {
                    let selector = self.value(selector, frame, steps)?;
                    if selector.ty()? != Type::Int {
                        return Err("CASE で選ぶ値には INT が必要です".into());
                    }
                    let mut inner = Vec::new();
                    for (ranges, body) in arms {
                        let mut steps = Vec::new();
                        self.statements(body, frame, &mut steps)?;
                        inner.push((ranges.clone(), steps));
                    }
                    let mut rest = Vec::new();
                    self.statements(otherwise, frame, &mut rest)?;
                    steps.push(Step::Case { selector, arms: inner, otherwise: rest });
                }
                // Read here, like one value. An IN_OUT pin takes the label itself, by its name.
                Statement::DiagramSource(wire, Expr::Name(name)) if Self::whole(frame, name)?.is_some() => {
                    if let Some(own) = Self::whole(frame, name)?.filter(|_| fed.contains(wire.as_str())) {
                        let kept = self.whole_wire(frame, wire, own.shape.clone());
                        self.copy(&Self::fixed(name, own), &Self::fixed(wire, kept), steps)?;
                    }
                    frame.whole_sources.insert(wire.clone());
                }
                Statement::DiagramSource(wire, expr) => {
                    let value = match (expr, input_types.get(wire.as_str())) {
                        (Expr::Name(name), Some(&ty)) => {
                            Value::Read(Self::wired_place(frame, name, ty)?)
                        }
                        _ => self.value(expr, frame, steps)?,
                    };
                    self.store(frame, wire, value, steps)?;
                }
                Statement::DiagramSink(name, expr) if Self::bit(frame, name).is_some() => {
                    let target = self.value(&Expr::Name(name.clone()), frame, steps)?;
                    self.assign_bit(name, target, expr, frame, steps)?;
                }
                Statement::DiagramSink(name, Expr::Name(wire)) if frame.whole_sources.contains(wire) => {
                    return Err(format!("{name}: 配列・構造体の全体を、変数から変数へ直に結ぶ形は未対応です（ST の代入で書いてください）"));
                }
                Statement::DiagramSink(name, expr @ Expr::Name(wire)) if frame.aggregates.contains_key(wire) => {
                    let target = Self::whole(frame, name)?.map(|part| Self::fixed(name, part));
                    self.assign_whole(name, target, expr, frame, steps)?;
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
                } else if let Some((_, ty)) = syntax::diagram_operator(name) {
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

    /// Where the body of `fb` writes its output itself, when `wire` takes it to one variable and nowhere else. The
    /// instance then keeps what it had. In GX Works3 a ladder does so for a number of an FB with a body in ST; the
    /// other forms have not been compared.
    fn own_sink(pou: &Pou, fb: &Pou, decl: &Decl, wire: &str, frame: &Scope) -> Option<Place> {
        let DeclType::Scalar(ty) = decl.ty else { return None };
        if pou.language != "LD" || !fb.macro_type || fb.language != "ST" || ty == Type::Bool || decl.retain {
            return None;
        }
        let mut sinks = Vec::new();
        wire_sinks(&pou.body, wire, &mut sinks);
        let [Some(name)] = sinks[..] else { return None };
        if Self::indexed(frame, name).is_some() || Self::writable(frame, name).is_err() {
            return None;
        }
        Self::wired_place(frame, name, ty).ok().filter(|place| place.ty == ty)
    }

    /// Where the wires of the other outputs of a call of `fb` end. None when an index leaves it open.
    fn copied_sinks(
        &self,
        fb: &Pou,
        args: &[Argument],
        own: &BTreeMap<&str, Rows>,
        caller: &Scope,
    ) -> Result<Option<Vec<Rows>>> {
        let pou = &self.pous[*self.active.last().ok_or("呼出し元がありません")?];
        let mut rows = Vec::new();
        for arg in args {
            let Argument::Output(pin, Expr::Name(wire)) = arg else { continue };
            if own.contains_key(wire.as_str()) {
                continue;
            }
            let ty = fb.declarations.iter().find(|decl| &decl.name == pin).map(|decl| &decl.ty);
            let mut sinks = Vec::new();
            wire_sinks(&pou.body, wire, &mut sinks);
            for name in sinks.into_iter().flatten() {
                if Self::indexed(caller, name).is_some() {
                    return Ok(None);
                }
                if let Some(part) = Self::part(caller, name)? {
                    rows.extend(part.rows());
                } else if let Some((word, _)) = Self::bit(caller, name) {
                    rows.push(place_rows(&Self::place(caller, word)?));
                } else {
                    // A device takes the type of the output, and so two words for a DINT or a REAL.
                    let place = match ty {
                        Some(DeclType::Scalar(ty)) => Self::wired_place(caller, name, *ty)?,
                        _ => Self::place(caller, name)?,
                    };
                    rows.push(place_rows(&place));
                }
            }
        }
        Ok(Some(rows))
    }

    /// A place of its own for the whole array or structure on a wire.
    fn whole_wire(&mut self, frame: &mut Scope, wire: &str, shape: Shape) -> Aggregate {
        let cells = Cells::Run { table: format!("_lid/{}", self.new_scope()), first: 1, step: 1 };
        let own = Aggregate { cells, shape, row: 0 };
        frame.aggregates.insert(wire.to_owned(), own.clone());
        own
    }

    fn wired_place(frame: &Scope, name: &str, ty: Type) -> Result<Place> {
        let mut place = Self::place(frame, name)?;
        if !frame.variables.contains_key(name)
            && device::parse(name).is_some()
            && matches!(ty, Type::Word | Type::Dint | Type::Real)
        {
            if place.ty != Type::Int {
                return Err(format!("{name}: {ty:?} にはワードデバイスが必要です"));
            }
            place.ty = ty;
        }
        Ok(place)
    }

    /// `D0Z1` and the number of its index register, unless a label has the name.
    fn indexed<'n>(frame: &Scope, name: &'n str) -> Option<(device::Device<'n>, u32)> {
        device::indexed(name).filter(|_| !frame.variables.contains_key(name) && !frame.aggregates.contains_key(name))
    }

    /// `LANES[?].ID` as the label and the rest. The label of `UNIT.DEST[1]`, in an FB instance, is `UNIT.DEST`.
    fn label<'n>(frame: &Scope, name: &'n str) -> (&'n str, &'n str) {
        let end = |from: usize| name[from..].find(['[', '.']).map_or(name.len(), |at| from + at);
        let first = end(0);
        let of_instance = name[first..].starts_with('.') && frame.instances.contains_key(&name[..first]);
        name.split_at(if of_instance { end(first + 1) } else { first })
    }

    fn of_instance(frame: &Scope, name: &str) -> bool {
        Self::label(frame, name).0.contains('.')
    }

    /// Only the body of an FB writes its outputs. GX Works3 has not been compared for the others.
    fn writable(frame: &Scope, name: &str) -> Result<()> {
        if Self::of_instance(frame, name) {
            return Err(format!("{name}: FBのインスタンスの中へ、外から書くことは未対応です"));
        }
        if frame.read_only.contains(Self::label(frame, name).0) {
            return Err(format!("{name}: FBのインスタンスの出力を渡した入力へ、マクロ型のFBの本文で書くことは未対応です"));
        }
        Ok(())
    }

    /// `LABEL.3`, `LANES[?].ID.F` or `D0.3` as the word and its bit. A member can have the name `F`,
    /// so it is a bit only after an elementary value.
    fn bit<'n>(frame: &Scope, name: &'n str) -> Option<(&'n str, u8)> {
        let (word, bit) = name.rsplit_once('.')?;
        let bit = u8::from_str_radix(Some(bit).filter(|bit| bit.len() == 1)?, 16).ok()?;
        let elementary = || {
            let (label, path) = Self::label(frame, word);
            let root = frame.aggregates.get(label)?;
            root.shape.follow(word, path).ok().filter(|(_, shape, _)| matches!(shape, Shape::Scalar(_)))
        };
        (frame.variables.contains_key(word) || device::parse(word).is_some() || elementary().is_some())
            .then_some((word, bit))
    }

    /// A bit of `word`, which was read from `name`.
    fn bit_of(name: &str, word: Value, bit: u8) -> Result<Value> {
        let index = matches!(&word, Value::Read(place) if place.name.starts_with('Z') && !place.name.starts_with("ZR"));
        if index || !matches!(word.ty()?, Type::Int | Type::Word) {
            return Err(format!("{name}: ビットを指定できるのは、INT・WORD の変数とワードデバイス（Z を除く）です"));
        }
        Ok(Value::Bit(Box::new(word), bit))
    }

    fn assign_bit(
        &mut self,
        name: &str,
        target: Value,
        source: &Expr,
        frame: &mut Scope,
        steps: &mut Vec<Step>,
    ) -> Result<()> {
        let value = self.value(source, frame, steps)?;
        if value.ty()? != Type::Bool {
            return Err(format!("{name}: 代入先と値の型が一致しません"));
        }
        steps.push(Step::AssignBit { target, value });
        Ok(())
    }

    /// The rows of `LABEL[1].MEMBER`. None: not an array or a structure.
    fn part(frame: &Scope, name: &str) -> Result<Option<Aggregate>> {
        if Self::bit(frame, name).is_some() || frame.variables.contains_key(name) {
            return Ok(None);
        }
        let (label, path) = Self::label(frame, name);
        let Some(root) = frame.aggregates.get(label) else {
            return if label.contains('.') {
                Err(format!("{name}: FBのインスタンスから読めるのは出力だけです"))
            } else if path.is_empty() {
                Ok(None)
            } else if device::indexed(label).is_some() {
                Err(format!("{name}: Z で修飾したデバイスのビットと添字は未対応です"))
            } else {
                Err(format!("{name}: 未宣言の配列または構造体 {label}"))
            };
        };
        let (row, shape, spans) = root.shape.follow(name, path)?;
        if !spans.is_empty() {
            return Err(format!("{name}: 変数の添字はここでは使えません"));
        }
        Ok(Some(Aggregate {
            cells: root.cells.clone(),
            shape: shape.clone(),
            row: root.row + i64::from(row),
        }))
    }

    /// Like `part`, for an operand that names more than one elementary value.
    fn whole(frame: &Scope, name: &str) -> Result<Option<Aggregate>> {
        Ok(Self::part(frame, name)?.filter(|part| !matches!(part.shape, Shape::Scalar(_))))
    }

    fn fixed(name: &str, part: Aggregate) -> Located {
        Located {
            name: name.into(),
            cells: part.cells,
            shape: part.shape,
            row: part.row,
            indexes: Vec::new(),
        }
    }

    /// The label that `LANES[?].TRACK[2]` starts with.
    fn root<'f>(frame: &'f Scope, path: &str) -> Result<&'f Aggregate> {
        let (label, _) = Self::label(frame, path);
        frame
            .aggregates
            .get(label)
            .ok_or_else(|| format!("{path}: 未宣言の配列または構造体 {label}"))
    }

    fn locate(&mut self, element: &syntax::Element, frame: &mut Scope) -> Result<Located> {
        let name = &element.path;
        let (row, shape, spans, cells) = {
            let root = Self::root(frame, name)?;
            let (row, shape, spans) = root.shape.follow(name, Self::label(frame, name).1)?;
            (root.row + i64::from(row), shape.clone(), spans, root.cells.clone())
        };
        let mut indexes = Vec::new();
        for (span, source) in spans.into_iter().zip(&element.indexes) {
            if contains_call(source) {
                return Err(format!("{name}: 添字の中の関数の呼出しは未対応です"));
            }
            let value = self.value(source, frame, &mut Vec::new())?;
            if !matches!(value.ty()?, Type::Int | Type::Word | Type::Dint) {
                return Err(format!("{name}: 添字には INT・WORD・DINT が必要です"));
            }
            indexes.push(Index { value, lower: span.lower, count: span.count, stride: span.stride.into() });
        }
        Ok(Located { name: name.clone(), cells, shape, row, indexes })
    }

    /// Keep the place an operand names now.
    fn pin(&mut self, mut operand: Located, steps: &mut Vec<Step>) -> Result<Located> {
        for index in &mut operand.indexes {
            index.value = self.capture(index.value.clone(), steps)?;
        }
        Ok(operand)
    }

    /// Copy an array or a structure as a whole. False: neither side is one.
    fn assign_whole(
        &mut self,
        name: &str,
        target: Option<Located>,
        source: &Expr,
        frame: &mut Scope,
        steps: &mut Vec<Step>,
    ) -> Result<bool> {
        let from = match source {
            Expr::Name(name) => Self::whole(frame, name)?.map(|part| Self::fixed(name, part)),
            Expr::Element(element) if Self::bit(frame, &element.path).is_none() => {
                Some(self.locate(element, frame)?).filter(|from| !matches!(from.shape, Shape::Scalar(_)))
            }
            _ => None,
        };
        match (target, from) {
            (None, None) => Ok(false),
            (Some(target), Some(from)) if target.shape == from.shape => {
                // Only labels with addresses can lie across each other.
                if target.lies_across(&from) {
                    let mut blocks = Vec::new();
                    if !(target.indexes.is_empty() && from.indexes.is_empty() && target.shape.blocks(&mut blocks)) {
                        return Err(format!("{name}: 番地が一部重なる配列・構造体の代入は未対応です"));
                    }
                    return self.copy_blocks(&from, &target, &blocks, steps).map(|()| true);
                }
                let from = self.pin(from, steps)?;
                let target = self.pin(target, steps)?;
                self.copy(&from, &target, steps)?;
                Ok(true)
            }
            (Some(_), None) if !matches!(source, Expr::Name(_) | Expr::Element(_)) => {
                Err(format!("{name}: 配列・構造体の全体はここでは使えません"))
            }
            _ => Err(format!("{name}: 代入先と値の型・添字範囲が一致しません")),
        }
    }

    /// The element an FB writes back to. As a GX3 does, a calculated index keeps its value from
    /// before the call, and a plain variable is read again after it.
    fn written_element(
        &mut self,
        target: &str,
        element: &syntax::Element,
        frame: &mut Scope,
        steps: &mut Vec<Step>,
    ) -> Result<Element> {
        let name = &element.path;
        if Self::bit(frame, name).is_some() {
            return Err(format!("{target}: 出力とVAR_IN_OUTに、ワードのビット {name} は渡せません"));
        }
        let plain = element.indexes.iter().all(|index| {
            matches!(index, Expr::Name(name) if frame.variables.contains_key(name) || device::parse(name).is_some())
        });
        let calculated = element.indexes.iter().all(|index| {
            matches!(index, Expr::Binary(..)) && !syntax::trial_only(&[Statement::Assign(String::new(), index.clone())])
        });
        if !plain && !calculated {
            return Err(format!(
                "{target}: 出力とVAR_IN_OUTの {name} の添字には、変数だけか、変数と定数の計算だけを書いてください"
            ));
        }
        let mut located = self.locate(element, frame)?;
        if calculated {
            located = self.pin(located, steps)?;
        }
        let Shape::Scalar(ty) = located.shape else {
            return Err(format!("{target}: 配列・構造体を渡す {name} の添字には整数定数が必要です"));
        };
        if located.cells.bit(located.row).is_some() {
            return Err(format!("{target}: 出力とVAR_IN_OUTに渡す {name} はワードのビットに割り付けられているため、添字には整数定数が必要です"));
        }
        Ok(located.element(0, ty))
    }

    fn place(frame: &Scope, name: &str) -> Result<Place> {
        if frame.bits.contains_key(name) {
            return Err(format!("{name}: ワードのビットを渡した入力は、マクロ型のFBの本文では、式の中だけに書けます"));
        }
        if let Some(place) = frame.variables.get(name) {
            return Ok(place.clone());
        }
        if Self::bit(frame, name).is_some() {
            return Err(format!("{name}: ワードのビットは、式の中と代入先だけに書けます（FBの出力とVAR_IN_OUTには渡せません）"));
        }
        if let Some(part) = Self::part(frame, name)? {
            let Shape::Scalar(ty) = part.shape else {
                return Err(format!("{name}: 配列・構造体の全体はここでは使えません"));
            };
            return Ok(Place {
                name: part.cells.name(part.row),
                ty,
            });
        }
        if let Some((base, register)) = Self::indexed(frame, name) {
            // The operand of the ST of a GX3, so that both move and stop alike.
            return Ok(Place {
                name: format!("M{{b=d{{s={}:a={}:vt=nn}}:m=d{{s=Zs:a={register}:vt=nn}}}}", base.area, base.address),
                ty: if base.bit { Type::Bool } else { Type::Int },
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
        Self::writable(frame, name)?;
        let ty = value.ty()?;
        if name.starts_with('$') && !frame.variables.contains_key(name) {
            frame.variables.insert(name.to_owned(), self.cell(ty));
        }
        let mut target = Self::place(frame, name)?;
        if ty == Type::Word && Self::loose_device(frame, name) {
            target.ty = ty;
        }
        if target.ty != ty {
            return Err(format!("{name}: 代入先と値の型が一致しません"));
        }
        steps.push(Step::Assign { target, value });
        Ok(())
    }

    /// `D0` or `D0Z1` without a label: INT or WORD, whichever it is used with.
    fn loose_device(frame: &Scope, name: &str) -> bool {
        !frame.variables.contains_key(name)
            && !frame.aggregates.contains_key(name)
            && device::parse(name)
                .or_else(|| device::indexed(name).map(|(base, _)| base))
                .is_some_and(|device| !device.bit)
    }

    /// Whether what it is used with decides the type of an operand: numbers, word devices and
    /// calculations of nothing else, such as `(1 + 2)`.
    fn loose(frame: &Scope, source: &Expr) -> bool {
        match source {
            Expr::Number { .. } => true,
            Expr::Name(name) => Self::loose_device(frame, name),
            Expr::Not(value) => Self::loose(frame, value),
            Expr::Binary(op, left, right) => {
                use gx3sim_ir::plcopen::Binary::*;
                !matches!(op, Equal | NotEqual | Less | LessEqual | Greater | GreaterEqual)
                    && Self::loose(frame, left)
                    && Self::loose(frame, right)
            }
            _ => false,
        }
    }

    /// A value where `ty` is needed. The caller still compares the types.
    fn typed(&mut self, source: &Expr, ty: Type, frame: &mut Scope, steps: &mut Vec<Step>) -> Result<Value> {
        Ok(match source {
            Expr::Number { value, .. } => {
                self.tick()?;
                let number = match ty {
                    Type::Word => u16::try_from(*value).ok().map(Value::Word),
                    Type::Dint => i32::try_from(*value).ok().map(Value::Dint),
                    _ => i16::try_from(*value).ok().map(Value::Int),
                };
                let ty = if matches!(ty, Type::Word | Type::Dint) { ty } else { Type::Int };
                number.ok_or_else(|| format!("定数 {value} は {} の範囲にありません", format!("{ty:?}").to_uppercase()))?
            }
            Expr::Name(name) if ty == Type::Word && Self::loose_device(frame, name) => {
                self.tick()?;
                Value::Read(Place { ty, ..Self::place(frame, name)? })
            }
            Expr::Not(value) if Self::loose(frame, value) => {
                self.tick()?;
                bit_operands(&[value])?;
                Value::Not(Box::new(self.typed(value, ty, frame, steps)?))
            }
            Expr::Binary(op, left, right) if Self::loose(frame, source) => {
                self.tick()?;
                if matches!(op, Binary::And | Binary::Or | Binary::Xor) {
                    bit_operands(&[left, right])?;
                }
                let left = self.typed(left, ty, frame, steps)?;
                Value::Binary(*op, Box::new(left), Box::new(self.typed(right, ty, frame, steps)?))
            }
            _ => self.value(source, frame, steps)?,
        })
    }

    /// The value of an assignment. A word device takes `40000` as a WORD.
    fn assigned(&mut self, source: &Expr, target: &Place, frame: &mut Scope, steps: &mut Vec<Step>) -> Result<Value> {
        let word = matches!(source, Expr::Number { value, .. } if *value > i64::from(i16::MAX))
            && (device::parse(&target.name).is_some() || target.name.starts_with("M{"))
            && target.ty == Type::Int;
        self.typed(source, if word { Type::Word } else { target.ty }, frame, steps)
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

    fn capture_indexes(&mut self, value: Value, steps: &mut Vec<Step>) -> Result<Value> {
        let Value::Element(mut element) = value else { return Ok(value) };
        for index in &mut element.indexes {
            index.value = self.capture(index.value.clone(), steps)?;
        }
        Ok(Value::Element(element))
    }

    fn value(&mut self, source: &Expr, frame: &mut Scope, steps: &mut Vec<Step>) -> Result<Value> {
        self.tick()?;
        Ok(match source {
            Expr::Bool(value) => Value::Bool(*value),
            Expr::Number { .. } => self.typed(source, Type::Int, frame, steps)?,
            Expr::Int(value) => Value::Int(*value),
            Expr::Word(value) => Value::Word(*value),
            Expr::Dint(value) => Value::Dint(*value),
            Expr::Real(value) => Value::Real(*value),
            Expr::Name(name) if frame.bits.contains_key(name) => {
                let (word, bit) = frame.bits[name].clone();
                Value::Bit(Box::new(Value::Read(word)), bit)
            }
            Expr::Name(name) => match Self::bit(frame, name) {
                Some((word, bit)) => Self::bit_of(name, Value::Read(Self::place(frame, word)?), bit)?,
                None => Value::Read(Self::place(frame, name)?),
            },
            Expr::Element(element) => {
                if let Some((word, bit)) = Self::bit(frame, &element.path) {
                    let word = syntax::Element { path: word.into(), indexes: element.indexes.clone() };
                    let word = self.value(&Expr::Element(word), frame, steps)?;
                    return Self::bit_of(&element.path, word, bit);
                }
                let located = self.locate(element, frame)?;
                let Shape::Scalar(ty) = located.shape else {
                    return Err(format!("{}: 配列・構造体の全体はここでは使えません", element.path));
                };
                located.read(0, ty)
            }
            Expr::Not(value) => {
                bit_operands(&[value])?;
                Value::Not(Box::new(self.value(value, frame, steps)?))
            }
            Expr::Negate(value) => {
                if numbers_only(value) {
                    return Err("- の後のかっこに、数字だけの式は書けません（GX Works3 と未比較です）".into());
                }
                let value = self.value(value, frame, steps)?;
                let ty = value.ty()?;
                if ty != Type::Int {
                    return Err(format!("- を付けられるのは INT の値だけです（{ty:?}）。0 - 値 の形で書いてください"));
                }
                // -(-32768) is -32768, as in the CPU simulator of GX Works3.
                Value::Binary(Binary::Subtract, Box::new(Value::Int(0)), Box::new(value))
            }
            Expr::Binary(op, left, right) => {
                if matches!(op, Binary::And | Binary::Or | Binary::Xor) {
                    bit_operands(&[left, right])?;
                }
                let (first, mut later) = (left.as_ref(), Vec::new());
                let (left, after) = if Self::loose(frame, left) && !Self::loose(frame, right) {
                    let after = self.value(right, frame, &mut later)?;
                    (self.typed(left, after.ty()?, frame, steps)?, after)
                } else {
                    let left = self.value(left, frame, steps)?;
                    let after = self.typed(right, left.ty()?, frame, &mut later)?;
                    (left, after)
                };
                // A function in the right operand can change what the left operand reads.
                let read = if !contains_call(right) {
                    Read::AfterCall
                } else if !order::changed(&left, &later) {
                    Read::BeforeCall
                } else if matches!(op, Binary::And | Binary::Or) && left.ty()? == Type::Bool {
                    order::condition(*op, first, &left, right, &later).ok_or_else(|| order::refused("AND・OR"))?
                } else {
                    let site = match op {
                        Binary::Add | Binary::Subtract | Binary::Multiply | Binary::Divide | Binary::Remainder => Site::Arithmetic,
                        _ => Site::Comparison,
                    };
                    order::operand(site, first, &left, [&**right], &later).ok_or_else(|| order::refused("式"))?
                };
                let left = if read == Read::BeforeCall {
                    self.capture(left, steps)?
                } else if contains_call(right) && order::early_index(first) {
                    self.capture_indexes(left, steps)?
                } else {
                    left
                };
                steps.append(&mut later);
                Value::Binary(*op, Box::new(left), Box::new(after))
            }
            Expr::Convert(from, to, inner) => {
                let value = self.typed(inner, *from, frame, steps)?;
                if value.ty()? != *from {
                    return Err(format!("{from:?} から {to:?} への型変換の入力が {:?} です", value.ty()?));
                }
                Value::Convert(*to, Box::new(value))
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
        if (syntax::diagram_operator(target).is_some() || matches!(target, "MOVE" | "MOV" | "NOT"))
            && !self.pous.contains_key(target)
            && !caller.instances.contains_key(target)
        {
            return self.builtin(target, args, caller, steps, expression);
        }
        if matches!(target, "EI" | "DI") && !self.pous.contains_key(target) && !caller.instances.contains_key(target) {
            let [Argument::Input(pin, condition)] = args else {
                return Err(format!("{target} は {target}(条件); の形で書いてください"));
            };
            if expression || pin.as_ref().is_some_and(|pin| pin != "EN") {
                return Err(format!("{target} は {target}(条件); の形で書いてください"));
            }
            let condition = self.value(condition, caller, steps)?;
            if condition.ty()? != Type::Bool {
                return Err(format!("{target} の条件には BOOL が必要です"));
            }
            steps.push(Step::Interrupts { condition, enable: target == "EI" });
            return Ok(None);
        }
        if target == "DATERD" && !self.pous.contains_key(target) && !caller.instances.contains_key(target) {
            let shape = "DATERD は DATERD(条件, 配列のラベル); の形で書いてください";
            let [Argument::Input(None, condition), Argument::Input(None, Expr::Name(name))] = args else {
                return Err(shape.into());
            };
            if expression {
                return Err(shape.into());
            }
            // As in the ST of a GX3.
            if self.active.last().is_some_and(|name| self.pous[*name].kind == Kind::Function) {
                return Err("ファンクションの中の DATERD は未対応です".into());
            }
            Self::writable(caller, name)?;
            let words = Self::part(caller, name)?.filter(|_| !name.contains(['[', '.']));
            let (words, ty) = match words.as_ref().map(|own| (own, &own.shape)) {
                Some((own, Shape::Array { element, count: 7.., .. })) => match **element {
                    Shape::Scalar(ty @ (Type::Int | Type::Word)) => (own.clone(), ty),
                    _ => return Err(format!("DATERD の {name} には INT か WORD の配列が必要です")),
                },
                _ => return Err(format!("DATERD の {name} には、要素が 7 つ以上の 1 次元の配列のラベルが必要です")),
            };
            let words = Self::fixed(name, words);
            let condition = self.value(condition, caller, steps)?;
            if condition.ty()? != Type::Bool {
                return Err("DATERD の条件には BOOL が必要です".into());
            }
            steps.push(Step::ReadClock { condition, words: (0..7).map(|row| words.place(row, ty)).collect() });
            return Ok(None);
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
        // Only a call from ST to ST has been compared with GX Works3 for much of what follows.
        let from_st = self.active.last().is_some_and(|name| self.pous[*name].language == "ST");
        let named;
        let unnamed = !args.is_empty() && args.iter().all(|arg| matches!(arg, Argument::Input(None, _)));
        let args = if pou.kind == Kind::Fb && from_st && unnamed {
            named = in_order(target, pou, args)?;
            &named
        } else {
            args
        };
        let id = if pou.kind == Kind::Fb { self.instance(caller.id, target, pou)? } else { self.new_scope() };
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
        // The inputs with a function in an argument after them, and the steps before that.
        let mut read_early = Vec::new();
        let mut aggregate_ports = Vec::new();
        let (mut structure_inputs, mut structure_outputs) = (Vec::new(), Vec::new());
        let (mut fed_outputs, mut structure_rows) = (BTreeSet::new(), Vec::new());
        // What the body of a macro type FB has itself at its inputs, and the arrays and structures written back after it.
        let (mut own_inputs, mut written_back) = (Vec::new(), Vec::new());
        // The outputs that the body writes at the end of their wire.
        let mut own_sinks = BTreeMap::new();
        let mut inout_rows = Vec::new();
        // The body of a macro type FB works on an argument that is one variable, not on a copy.
        let expanded = pou.macro_type && pou.language == "ST" && from_st;
        // So does a body in LD, compared with GX Works3 for whole arrays and structures only.
        let whole_itself = expanded || pou.macro_type && pou.language == "LD" && from_st;
        // The single variables given to a body that has the arrays and structures themselves, but these as copies.
        let mut copied = Vec::new();
        let mut direct = Vec::new();
        let mut structures = Vec::new();
        let mut bits = BTreeMap::new();
        let mut read_only = BTreeSet::new();
        for arg in args {
            let port = match arg {
                Argument::Input(Some(pin), value) | Argument::Output(pin, value) => Some((pin, value)),
                Argument::Input(None, value) => inputs.get(next).map(|decl| (&decl.name, value)),
                Argument::InOut(..) => None,
            };
            // The IN_OUT pin of a block in a diagram.
            if let Argument::InOut(_, Expr::Name(name) | Expr::Element(syntax::Element { path: name, .. })) = arg {
                Self::writable(caller, name)?;
            }
            if let Some((pin, value)) = port {
                let output = matches!(arg, Argument::Output(..));
                let own = pou.declarations.iter().find(|decl| decl.name == *pin);
                if output || own.is_some_and(|decl| decl.class == Class::InOut) {
                    if let Expr::Name(name) | Expr::Element(syntax::Element { path: name, .. }) = value {
                        Self::writable(caller, name)?;
                    }
                }
                let decl = pou.declarations.iter().find(|decl| {
                    decl.name == *pin
                        && decl.class == if output { Class::Output } else { Class::Input }
                        && matches!(decl.ty, DeclType::Array { .. } | DeclType::Struct(_))
                });
                if let Some(decl) = decl {
                    // From ST, a macro type FB works on the argument itself. With such a body it is not compared.
                    if from_st && pou.macro_type && !whole_itself {
                        return Err(format!("{target}: 本文がFBDのマクロ型のFBに、STから配列・構造体を渡す形は未対応です（端子 {pin}）"));
                    }
                    next += usize::from(matches!(arg, Argument::Input(None, _)));
                    let formal = callee.aggregates[pin].clone();
                    if let (true, Expr::Name(wire)) = (output && !from_st, value) {
                        if wire.starts_with('$') && !caller.aggregates.contains_key(wire) {
                            self.whole_wire(caller, wire, formal.shape.clone());
                        }
                    }
                    let (_, actual) = Self::whole_argument(caller, target, pin, value, &formal)?;
                    if !(if output { &mut fed_outputs } else { &mut fed }).insert(pin.as_str()) {
                        return Err(format!("{target}: 端子 {pin} が重複しています"));
                    }
                    if output {
                        let rows = actual.rows();
                        if any_overlap(&structure_rows, &rows) {
                            return Err(format!("{target}: 出力 {pin} の配列か構造体は、ほかの出力と重なっています"));
                        }
                        structure_rows.extend(rows);
                    }
                    if whole_itself && !output {
                        own_inputs.extend(actual.rows());
                    }
                    // A retained output stays in the instance, as below.
                    if whole_itself && !decl.retain {
                        if matches!(value, Expr::Name(name) if Self::writable(caller, name).is_err()) {
                            read_only.insert(pin.clone());
                        }
                        structures.push((pin.clone(), actual));
                    } else {
                        if output {
                            written_back.extend(actual.rows());
                        }
                        let ports = if output { &mut structure_outputs } else { &mut structure_inputs };
                        ports.push((Self::fixed(pin, actual), Self::fixed(pin, formal)));
                    }
                    continue;
                }
            }
            match arg {
                Argument::Input(pin, source) | Argument::InOut(pin, source) => {
                    let value = source;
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
                    let value = if let (Class::InOut, Expr::Element(element)) = (decl.class, value) {
                        if callee.aggregates.contains_key(&decl.name) {
                            return Err(format!(
                                "{target}: VAR_IN_OUT {} に渡す {} の添字には整数定数が必要です",
                                decl.name, element.path
                            ));
                        }
                        // Which element it is shows only when it runs.
                        let rows = Self::root(caller, &element.path)?.rows();
                        self.check_direct_use(pou, target, &format!("VAR_IN_OUT {}", decl.name), &element.path, &rows)?;
                        reserve(&mut inout_rows, rows, target, &decl.name, &element.path)?;
                        let element = self.written_element(target, element, caller, steps)?;
                        outputs.insert(decl.name.as_str(), (Destination::Element(element.clone()), None));
                        Value::Element(Box::new(element))
                    } else if decl.class == Class::InOut {
                        let Expr::Name(actual) = value else {
                            return Err(format!("{target}: VAR_IN_OUT {} には書込み可能な変数が必要です", decl.name));
                        };
                        let wired = wired
                            || matches!(decl.ty, DeclType::Scalar(Type::Word)) && Self::loose_device(caller, actual);
                        if Self::indexed(caller, actual).is_some() {
                            return Err(format!("{target}: VAR_IN_OUT {} に、Z で修飾したデバイス {actual} は渡せません", decl.name));
                        }
                        if actual.starts_with('$') {
                            return Err(format!("{target}: {} はIN_OUT用の結線で接続してください", decl.name));
                        }
                        let part = Self::part(caller, actual)?;
                        let (own, whole) = if let Some(part) = &part {
                            (part.rows(), Self::root(caller, actual)?.rows())
                        } else {
                            let mut place = Self::place(caller, actual)?;
                            if let DeclType::Scalar(ty) = decl.ty {
                                place.ty = ty;
                            }
                            (vec![place_rows(&place)], vec![place_rows(&place)])
                        };
                        // The body of the macro type works on the structure itself. An array has not been compared.
                        let itself = expanded
                            && callee.aggregates.get(&decl.name).is_none_or(|own| matches!(own.shape, Shape::Struct(_)));
                        if !itself {
                            self.check_direct_use(pou, target, &format!("VAR_IN_OUT {}", decl.name), actual, &whole)?;
                        }
                        reserve(&mut inout_rows, own, target, &decl.name, actual)?;
                        if let Some(formal) = callee.aggregates.get(&decl.name) {
                            let part = part.ok_or_else(|| {
                                format!("{target}: VAR_IN_OUT {} には配列か構造体のラベルが必要です", decl.name)
                            })?;
                            if part.shape != formal.shape {
                                return Err(format!("{target}: VAR_IN_OUT {} と {actual} の要素型・添字範囲が一致しません", decl.name));
                            }
                            if itself {
                                structures.push((decl.name.clone(), part));
                                continue;
                            }
                            written_back.extend(part.rows());
                            aggregate_ports.push((
                                Self::fixed(actual, part),
                                Self::fixed(&decl.name, formal.clone()),
                            ));
                            continue;
                        }
                        let wired_type = if wired {
                            let DeclType::Scalar(ty) = decl.ty else {
                                return Err(format!("{target}: {} は配列・構造体でないVAR_IN_OUT端子が必要です", decl.name));
                            };
                            Some(ty)
                        } else {
                            None
                        };
                        outputs.insert(decl.name.as_str(), (Destination::Name(actual), wired_type));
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
                        let ty = Self::place(&callee, &decl.name)?.ty;
                        self.typed(value, ty, caller, steps)?
                    };
                    // The direct ones below are not stored, and so not compared there.
                    if Self::place(&callee, &decl.name)?.ty != value.ty()? {
                        return Err(format!("{}: 代入先と値の型が一致しません", decl.name));
                    }
                    if let (true, Argument::Input(_, Expr::Name(name)) | Argument::InOut(_, Expr::Name(name)), Value::Read(place)) =
                        (expanded, arg, &value)
                    {
                        if Self::writable(caller, name).is_err() {
                            read_only.insert(decl.name.clone());
                        }
                        direct.push((decl.name.as_str(), place.clone()));
                        continue;
                    }
                    if let (true, Argument::Input(_, Expr::Name(_)), Value::Bit(word, bit)) = (expanded, arg, &value) {
                        if let Value::Read(word) = &**word {
                            bits.insert(decl.name.clone(), (word.clone(), *bit));
                            continue;
                        }
                    }
                    if whole_itself {
                        match (arg, &value) {
                            (Argument::Input(_, Expr::Name(_)), Value::Read(place)) => copied.push(place_rows(place)),
                            (Argument::Input(_, Expr::Name(_)), Value::Bit(word, _)) => {
                                if let Value::Read(word) = &**word {
                                    copied.push(place_rows(word));
                                }
                            }
                            _ => {}
                        }
                    }
                    let kept = self.capture(value.clone(), steps)?;
                    if contains_later_call(args, arg) {
                        read_early.push((input_values.len(), source, value, steps.len()));
                    }
                    input_values.push((&decl.name, kept));
                }
                Argument::Output(pin, actual) => {
                    let pin = pin.as_str();
                    if !pou.declarations.iter().any(|decl| {
                        decl.name == pin && matches!(decl.class, Class::Output | Class::Result)
                    }) || outputs.contains_key(pin)
                    {
                        return Err(format!("{target}: 未定義または重複した出力ピン {pin}"));
                    }
                    let destination = match actual {
                        Expr::Name(name) if Self::indexed(caller, name).is_some() => {
                            return Err(format!("{target}: 出力ピン {pin} に、Z で修飾したデバイス {name} は渡せません"));
                        }
                        Expr::Name(name) => {
                            let decl = pou.declarations.iter().find(|decl| decl.name == pin);
                            let own = decl.filter(|_| name.starts_with('$')).and_then(|decl| {
                                Self::own_sink(&self.pous[*self.active.last()?], pou, decl, name, caller)
                            });
                            if let Some(place) = own {
                                caller.variables.insert(name.clone(), place.clone());
                                own_sinks.insert(name.as_str(), place_rows(&place));
                                direct.push((pin, place));
                            }
                            // A retained output stays in the instance: a CPU restart can clear the argument.
                            let decl = pou.declarations.iter().find(|decl| decl.name == pin && !decl.retain);
                            if let (true, Some(DeclType::Scalar(ty))) = (expanded, decl.map(|decl| &decl.ty)) {
                                let mut place = Self::place(caller, name)?;
                                if *ty == Type::Word && Self::loose_device(caller, name) {
                                    place.ty = *ty;
                                }
                                if place.ty == *ty {
                                    direct.push((pin, place));
                                }
                            }
                            Destination::Name(name)
                        }
                        Expr::Element(element) => {
                            Destination::Element(self.written_element(target, element, caller, steps)?)
                        }
                        _ => return Err(format!("{target}: 出力ピン {pin} には変数が必要です")),
                    };
                    outputs.insert(pin, (destination, None));
                }
            }
        }
        if fed.len() != inputs.len() {
            return Err(format!("{target}: 接続されていない入力ピンがあります"));
        }
        if !own_sinks.is_empty() {
            let copied = self.copied_sinks(pou, args, &own_sinks, caller)?;
            if own_sinks.values().any(|own| any_overlap(std::slice::from_ref(own), &inout_rows))
                || copied.is_none_or(|copied| own_sinks.values().any(|own| any_overlap(std::slice::from_ref(own), &copied)))
            {
                return Err(format!(
                    "{target}: マクロ型のFBの出力を結んだ変数が、VAR_IN_OUTか、写して渡すほかの出力の送り先と重なる呼出しは未対応です"
                ));
            }
        }
        // The single variables that the body has itself, and the arrays and structures among what is written back.
        let mut own_singles: Vec<_> = direct.iter().map(|(_, place)| place_rows(place)).collect();
        own_singles.extend(bits.values().map(|(word, _)| place_rows(word)));
        let whole_back = written_back.clone();
        let mut written = Vec::new();
        for (pin, (destination, _)) in &outputs {
            let rows = match destination {
                Destination::Name(name) if name.starts_with('$') => continue,
                Destination::Name(name) => place_rows(&Self::place(caller, name)?),
                Destination::Element(element) => element_rows(element),
            };
            if !direct.iter().any(|(own, _)| own == pin) {
                written_back.push(rows.clone());
            }
            written.push(rows);
        }
        if any_overlap(&written, &structure_rows) || any_overlap(&inout_rows, &structure_rows) {
            return Err(format!("{target}: 出力の配列か構造体は、ほかの出力かVAR_IN_OUTと重なっています"));
        }
        // GX Works3 has not been compared for these copies.
        let shared = any_overlap(&own_inputs, &written_back)
            || any_overlap(&own_singles, &whole_back)
            || any_overlap(&copied, &own_inputs)
            || any_overlap(&copied, &structure_rows);
        written.extend(structure_rows);
        if shared {
            return Err(shared_whole(target));
        }
        for (destination, _) in outputs.values() {
            let Destination::Element(element) = destination else { continue };
            if element
                .indexes
                .iter()
                .any(|index| matches!(&index.value, Value::Read(place)
                    if written.iter().any(|rows| overlap(rows, &place_rows(place)))))
            {
                return Err(format!(
                    "{target}: {} の添字の変数を、同じ呼出しの出力かVAR_IN_OUTで書き換えられません",
                    element.name
                ));
            }
        }
        let mut read_late = Vec::new();
        for (at, source, value, first) in read_early {
            if !order::changed(&value, &steps[first..]) {
                continue;
            }
            let site = if pou.kind == Kind::Function { Site::FunctionInput } else { Site::FbInput };
            let read = order::operand(site, source, &value, args.iter().map(argument_value), &steps[first..]);
            if read.ok_or_else(|| order::refused(target))? == Read::AfterCall {
                read_late.push((at, value, first - 1));
            }
        }
        // `capture` read these before the call, where an index may be out of range. From the last, so that the places
        // of the others stay.
        for (_, _, captured) in read_late.iter().rev() {
            steps.remove(*captured);
        }
        for (at, value, _) in read_late {
            input_values[at].1 = self.capture(value, steps)?;
        }
        for (name, value) in input_values {
            self.store(&mut callee, name, value, steps)?;
        }
        for (actual, formal) in aggregate_ports.iter().chain(&structure_inputs) {
            self.copy(actual, formal, steps)?;
        }
        // The body has the argument itself for these, and the call leaves their members as they were.
        for (name, place) in direct {
            outputs.remove(name);
            if callee.variables.insert(name.to_owned(), place).is_none() {
                return Err(format!("{target}: 端子 {name} の変数がありません"));
            }
        }
        callee.aggregates.extend(structures);
        callee.bits = bits;
        callee.read_only = read_only;
        self.body(pou, &mut callee, steps)?;
        for (actual, formal) in aggregate_ports.iter().chain(&structure_outputs) {
            self.copy(formal, actual, steps)?;
        }
        // Read all outputs before changing their actual destinations.
        let output_values = outputs
            .into_iter()
            .map(|(pin, actual)| {
                let value = self.capture(Value::Read(Self::place(&callee, pin)?), steps)?;
                Ok((actual, value))
            })
            .collect::<Result<Vec<_>>>()?;
        for ((destination, wired_type), value) in output_values {
            let actual = match destination {
                Destination::Name(name) => name,
                Destination::Element(target) => {
                    self.tick()?;
                    if target.ty != value.ty()? {
                        return Err(format!("{}: 代入先と値の型が一致しません", target.name));
                    }
                    steps.push(Step::AssignElement { target, value });
                    continue;
                }
            };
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

    /// The array or structure given to an input or output of the shape `formal`, with its name.
    fn whole_argument<'e>(
        caller: &Scope,
        target: &str,
        pin: &str,
        value: &'e Expr,
        formal: &Aggregate,
    ) -> Result<(&'e str, Aggregate)> {
        let Expr::Name(actual) = value else {
            return Err(format!("{target}: 端子 {pin} には配列か構造体のラベルが必要です（添字は整数定数だけです）"));
        };
        Self::part(caller, actual)?
            .filter(|part| part.shape == formal.shape)
            .map(|part| (actual.as_str(), part))
            .ok_or_else(|| format!("{target}: 端子 {pin} と {actual} の型が一致しません"))
    }

    /// A VAR_IN_OUT is written back after the body, over what the body wrote to the same global label
    /// or device itself. GX Works3 has not been compared, so such a call is refused.
    fn check_direct_use(&self, pou: &'a Pou, target: &str, port: &str, actual: &str, rows: &[Rows]) -> Result<()> {
        let (mut seen, mut pending) = (BTreeSet::new(), vec![pou]);
        while let Some(pou) = pending.pop() {
            if !seen.insert(pou.name.as_str()) {
                continue;
            }
            let mut named = syntax::Named::default();
            syntax::named(&pou.body, &mut named);
            for name in named.labels {
                if pou.declarations.iter().any(|decl| decl.name == name) {
                    continue;
                }
                let used = if let Some(own) = self.globals.aggregates.get(name) {
                    own.rows()
                } else if let Some(place) = self.globals.variables.get(name) {
                    vec![place_rows(place)]
                } else if let Some(device) = device::parse(name) {
                    // A pin of a diagram can take two words at a device.
                    let wide = pou.language != "ST" && !device.bit;
                    let first = i64::from(device.address);
                    vec![whole_rows(device.area, first, if wide { 2 } else { 1 })]
                } else if let Some((base, register)) = device::indexed(name) {
                    // Where it points shows only when it runs. It reads its register, too.
                    let register = i64::from(register);
                    vec![whole_rows("Z", register, 1), (base.area.to_owned(), 0..i64::MAX)]
                } else {
                    continue;
                };
                if any_overlap(&used, rows) {
                    return Err(format!(
                        "{target}: {port} に渡す {actual} を、FBの本文でも {name} として直に使う呼出しは未対応です"
                    ));
                }
            }
            pending.extend(pou.declarations.iter().filter_map(|decl| match &decl.ty {
                DeclType::Fb(ty) => self.pous.get(ty),
                _ => None,
            }));
            // A function reaches no global label, but it can name a device.
            pending.extend(named.calls.into_iter().filter_map(|name| self.pous.get(name)));
        }
        Ok(())
    }

    /// Copy between two operands of the same shape.
    fn copy(&mut self, source: &Located, target: &Located, steps: &mut Vec<Step>) -> Result<()> {
        self.budget = usize::try_from(source.shape.size())
            .ok()
            .and_then(|size| self.budget.checked_sub(size))
            .ok_or("PLCopen XMLの実行計画が大きすぎます")?;
        let mut leaves = Vec::new();
        source.shape.leaves(&mut leaves);
        for (offset, ty) in (0..).zip(leaves) {
            steps.push(target.write(offset, ty, source.read(offset, ty)));
        }
        Ok(())
    }

    /// Copy between two that lie across each other. All of a block is read before it is written.
    fn copy_blocks(&mut self, source: &Located, target: &Located, blocks: &[u32], steps: &mut Vec<Step>) -> Result<()> {
        let mut leaves = Vec::new();
        source.shape.leaves(&mut leaves);
        let mut leaves = (0..).zip(leaves);
        for count in blocks {
            let mut values = Vec::new();
            for (offset, ty) in leaves.by_ref().take(*count as usize) {
                let value = source.read(offset, ty);
                let value = if *count == 1 { value } else { self.capture(value, steps)? };
                values.push(target.write(offset, ty, value));
            }
            steps.append(&mut values);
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
        let operator = syntax::diagram_operator(name);
        let inputs: &[&str] = if operator.is_some() {
            &["IN1", "IN2"]
        } else {
            &["IN"]
        };
        let (mut values, mut read_early) = (BTreeMap::new(), Vec::new());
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
                    if contains_later_call(args, arg) {
                        read_early.push((value.clone(), steps.len()));
                    }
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
        if read_early.iter().any(|(value, first)| order::changed(value, &steps[*first..])) {
            return Err(order::refused(name));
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
            let Expr::Name(output) = output else {
                return Err(format!("{name}: 出力の添字には整数定数が必要です"));
            };
            self.store(frame, output, result.clone(), steps)?;
        } else if !expression {
            return Err(format!("{name}: 出力が接続されていません"));
        }
        Ok(Some(result))
    }
}

/// The wires that the inputs of the blocks take.
fn fed_wires<'s>(source: &'s [Statement], fed: &mut BTreeSet<&'s str>) {
    for statement in source {
        match statement {
            Statement::Call(_, args) => fed.extend(args.iter().filter_map(|arg| match arg {
                Argument::Input(_, Expr::Name(wire)) if wire.starts_with('$') => Some(wire.as_str()),
                _ => None,
            })),
            Statement::If(_, yes, no) => {
                fed_wires(yes, fed);
                fed_wires(no, fed);
            }
            _ => {}
        }
    }
}

/// The wires that the calls of `instance` put its output `pin` on.
fn output_wires<'s>(body: &'s [Statement], instance: &str, pin: &str, found: &mut Vec<&'s str>) {
    for statement in body {
        match statement {
            Statement::Call(target, args) if target == instance => {
                found.extend(args.iter().filter_map(|arg| match arg {
                    Argument::Output(name, Expr::Name(wire)) if name == pin => Some(wire.as_str()),
                    _ => None,
                }));
            }
            Statement::If(_, yes, no) => {
                output_wires(yes, instance, pin, found);
                output_wires(no, instance, pin, found);
            }
            _ => {}
        }
    }
}

/// Everything that uses `wire`, apart from the call that writes it: the variable of a DataSink, or None.
fn wire_sinks<'s>(body: &'s [Statement], wire: &str, found: &mut Vec<Option<&'s str>>) {
    for statement in body {
        match statement {
            Statement::DiagramSink(name, Expr::Name(from)) if from == wire => found.push(Some(name)),
            Statement::Call(_, args) if args.iter().any(|arg| matches!(arg, Argument::Output(_, Expr::Name(to)) if to == wire)) => {}
            Statement::If(condition, yes, no) if !matches!(condition, Expr::Name(name) if name == wire) => {
                wire_sinks(yes, wire, found);
                wire_sinks(no, wire, found);
            }
            _ => {
                let mut named = syntax::Named::default();
                syntax::named(std::slice::from_ref(statement), &mut named);
                found.extend(named.labels.contains(wire).then_some(None));
            }
        }
    }
}

fn shared_whole(target: &str) -> String {
    format!("{target}: マクロ型のFBの入力・出力に渡す配列か構造体が、写して渡すほかの引数と重なる呼出しは未対応です")
}

/// The arguments of an FB call without names, with those of its ports. GX Works3 takes them in the declared
/// order, and only when all of them are given.
fn in_order(target: &str, pou: &Pou, args: &[Argument]) -> Result<Vec<Argument>> {
    let ports: Vec<_> = pou
        .declarations
        .iter()
        .filter(|decl| matches!(decl.class, Class::Input | Class::InOut | Class::Output))
        .collect();
    if ports.len() != args.len() {
        return Err(format!("{target}: 引数の数が一致しません（名前を書かない呼出しには、入力と出力の {} 個が全部要ります）", ports.len()));
    }
    let has = |class| ports.iter().any(|decl| decl.class == class);
    if has(Class::InOut) && has(Class::Output) {
        return Err(format!("{target}: VAR_IN_OUTと出力のあるFBの呼出しには、引数の名前を書いてください"));
    }
    ports
        .iter()
        .zip(args)
        .map(|(decl, arg)| match arg {
            Argument::Input(_, value) if decl.class == Class::Output => {
                if !matches!(value, Expr::Name(_) | Expr::Element(_)) {
                    return Err(format!("{target}: 出力ピン {} には変数が必要です", decl.name));
                }
                Ok(Argument::Output(decl.name.clone(), value.clone()))
            }
            Argument::Input(_, value) => Ok(Argument::Input(Some(decl.name.clone()), value.clone())),
            _ => Ok(arg.clone()),
        })
        .collect()
}

/// Add the rows of the retained declarations of scope `id`.
fn retain(rows: &mut Vec<gx3sim_ir::LabelKey>, id: usize, declarations: &[Decl], scope: &Scope) -> Result<()> {
    for (index, decl) in declarations.iter().enumerate().filter(|(_, decl)| decl.retain) {
        let table = format!("_lid/{id}");
        // The latch ranges keep the members of a structure that have devices.
        let own = match scope.aggregates.get(&decl.name) {
            Some(own) => own.rows(),
            None => vec![whole_rows(&table, index as i64 + 1, 1)],
        };
        for (_, own) in own.into_iter().filter(|(own, _)| *own == table) {
            let own = own.start / 16..own.end / 16;
            if rows.len() as u64 + (own.end - own.start) as u64 > MAX_RETAINED {
                return Err(format!("{}: 停電保持の変数が大きすぎます", decl.name));
            }
            rows.extend(own.map(|row| (id.to_string(), row)));
        }
    }
    Ok(())
}

pub(super) fn place_rows(place: &Place) -> Rows {
    if let Some(device) = device::parse(&place.name) {
        let first = i64::from(device.address);
        return whole_rows(device.area, first, points(place.ty));
    }
    if let Some(rows) = operand_bit(&place.name) {
        return rows;
    }
    let (table, row) = place.name.rsplit_once('/').unwrap_or((&place.name, "0"));
    whole_rows(table, row.parse().unwrap_or(0), 1)
}

/// Every row the indexes of an element can reach.
pub(super) fn element_rows(element: &Element) -> Rows {
    let last: i64 = element.indexes.iter().map(|index| (i64::from(index.count) - 1) * index.stride).sum();
    if element.bits {
        return (element.table.clone(), element.first_row..element.first_row + last + 1);
    }
    let own = if element.table.starts_with('_') { 1 } else { points(element.ty) };
    whole_rows(&element.table, element.first_row, last + own)
}

/// Two VAR_IN_OUT must not share rows: the last one written back would undo the other.
fn reserve(used: &mut Vec<Rows>, rows: Vec<Rows>, target: &str, pin: &str, actual: &str) -> Result<()> {
    if any_overlap(used, &rows) {
        return Err(format!("{target}: VAR_IN_OUT {pin} の {actual} は、ほかのVAR_IN_OUTと重なっています"));
    }
    used.extend(rows);
    Ok(())
}

fn numbers_only(expr: &Expr) -> bool {
    match expr {
        Expr::Number { .. } => true,
        Expr::Not(value) | Expr::Negate(value) => numbers_only(value),
        Expr::Binary(_, left, right) => numbers_only(left) && numbers_only(right),
        _ => false,
    }
}

/// Operands of AND, OR, XOR and NOT. GX Works3 does not take `(16#FFFF - 16#00FF)` as a WORD there.
fn bit_operands(operands: &[&Expr]) -> Result<()> {
    fn calculated(expr: &Expr) -> bool {
        match expr {
            Expr::Binary(Binary::Add | Binary::Subtract | Binary::Multiply | Binary::Divide | Binary::Remainder, left, right) => {
                [left, right].into_iter().all(|side| matches!(**side, Expr::Number { .. }) || calculated(side))
            }
            _ => false,
        }
    }
    if operands.iter().any(|operand| calculated(operand)) {
        return Err("AND・OR・XOR・NOT に、数字だけの四則は書けません（GX Works3 も変換エラーにします）".into());
    }
    Ok(())
}

/// Whether an argument after `arg` has a call.
fn contains_later_call(args: &[Argument], arg: &Argument) -> bool {
    args.iter().skip_while(|own| !std::ptr::eq(*own, arg)).skip(1).any(|own| contains_call(argument_value(own)))
}

fn argument_value(arg: &Argument) -> &Expr {
    let (Argument::Input(_, value) | Argument::InOut(_, value) | Argument::Output(_, value)) = arg;
    value
}

fn contains_call(expr: &Expr) -> bool {
    match expr {
        Expr::Element(element) => element.indexes.iter().any(contains_call),
        Expr::Call(..) => true,
        Expr::Binary(_, left, right) => contains_call(left) || contains_call(right),
        Expr::Not(inner) | Expr::Negate(inner) | Expr::Convert(_, _, inner) => contains_call(inner),
        _ => false,
    }
}
