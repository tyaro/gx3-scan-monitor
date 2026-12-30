//! Global labels and constants of the PLCopen XML.
use super::{cells::Address, declaration, declared, elementary, structs::{Shape, Structs}, syntax, vendor_data, Class, Decl, DeclType, Node};
use crate::{device, Result};
use gx3sim_ir::{plcopen::{row_name, Type}, LatchRange};
use std::collections::BTreeMap;
use syntax::Expr;

mod arrays;

/// The literal that each constant stands for.
pub(super) type Constants = BTreeMap<String, Expr>;

/// Every global label group: GX Works3 reads the labels without the name of their group.
#[derive(Default)]
pub(super) struct Globals {
    pub(super) declarations: Vec<Decl>,
    pub(super) constants: Constants,
    /// The devices of each label that has them.
    pub(super) addresses: BTreeMap<String, Assigned>,
    /// Retained labels with an address, and their devices. The latch ranges of the CPU keep them,
    /// not the label.
    pub(super) latched: Vec<(String, Address)>,
    /// Labels with "Access from External Device", and their names as declared.
    pub(super) external: BTreeMap<String, String>,
}

/// The devices of one label.
pub(super) enum Assigned {
    /// An elementary value or an array of them, with the points of one.
    Whole(Address, i64),
    /// The elementary values of a structure, in row order.
    Members(Vec<Option<Address>>),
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
        let members: Vec<_> = vendor_data(var, "VariableStructDeviceAssignment").collect();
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
        for access in vendor_data(var, "VariableExternalDeviceAccess") {
            if access.flag("isAccess")? {
                self.external.insert(decl.name.clone(), var.attr("name")?.to_owned());
            }
        }
        let assigned = if let Some(address) = address {
            if !members.is_empty() {
                return Err("ラベルとメンバーの両方に番地があります".into());
            }
            let ty = match decl.ty {
                DeclType::Scalar(ty) | DeclType::Array { element: ty, .. } => ty,
                _ => return Err("構造体の番地は、メンバーごとに割り付けてください".into()),
            };
            let count = if let DeclType::Array { count, .. } = decl.ty { Some(count) } else { None };
            Assigned::Whole(read_address(address.attr("address")?, ty, count)?, points(ty))
        } else {
            let leaves = member_addresses(&members, &decl.ty)?;
            if leaves.is_empty() {
                self.declarations.push(decl.retained(retain)?);
                return Ok(());
            }
            Assigned::Members(leaves)
        };
        let (own, partly): (Vec<&Address>, bool) = match &assigned {
            Assigned::Whole(own, _) => (vec![own], false),
            Assigned::Members(leaves) => (leaves.iter().flatten().collect(), leaves.contains(&None)),
        };
        if retain {
            if let Some(own) = own.iter().find(|own| own.bit.is_some()) {
                return Err(format!("停電保持のラベルの番地 {} は未対応です（ワードのビットには割り付けられません）", format!("{}.{:X}", row_name(&own.area, own.first), own.bit.unwrap_or_default())));
            }
            if let Some(own) = own.iter().find(|own| !matches!(own.area.as_str(), "B" | "D" | "W" | "L" | "R" | "ZR")) {
                let device = row_name(&own.area, own.first);
                return Err(format!("停電保持のラベルの番地 {device} は未対応です（B・D・W・L・R・ZR だけに割り付けられます）"));
            }
            self.latched.extend(own.into_iter().map(|own| (decl.name.clone(), own.clone())));
        }
        self.addresses.insert(decl.name.clone(), assigned);
        // The members without an address are kept like any label.
        self.declarations.push(if partly { decl.retained(retain)? } else { decl });
        Ok(())
    }

    pub(super) fn contains(&self, name: &str) -> bool {
        self.constants.contains_key(name) || self.declarations.iter().any(|decl| decl.name == name)
    }

    /// Every retained label with an address has to lie in the latch ranges, as in GX Works3.
    pub(super) fn check_latched(&self, ranges: &[LatchRange]) -> Result<()> {
        let mut ranges: Vec<_> = ranges.iter().collect();
        ranges.sort_by_key(|range| range.start);
        for (name, Address { area, first, points, .. }) in &self.latched {
            let end = first + points;
            // The latch relays need no range.
            if area == "L" {
                continue;
            }
            // The trial of an XML stays in block 0 of the file register, where R and ZR have the same numbers.
            let latched = if area == "R" { "ZR" } else { area };
            // Ranges can follow each other.
            let mut next = *first;
            for range in ranges.iter().filter(|range| range.area == latched) {
                if i64::from(range.start) <= next {
                    next = next.max(range.end as i64);
                }
            }
            if next < end {
                let device = row_name(area, next);
                return Err(format!(
                    "停電保持のグローバルラベル {name} の {device} が、ラッチ範囲に入っていません。--cpu-settings のJSONに \"latch_ranges\": [{{\"device\":\"D\",\"start\":100,\"points\":50,\"latch\":1}}] のようにCPUの設定を書いてください（B・D・W・ZR だけ。R は ZR の範囲で残ります）"
                ));
            }
        }
        Ok(())
    }

    pub(super) fn is_empty(&self) -> bool {
        self.constants.is_empty() && self.declarations.is_empty()
    }
}

/// The devices from the address `raw` of one value, or of an array with `count` of them.
fn read_address(raw: &str, ty: Type, count: Option<u32>) -> Result<Address> {
    let raw = raw.trim();
    let name = raw.to_ascii_uppercase();
    let word_bit = name.split_once('.').and_then(|(word, bit)| {
        let bit = u8::from_str_radix(Some(bit).filter(|bit| bit.len() == 1)?, 16).ok()?;
        Some((device::parse(word).filter(|word| !word.bit && word.area != "Z")?, bit))
    });
    if let Some((word, bit)) = word_bit {
        // An array of one BOOL is an array too.
        if ty != Type::Bool || count.is_some() {
            return Err(format!("ワードのビット {raw} に割り付けられるのは、配列でない BOOL だけです"));
        }
        return Ok(Address { area: word.area.to_owned(), first: word.address.into(), points: 1, bit: Some(bit) });
    }
    let first = device::parse(&name)
        .filter(|first| !matches!(first.area, "Z" | "V" | "DX" | "DY"))
        .ok_or_else(|| format!("番地 {raw} は未対応です"))?;
    if first.bit != (ty == Type::Bool) {
        let need = if ty == Type::Bool { "ビット" } else { "ワード" };
        return Err(format!("{ty:?} の番地 {raw} には{need}デバイスが必要です"));
    }
    let points = i64::from(count.unwrap_or(1)) * points(ty);
    if i64::from(first.address) + points - 1 > i64::from(u32::MAX) {
        return Err(format!("番地 {raw} からの割付が表現できる範囲にありません"));
    }
    Ok(Address { area: first.area.to_owned(), first: first.address.into(), points, bit: None })
}

/// The devices of the elementary values of a structure, in row order. Empty: no member has one.
fn member_addresses(sections: &[&Node], ty: &DeclType) -> Result<Vec<Option<Address>>> {
    let mut leaves = Vec::new();
    for section in sections {
        let DeclType::Struct(shape) = ty else {
            return Err("構造体でないラベルに、メンバーの番地があります".into());
        };
        leaves.resize(shape.size() as usize, None);
        assign_members(section, shape, 0, "", &mut leaves)?;
    }
    if leaves.iter().all(Option::is_none) {
        return Ok(Vec::new());
    }
    Ok(leaves)
}

/// The `Member` elements of `node`, for the structure `shape` that starts at `row`, or its `Array`.
fn assign_members(node: &Node, shape: &Shape, row: u32, path: &str, leaves: &mut [Option<Address>]) -> Result<()> {
    let ty = match shape {
        Shape::Struct(ty) => ty,
        Shape::Array { element, count, .. } if matches!(**element, Shape::Struct(_)) => {
            if node.children.iter().any(|child| child.tag == "Member") {
                return Err(format!("{path}構造体の配列の番地は、Array で割り付けてください"));
            }
            for array in node.elements("Array")? {
                let devices = arrays::assigned(array, element, *count).map_err(|error| format!("{path}{error}"))?;
                for (leaf, device) in leaves[row as usize..].iter_mut().zip(devices) {
                    if device.is_some() && std::mem::replace(leaf, device).is_some() {
                        return Err(format!("{path}番地が重複しています"));
                    }
                }
            }
            return Ok(());
        }
        _ => return Err(format!("{path}構造体でないメンバーに、メンバーの番地があります")),
    };
    for member in node.elements("Member")? {
        let declared = member.attr("name")?;
        let name = syntax::ident(declared)?;
        let (_, offset, shape) = ty
            .members
            .iter()
            .find(|(own, ..)| *own == name)
            .ok_or_else(|| format!("番地を割り付けたメンバー {path}{declared} がありません"))?;
        let row = row + offset;
        let nested = member.one("Struct")?;
        let address = member.attrs.get("address").map(|raw| raw.trim()).filter(|raw| !raw.is_empty());
        if let Some(other) = member.children.iter().find(|child| !child.metadata() && child.tag != "Struct") {
            return Err(format!("{path}{declared}: 番地の割付の要素 {} は未対応です", other.tag));
        }
        if let Some(nested) = nested {
            if address.is_some() {
                return Err(format!("{path}{declared}: 構造体の番地は、メンバーごとに割り付けてください"));
            }
            assign_members(nested, shape, row, &format!("{path}{declared}."), leaves)?;
            continue;
        }
        let Some(raw) = address else { continue };
        let (ty, count) = match shape {
            Shape::Scalar(ty) => (*ty, None),
            Shape::Array { element, count, .. } => match **element {
                Shape::Scalar(ty) => (ty, Some(*count)),
                _ => return Err(format!("{path}{declared}: 構造体の配列の番地は、Array で割り付けてください")),
            },
            Shape::Struct(_) => return Err(format!("{path}{declared}: 構造体の番地は、メンバーごとに割り付けてください")),
        };
        let own = read_address(raw, ty, count).map_err(|error| format!("{path}{declared}: {error}"))?;
        for offset in 0..count.unwrap_or(1) {
            let first = own.first + i64::from(offset) * points(ty);
            let leaf = Address { area: own.area.clone(), first, points: points(ty), bit: own.bit };
            if leaves[(row + offset) as usize].replace(leaf).is_some() {
                return Err(format!("{path}{declared}: 番地が重複しています"));
            }
        }
    }
    Ok(())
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
        Type::Real => gx3sim_ir::real_constant(raw).map(Expr::Real),
    };
    let value = value.ok_or_else(|| format!("定数 {name}: {ty:?} の初期値 {raw} は読めません"))?;
    Ok((name, value))
}

#[cfg(test)]
mod tests;
