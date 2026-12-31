//! Structure types of the PLCopen XML and the label rows their members use.
use super::{elementary, syntax, Class, Decl, DeclType, Kind, Node, Pou};
use crate::Result;
use gx3sim_ir::plcopen::Type;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

/// Where a `[?]` of a path steps: the index range and the rows from one element to the next.
pub(super) struct Span {
    pub(super) lower: i32,
    pub(super) count: u32,
    pub(super) stride: u32,
}

/// The layout of one label: every elementary value takes one row.
#[derive(Clone, PartialEq, Eq)]
pub(super) enum Shape {
    Scalar(Type),
    Array { element: Box<Shape>, lower: i32, count: u32 },
    Struct(Rc<StructType>),
}

pub(super) struct StructType {
    name: String,
    pub(super) members: Vec<(String, u32, Shape)>,
    /// The names of the members as declared, in the same order.
    declared: Vec<String>,
    size: u32,
}

// The names in GlobalNamespace are unique, and GX Works3 assigns by type name.
impl PartialEq for StructType {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}
impl Eq for StructType {}

impl Shape {
    pub(super) fn array(element: Shape, lower: i32, count: u32) -> Result<Self> {
        element
            .size()
            .checked_mul(count)
            .ok_or("配列の要素数が表現できる範囲にありません")?;
        Ok(Self::Array { element: Box::new(element), lower, count })
    }

    pub(super) fn of(ty: &DeclType) -> Option<Self> {
        match ty {
            DeclType::Scalar(ty) => Some(Self::Scalar(*ty)),
            DeclType::Array { element, lower, count } => Some(Self::Array {
                element: Box::new(Self::Scalar(*element)),
                lower: *lower,
                count: *count,
            }),
            DeclType::Struct(shape) => Some(shape.clone()),
            DeclType::Fb(_) => None,
        }
    }

    pub(super) fn size(&self) -> u32 {
        match self {
            Self::Scalar(_) => 1,
            // Checked when the array was made.
            Self::Array { element, count, .. } => element.size() * count,
            Self::Struct(ty) => ty.size,
        }
    }

    /// The type of every row, in row order.
    pub(super) fn leaves(&self, into: &mut Vec<Type>) {
        match self {
            Self::Scalar(ty) => into.push(*ty),
            Self::Array { element, count, .. } => (0..*count).for_each(|_| element.leaves(into)),
            Self::Struct(ty) => ty.members.iter().for_each(|(_, _, shape)| shape.leaves(into)),
        }
    }

    /// How many elementary values GX Works3 copies at once, in row order: an array is read as a whole
    /// before it is written, the members of a structure go one by one. False: not compared with it.
    pub(super) fn blocks(&self, into: &mut Vec<u32>) -> bool {
        match self {
            Self::Scalar(_) => into.push(1),
            Self::Array { element, count, .. } => {
                into.push(*count);
                return matches!(**element, Self::Scalar(Type::Bool | Type::Int | Type::Word | Type::Dint));
            }
            Self::Struct(ty) => return ty.members.iter().all(|(_, _, shape)| shape.blocks(into)),
        }
        true
    }

    /// The name as declared, the row and the type of every elementary value of the label `name`, in row order.
    pub(super) fn named_leaves(&self, name: String, row: u32, into: &mut Vec<(String, u32, Type)>) {
        match self {
            Self::Scalar(ty) => into.push((name, row, *ty)),
            Self::Array { element, lower, count } => (0..*count).for_each(|offset| {
                let index = i64::from(*lower) + i64::from(offset);
                element.named_leaves(format!("{name}[{index}]"), row + offset * element.size(), into);
            }),
            Self::Struct(ty) => ty.members.iter().zip(&ty.declared).for_each(|((_, offset, shape), member)| {
                shape.named_leaves(format!("{name}.{member}"), row + offset, into);
            }),
        }
    }

    /// Follow `[1].MEMBER[2]` from this label. `name` is the whole operand, for messages. A `[?]`
    /// stays at the first element and is returned.
    pub(super) fn follow(&self, name: &str, mut path: &str) -> Result<(u32, &Self, Vec<Span>)> {
        let mut shape = self;
        let mut row = 0;
        let mut spans = Vec::new();
        while !path.is_empty() {
            if let Some(rest) = path.strip_prefix('[') {
                let (index, rest) = rest
                    .split_once(']')
                    .ok_or_else(|| format!("{name}: 添字が不正です"))?;
                let Self::Array { element, lower, count } = shape else {
                    return Err(format!("{name}: 配列でない所に添字があります"));
                };
                if index == "?" {
                    spans.push(Span { lower: *lower, count: *count, stride: element.size() });
                } else {
                    let index = index.parse::<i32>().map_err(|_| format!("{name}: 添字が不正です"))?;
                    let offset = u32::try_from(i64::from(index) - i64::from(*lower))
                        .ok()
                        .filter(|offset| offset < count)
                        .ok_or_else(|| format!("{name}: 配列の添字が宣言範囲外です"))?;
                    row += offset * element.size();
                }
                shape = element;
                path = rest;
            } else {
                let rest = path
                    .strip_prefix('.')
                    .ok_or_else(|| format!("{name}: メンバーの指定が不正です"))?;
                let (member, rest) = rest.split_at(rest.find(['.', '[']).unwrap_or(rest.len()));
                let Self::Struct(ty) = shape else {
                    return Err(format!("{name}: 構造体でない所にメンバー {member} があります"));
                };
                let (_, offset, inner) = ty
                    .members
                    .iter()
                    .find(|(own, ..)| own == member)
                    .ok_or_else(|| format!("{name}: {} にメンバー {member} がありません", ty.name))?;
                row += offset;
                shape = inner;
                path = rest;
            }
        }
        Ok((row, shape, spans))
    }
}

/// `DataTypeDecl` elements, read when a declaration first uses them.
#[derive(Default)]
pub(super) struct Structs<'a> {
    nodes: BTreeMap<String, &'a Node>,
    done: RefCell<BTreeMap<String, Rc<StructType>>>,
    active: RefCell<Vec<String>>,
}

impl<'a> Structs<'a> {
    pub(super) fn read(namespace: &'a Node) -> Result<Self> {
        let mut nodes = BTreeMap::new();
        for node in namespace.all("DataTypeDecl") {
            let name = syntax::ident(node.attr("name")?)?;
            if elementary(&name).is_some() || nodes.insert(name.clone(), node).is_some() {
                return Err(format!("データ型 {name} の定義が重複しています"));
            }
        }
        Ok(Self { nodes, ..Self::default() })
    }

    pub(super) fn contains(&self, name: &str) -> bool {
        self.nodes.contains_key(name)
    }

    pub(super) fn get(&self, name: &str) -> Result<Option<Shape>> {
        let Some(node) = self.nodes.get(name) else {
            return Ok(None);
        };
        if let Some(ty) = self.done.borrow().get(name) {
            return Ok(Some(Shape::Struct(ty.clone())));
        }
        if self.active.borrow().len() >= 16 || self.active.borrow().iter().any(|own| own == name) {
            return Err(format!("構造体 {name}: 自分を含むか、入れ子が深すぎます"));
        }
        self.active.borrow_mut().push(name.to_owned());
        let ty = self.define(name, node);
        self.active.borrow_mut().pop();
        let ty = Rc::new(ty.map_err(|error| format!("構造体 {name}: {error}"))?);
        self.done.borrow_mut().insert(name.to_owned(), ty.clone());
        Ok(Some(Shape::Struct(ty)))
    }

    fn define(&self, name: &str, node: &Node) -> Result<StructType> {
        node.elements("UserDefinedTypeSpec")?;
        let spec = node.required("UserDefinedTypeSpec")?;
        if spec.variant() != "StructTypeSpec" {
            return Err(format!("型定義 {} は未対応です", spec.variant()));
        }
        let mut names = BTreeSet::new();
        let mut members = Vec::new();
        let mut declared = Vec::new();
        let mut size = 0u32;
        for member in spec.elements("Member")? {
            let Decl { name, ty, .. } = super::declaration(member, Class::Local, self)?;
            let shape = Shape::of(&ty).ok_or_else(|| format!("メンバー {name} の型は未対応です"))?;
            if !names.insert(name.clone()) {
                return Err(format!("メンバー {name} が重複しています"));
            }
            let next = size
                .checked_add(shape.size())
                .ok_or("メンバーの数が表現できる範囲にありません")?;
            members.push((name, size, shape));
            declared.push(member.attr("name")?.to_owned());
            size = next;
        }
        if members.is_empty() {
            return Err("メンバーがありません".into());
        }
        Ok(StructType { name: name.to_owned(), members, declared, size })
    }
}

/// The GX3 side has no writer or reader for structure tables, loops and variable indexes yet.
pub(super) fn parse_pous_for_gx3(root: &Node, parse_body: bool) -> Result<BTreeMap<String, Pou>> {
    let namespace = root.required("Types")?.required("GlobalNamespace")?;
    if namespace.all("DataTypeDecl").next().is_some() {
        return Err("構造体を含むPLCopen XMLは、GX3への書込みと照合に未対応です".into());
    }
    let (pous, globals) = super::parse_project(root, parse_body)?;
    if !globals.is_empty() || pous.values().any(|pou| pou.constants) {
        return Err("グローバルラベル・定数を含むPLCopen XMLは、GX3への書込みと照合に未対応です".into());
    }
    for pou in pous.values() {
        if let Some(name) = std::iter::once(&pou.name)
            .chain(pou.declarations.iter().map(|decl| &decl.name))
            .find(|name| !name.is_ascii())
        {
            return Err(format!("{}: 英数字以外の名前 {name} を含むPLCopen XMLは、GX3への書込みと照合に未対応です", pou.name));
        }
        if pou.declarations.iter().any(|decl| decl.retain) {
            return Err(format!("{}: 停電保持を含むPLCopen XMLは、GX3への書込みと照合に未対応です", pou.name));
        }
        if pou.declarations.iter().any(|decl| matches!(decl.class, Class::Input | Class::Output) && matches!(decl.ty, DeclType::Array { .. })) {
            return Err(format!("{}: 入力・出力の配列を含むPLCopen XMLは、GX3への書込みと照合に未対応です", pou.name));
        }
        let word = |ty: &DeclType| matches!(ty, DeclType::Scalar(Type::Word) | DeclType::Array { element: Type::Word, .. });
        if pou.declarations.iter().any(|decl| word(&decl.ty)) {
            return Err(format!("{}: WORDの変数を含むPLCopen XMLは、GX3への書込みと照合に未対応です", pou.name));
        }
        // There are no structures here, so what follows a point is a bit.
        let mut named = syntax::Named::default();
        syntax::named(&pou.body, &mut named);
        if named.members {
            return Err(format!("{}: ワードのビットを含むPLCopen XMLは、GX3への書込みと照合に未対応です", pou.name));
        }
        if syntax::not_for_gx3(&pou.body) {
            return Err(format!(
                "{}: FOR・CASE・変数の添字・EI・DI・DATERD・型変換と、MOD・XOR・名前やかっこに付けた -、INTの範囲を超える定数・16進の定数・実数の定数を含むPLCopen XMLは、GX3への書込みと照合に未対応です",
                pou.name
            ));
        }
    }
    Ok(pous)
}

pub(super) fn check_kind(kind: Kind, declarations: &[Decl]) -> Result<()> {
    if kind == Kind::Function
        && declarations
            .iter()
            .any(|decl| matches!(decl.ty, DeclType::Array { .. } | DeclType::Struct(_)))
    {
        return Err("配列と構造体の宣言はプログラムとFBに対応しています".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
