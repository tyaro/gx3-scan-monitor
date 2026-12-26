//! Global labels and constants of the PLCopen XML.
use super::{declaration, declared, elementary, structs::Structs, syntax, Class, Decl, DeclType, Node};
use crate::{device, Result};
use gx3sim_ir::plcopen::Type;
use std::collections::BTreeMap;
use syntax::Expr;

/// The literal that each constant stands for.
pub(super) type Constants = BTreeMap<String, Expr>;

/// Every global label group: GX Works3 reads the labels without the name of their group.
#[derive(Default)]
pub(super) struct Globals {
    pub(super) declarations: Vec<Decl>,
    pub(super) constants: Constants,
    /// The first device of each label that has one.
    pub(super) addresses: BTreeMap<String, Address>,
}

#[derive(Debug, PartialEq)]
pub(super) struct Address {
    pub(super) area: String,
    pub(super) first: i64,
}

/// Device points one value takes.
pub(super) fn points(ty: Type) -> i64 {
    match ty {
        Type::Bool | Type::Int | Type::Word => 1,
        Type::Dint | Type::Real => 2,
    }
}

impl Globals {
    pub(super) fn read(root: &Node, structs: &Structs) -> Result<Self> {
        let mut globals = Self::default();
        let Some(configuration) = root
            .one("Instances")?
            .map(|instances| instances.one("Configuration"))
            .transpose()?
            .flatten()
        else {
            return Ok(globals);
        };
        for group in configuration.all("GlobalVars") {
            let constant = group.flag("constant")?;
            let retain = group.flag("retain")?;
            if constant && retain {
                return Err("グローバルの定数に停電保持は指定できません".into());
            }
            for var in group.elements("Variable")? {
                globals
                    .add(var, constant, retain, structs)
                    .map_err(|error| format!("グローバルラベル {}: {error}", var.attr("name").unwrap_or("?")))?;
            }
        }
        Ok(globals)
    }

    fn add(&mut self, var: &Node, constant: bool, retain: bool, structs: &Structs) -> Result<()> {
        if self.contains(&syntax::ident(var.attr("name")?)?) {
            return Err("宣言が重複しています".into());
        }
        if constant {
            let (name, value) = read_constant(var)?;
            self.constants.insert(name, value);
            return Ok(());
        }
        let address = var.one("Address")?;
        let decl = if address.is_none() {
            declaration(var, Class::Local, structs)?
        } else {
            if let Some(other) = var
                .children
                .iter()
                .find(|child| !child.metadata() && !matches!(child.tag.as_str(), "Type" | "Address"))
            {
                return Err(format!("未対応の要素 {}", other.tag));
            }
            declared(var, Class::Local, structs)?
        };
        if let DeclType::Fb(ty) = &decl.ty {
            return Err(format!("型 {ty} は未対応です"));
        }
        if let Some(address) = address {
            // GX Works3 takes a device of the latch ranges here, and the XML does not have the ranges.
            if retain {
                return Err("番地を割り付けた停電保持のラベルは未対応です（XMLにラッチ範囲が無いため）".into());
            }
            self.addresses.insert(decl.name.clone(), read_address(address.attr("address")?.trim(), &decl.ty)?);
        }
        self.declarations.push(decl.retained(retain)?);
        Ok(())
    }

    pub(super) fn contains(&self, name: &str) -> bool {
        self.constants.contains_key(name) || self.declarations.iter().any(|decl| decl.name == name)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.constants.is_empty() && self.declarations.is_empty()
    }
}

fn read_address(raw: &str, ty: &DeclType) -> Result<Address> {
    let (ty, count) = match ty {
        DeclType::Scalar(ty) => (*ty, 1),
        DeclType::Array { element, count, .. } => (*element, *count),
        _ => return Err(format!("構造体の番地の割付 {raw} は未対応です")),
    };
    let name = raw.to_ascii_uppercase();
    let first = device::parse(&name)
        .filter(|first| !matches!(first.area, "Z" | "V" | "DX" | "DY"))
        .ok_or_else(|| format!("番地 {raw} は未対応です"))?;
    if first.bit != (ty == Type::Bool) {
        let need = if ty == Type::Bool { "ビット" } else { "ワード" };
        return Err(format!("{ty:?} の番地 {raw} には{need}デバイスが必要です"));
    }
    let last = i64::from(first.address) + i64::from(count) * points(ty) - 1;
    if last > i64::from(u32::MAX) {
        return Err(format!("番地 {raw} からの割付が表現できる範囲にありません"));
    }
    Ok(Address { area: first.area.to_owned(), first: first.address.into() })
}

/// A `Variable` of a group with `constant="true"`: a scalar with an initial value.
pub(super) fn read_constant(var: &Node) -> Result<(String, Expr)> {
    let name = syntax::ident(var.attr("name")?)?;
    if let Some(other) = var
        .children
        .iter()
        .find(|child| !child.metadata() && !matches!(child.tag.as_str(), "Type" | "InitialValue"))
    {
        return Err(format!("定数 {name}: 未対応の要素 {}", other.tag));
    }
    let ty = var.required("Type")?;
    ty.elements("TypeName")?;
    let ty = ty.required("TypeName")?.text.trim().to_ascii_uppercase();
    let ty = elementary(&ty).ok_or_else(|| format!("定数 {name}: 型 {ty} は未対応です"))?;
    let initial = var
        .one("InitialValue")?
        .ok_or_else(|| format!("定数 {name}: 初期値がありません"))?;
    initial.elements("SimpleValue")?;
    let raw = initial.required("SimpleValue")?.attr("value")?.trim();
    let value = match ty {
        Type::Bool if raw.eq_ignore_ascii_case("TRUE") => Some(Expr::Bool(true)),
        Type::Bool if raw.eq_ignore_ascii_case("FALSE") => Some(Expr::Bool(false)),
        Type::Bool => None,
        Type::Int => raw.parse().ok().map(Expr::Int),
        Type::Word => syntax::number(raw).and_then(|value| value.try_into().ok()).map(Expr::Word),
        Type::Dint => raw.parse().ok().map(Expr::Dint),
        Type::Real => raw.parse().ok().filter(|value: &f32| value.is_finite()).map(Expr::Real),
    };
    let value = value.ok_or_else(|| format!("定数 {name}: {ty:?} の初期値 {raw} は読めません"))?;
    Ok((name, value))
}

#[cfg(test)]
mod tests;
