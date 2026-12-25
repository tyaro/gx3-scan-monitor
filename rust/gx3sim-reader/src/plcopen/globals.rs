//! Global labels and constants of the PLCopen XML.
use super::{declaration, elementary, structs::Structs, syntax, Class, Decl, DeclType, Node};
use crate::Result;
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
            if group.flag("retain")? {
                return Err("グローバルラベルの RETAIN は未対応です".into());
            }
            let constant = group.flag("constant")?;
            for var in group.elements("Variable")? {
                globals
                    .add(var, constant, structs)
                    .map_err(|error| format!("グローバルラベル {}: {error}", var.attr("name").unwrap_or("?")))?;
            }
        }
        Ok(globals)
    }

    fn add(&mut self, var: &Node, constant: bool, structs: &Structs) -> Result<()> {
        if self.contains(&syntax::ident(var.attr("name")?)?) {
            return Err("宣言が重複しています".into());
        }
        if constant {
            let (name, value) = read_constant(var)?;
            self.constants.insert(name, value);
            return Ok(());
        }
        let decl = declaration(var, Class::Local, structs)?;
        if let DeclType::Fb(ty) = &decl.ty {
            return Err(format!("型 {ty} は未対応です"));
        }
        self.declarations.push(decl);
        Ok(())
    }

    pub(super) fn contains(&self, name: &str) -> bool {
        self.constants.contains_key(name) || self.declarations.iter().any(|decl| decl.name == name)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.constants.is_empty() && self.declarations.is_empty()
    }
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
        Type::Dint => raw.parse().ok().map(Expr::Dint),
        Type::Real => raw.parse().ok().filter(|value: &f32| value.is_finite()).map(Expr::Real),
    };
    let value = value.ok_or_else(|| format!("定数 {name}: {ty:?} の初期値 {raw} は読めません"))?;
    Ok((name, value))
}

#[cfg(test)]
mod tests;
