//! Read the supported IEC 61131-10 source subset without opening a GX3.
mod cells;
mod diagram;
mod globals;
mod gx3_write;
mod gx3_names;
pub mod guide;
mod skeleton;
mod lower;
mod order;
mod syntax;
mod st_diagrams;
mod structs;
pub use st_diagrams::generate_st_diagrams;
pub use gx3_write::{readback, write_standard, Readback, ReadbackError, ReadbackHashes};
pub use skeleton::{build_project, build_skeleton};

use crate::{
    tree::{Reader, XmlEvent},
    Options, Result,
};
use gx3sim_ir::plcopen::Type;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::CString,
    io::Read,
    path::Path,
};
use globals::{Constants, Globals};
use structs::{Shape, Structs};
use syntax::{Expr, Statement};

const NAMESPACE: &str = "www.iec.ch/public/TC65SC65BWG7TF10";
const LIMIT: u64 = 8 * 1024 * 1024;

struct Node {
    tag: String,
    attrs: BTreeMap<String, String>,
    text: String,
    children: Vec<Node>,
}

impl Node {
    fn metadata(&self) -> bool {
        matches!(
            self.tag.as_str(),
            "AddData" | "Documentation" | "RelPosition" | "Size"
        )
    }

    fn all<'a>(&'a self, tag: &'a str) -> impl Iterator<Item = &'a Node> {
        self.children.iter().filter(move |child| child.tag == tag)
    }

    fn one(&self, tag: &str) -> Result<Option<&Node>> {
        let mut matches = self.children.iter().filter(|child| child.tag == tag);
        let first = matches.next();
        if matches.next().is_some() {
            return Err(format!("{}: {tag} が重複しています", self.tag));
        }
        Ok(first)
    }

    fn required(&self, tag: &str) -> Result<&Node> {
        self.one(tag)?
            .ok_or_else(|| format!("{}: {tag} がありません", self.tag))
    }

    fn elements(&self, tag: &str) -> Result<Vec<&Node>> {
        self.children
            .iter()
            .filter(|child| !child.metadata())
            .map(|child| {
                if child.tag != tag {
                    return Err(format!("{}: 未対応の要素 {}", self.tag, child.tag));
                }
                Ok(child)
            })
            .collect()
    }

    fn attr(&self, key: &str) -> Result<&str> {
        self.attrs
            .get(key)
            .map(String::as_str)
            .ok_or_else(|| format!("{}: {key} がありません", self.tag))
    }

    fn number(&self, key: &str) -> Result<u64> {
        self.attr(key)?
            .parse()
            .map_err(|_| format!("{}: {key} が不正です", self.tag))
    }

    fn flag(&self, key: &str) -> Result<bool> {
        match self.attrs.get(key).map(String::as_str) {
            None | Some("false" | "0") => Ok(false),
            Some("true" | "1") => Ok(true),
            _ => Err(format!("{}: {key} が不正です", self.tag)),
        }
    }

    fn variant(&self) -> &str {
        self.attrs
            .get("xsi:type")
            .map_or(self.tag.as_str(), |value| value.rsplit(':').next().unwrap())
    }

    fn no_modifiers(&self) -> Result<()> {
        for key in ["edge", "latch", "storage"] {
            if self.attrs.get(key).is_some_and(|value| value != "none") {
                return Err(format!("{}: {key} は未対応です", self.variant()));
            }
        }
        Ok(())
    }

    fn negate(&self, value: Expr) -> Result<Expr> {
        Ok(if self.flag("negated")? {
            Expr::Not(Box::new(value))
        } else {
            value
        })
    }
}

fn xml(raw: &[u8]) -> Result<Node> {
    let attributes = [
        "functionBlockType",
        "isAccess",
        "name",
        "typeName",
        "xsi:type",
        "type",
        "evaluationOrder",
        "orderWithinParamSet",
        "dimensionNumber",
        "lower",
        "upper",
        "instanceName",
        "parameterName",
        "identifier",
        "operand",
        "negated",
        "edge",
        "latch",
        "storage",
        "connectionPointOutId",
        "refConnectionPointOutId",
        "resourceTypeName",
        "taskName",
        "address",
        "isBitDesignation",
        "wordAddress",
        "wordOffset",
        "bitAddress",
        "bitOffset",
        "retain",
        "constant",
        "value",
    ]
    .map(|name| (name, CString::new(name).unwrap()));
    let mut reader = Reader::new(raw, None, "PLCopen XML")?;
    let mut stack: Vec<Node> = Vec::new();
    while let Some((event, depth)) = reader.next(true)? {
        let depth = depth as usize;
        if depth >= 32 {
            return Err("PLCopen XMLの要素が深すぎます".into());
        }
        match event {
            XmlEvent::Element(name) => {
                let tag = name.rsplit(':').next().unwrap().to_owned();
                if depth == 0 && (tag != "Project" || reader.namespace_uri()? != NAMESPACE) {
                    return Err("IEC 61131-10 の Project が必要です".into());
                }
                while stack.len() > depth && stack.len() > 1 {
                    close_node(&mut stack);
                }
                if stack.len() != depth {
                    return Err("PLCopen XMLの構造が不正です".into());
                }
                let mut attrs = BTreeMap::new();
                for (name, key) in &attributes {
                    let value = if *name == "xsi:type" {
                        reader
                            .attribute_ns(c"type", c"http://www.w3.org/2001/XMLSchema-instance")?
                    } else {
                        reader.attribute(key)?
                    };
                    if let Some(value) = value {
                        attrs.insert((*name).to_owned(), value);
                    }
                }
                stack.push(Node {
                    tag,
                    attrs,
                    text: String::new(),
                    children: vec![],
                });
            }
            XmlEvent::Text(text) if !text.trim().is_empty() || depth == stack.len() => {
                while stack.len() > depth && stack.len() > 1 {
                    close_node(&mut stack);
                }
                stack
                    .last_mut()
                    .ok_or("PLCopen XML: 予期しないテキスト")?
                    .text
                    .push_str(text);
            }
            XmlEvent::Text(_) => {}
        }
    }
    while stack.len() > 1 {
        close_node(&mut stack);
    }
    stack.pop().ok_or("PLCopen XMLが空です".into())
}

fn close_node(stack: &mut Vec<Node>) {
    let child = stack.pop().unwrap();
    stack.last_mut().unwrap().children.push(child);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Program,
    Fb,
    Function,
}

#[derive(PartialEq, Eq)]
enum DeclType {
    Scalar(Type),
    Array { element: Type, lower: i32, count: u32 },
    /// A structure, or an array of structures.
    Struct(Shape),
    Fb(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Input,
    Output,
    InOut,
    Local,
    Temp,
    Result,
}

struct Decl {
    name: String,
    class: Class,
    ty: DeclType,
    /// Keeps its value over a CPU restart.
    retain: bool,
}

impl Decl {
    /// The declaration in a section with this `retain`.
    fn retained(mut self, retain: bool) -> Result<Self> {
        // GX Works3 refuses this too (0x1102102E).
        if retain && matches!(self.ty, DeclType::Fb(_)) {
            return Err(format!("FBのインスタンス {} に停電保持は指定できません。FBの中の変数に指定してください", self.name));
        }
        self.retain = retain;
        Ok(self)
    }
}

struct Pou {
    name: String,
    kind: Kind,
    language: &'static str,
    declarations: Vec<Decl>,
    /// Whether it declares constants. The body already has their values.
    constants: bool,
    /// An FB of the macro type: GX Works3 expands the body at each call, on the arguments themselves.
    macro_type: bool,
    body: Vec<Statement>,
}

/// What GX Works3 keeps in its own section `name` of a node.
fn vendor_data<'n>(node: &'n Node, name: &str) -> impl Iterator<Item = &'n Node> {
    let uri = format!("http://www.mitsubishielectric.com/xml/{name}");
    node.all("AddData")
        .flat_map(|section| section.all("Data"))
        .filter(move |data| data.attrs.get("name") == Some(&uri))
        .flat_map(|data| data.children.iter())
}

/// Whether the file that holds the FB gives it the macro type. Without a file, or without a type, it does not.
fn is_macro_fb(namespace: &Node, fb: &Node) -> bool {
    let Some(file) = vendor_data(fb, "FbPouFile").find_map(|file| file.attrs.get("name")) else {
        return false;
    };
    vendor_data(namespace, "FbFiles").flat_map(|files| files.all("FbFile")).any(|own| {
        own.attrs.get("name").is_some_and(|name| name.eq_ignore_ascii_case(file))
            && own.attrs.get("functionBlockType").is_some_and(|ty| ty == "macro")
    })
}

fn elementary(value: &str) -> Option<Type> {
    match value {
        "BOOL" => Some(Type::Bool),
        "INT" => Some(Type::Int),
        "WORD" => Some(Type::Word),
        "DINT" => Some(Type::Dint),
        "REAL" => Some(Type::Real),
        _ => None,
    }
}

fn parse_pou(
    node: &Node,
    kind: Kind,
    parse_body: bool,
    structs: &Structs,
    globals: &Globals,
) -> Result<Pou> {
    let name = syntax::ident(node.attr("name")?)?;
    if syntax::conversion(&name).is_some() {
        return Err(format!("型変換と同じ名前のPOU {name} は使えません"));
    }
    let mut declarations = Vec::new();
    let mut own_constants = Constants::new();
    let mut parameter_order = BTreeSet::new();
    let mut params = Vec::new();
    if let Some(group) = node.one("Parameters")? {
        for section in group.children.iter().filter(|child| !child.metadata()) {
            let class = match section.tag.as_str() {
                "InputVars" => Class::Input,
                "OutputVars" => Class::Output,
                "InoutVars" => Class::InOut,
                tag => return Err(format!("宣言区分 {tag} は未対応です")),
            };
            let retain = section.flag("retain")?;
            // GX Works3 has no such class, and drops it when it imports the XML.
            if retain && class != Class::Output {
                return Err(format!("{} の停電保持は未対応です", section.tag));
            }
            for var in section.elements("Variable")? {
                let order = var.number("orderWithinParamSet")?;
                if !parameter_order.insert(order) {
                    return Err("orderWithinParamSet が重複しています".into());
                }
                params.push((order, declaration(var, class, structs)?.retained(retain)?));
            }
        }
    }
    params.sort_by_key(|(order, _)| *order);
    declarations.extend(params.into_iter().map(|(_, decl)| decl));
    for section in node.children.iter().filter(|n| !n.metadata()) {
        let class = match section.tag.as_str() {
            "Vars" => Class::Local,
            "TempVars" => Class::Temp,
            "MainBody" | "Parameters" => continue,
            "ResultType" if kind == Kind::Function => continue,
            tag => return Err(format!("POU要素 {tag} は未対応です")),
        };
        let constant = section.flag("constant")?;
        let retain = section.flag("retain")?;
        if retain && (constant || class == Class::Temp) {
            return Err("定数と TempVars に停電保持は指定できません".into());
        }
        if constant && class == Class::Temp {
            return Err("TempVars の定数は未対応です".into());
        }
        for var in section.elements("Variable")? {
            if constant {
                let (name, value) = globals::read_constant(var)?;
                if own_constants.insert(name, value).is_some() {
                    return Err("変数の宣言が重複しています".into());
                }
                continue;
            }
            declarations.push(declaration(var, class, structs)?.retained(retain)?);
        }
    }
    if let Some(result) = node.one("ResultType")? {
        let ty = result
            .required("TypeName")?
            .text
            .trim()
            .to_ascii_uppercase();
        if ty != "VOID" {
            declarations.push(Decl {
                name: name.clone(),
                class: Class::Result,
                ty: DeclType::Scalar(
                    elementary(&ty).ok_or_else(|| format!("未対応の戻り値型 {ty}"))?,
                ),
                retain: false,
            });
        }
    }
    let mut labels = BTreeSet::new();
    if !declarations.iter().map(|decl| &decl.name).chain(own_constants.keys()).all(|name| labels.insert(name)) {
        return Err("変数の宣言が重複しています".into());
    }
    // GX Works3 refuses this too, unless its option allows it.
    if let Some(name) = labels.iter().find(|name| globals.contains(name)) {
        return Err(format!("グローバルラベルと同じ名前のラベル {name} は未対応です"));
    }
    let constants = !own_constants.is_empty();
    // GX Works3 refuses global labels and global constants in a function.
    let none = Globals::default();
    let visible = if kind == Kind::Function { &none } else { globals };
    own_constants.extend(visible.constants.iter().map(|(name, value)| (name.clone(), value.clone())));
    let main = node.required("MainBody")?;
    main.elements("BodyContent")?;
    let content = main.required("BodyContent")?;
    let language = match content.variant() {
        "ST" => "ST",
        "LD" => "LD",
        "FBD" => "FBD",
        lang => return Err(format!("本文言語 {lang} は未対応です")),
    };
    if (kind != Kind::Fb || language != "ST")
        && declarations.iter().any(|decl| decl.class == Class::InOut)
    {
        return Err("VAR_IN_OUTの宣言はSTのFBに対応しています".into());
    }
    structs::check_kind(kind, &declarations)?;
    if kind == Kind::Function && declarations.iter().any(|decl| decl.retain) {
        return Err("ファンクションの変数に停電保持は指定できません".into());
    }
    let body = match (parse_body, language) {
        (false, _) => Vec::new(),
        (true, "ST") => {
            content.elements("ST")?;
            let source = content.required("ST")?;
            if !source.children.is_empty() {
                return Err("ST 本文に未対応の子要素があります".into());
            }
            // A label with such a name stays a label.
            for (name, value) in syntax::hexadecimal(&source.text) {
                if !declarations.iter().chain(&visible.declarations).any(|decl| decl.name == name) {
                    own_constants.entry(name).or_insert(value);
                }
            }
            syntax::st(&source.text, &own_constants)?
        }
        (true, _) => diagram::parse(content, language, declarations.iter().chain(&visible.declarations), &own_constants)?,
    };
    if kind == Kind::Function {
        let mut named = syntax::Named::default();
        syntax::named(&body, &mut named);
        if let Some(name) = named.labels.iter().find(|name| globals.contains(name)) {
            return Err(format!("ファンクションの中では、グローバルラベル {name} は使えません"));
        }
    }
    Ok(Pou {
        name,
        kind,
        language,
        declarations,
        constants,
        macro_type: false,
        body,
    })
}

fn declaration_type(ty: &Node, class: Class, structs: &Structs) -> Result<DeclType> {
    let name = if let Some(spec) = ty.one("InstantlyDefinedType")? {
        ty.elements("InstantlyDefinedType")?;
        if spec.variant() != "ArrayTypeSpec"
            || spec.children.iter().any(|child| {
                !child.metadata() && !matches!(child.tag.as_str(), "BaseType" | "DimensionSpec")
            })
        {
            return Err("未対応の配列型指定です".into());
        }
        let dimension = spec.required("DimensionSpec")?;
        if dimension.number("dimensionNumber")? != 1 {
            return Err("1次元の配列が必要です".into());
        }
        dimension.elements("IndexRange")?;
        let range = dimension.required("IndexRange")?;
        let base = spec.required("BaseType")?;
        base.elements("TypeName")?;
        return array_type(
            class,
            base.required("TypeName")?.text.trim(),
            range.attr("lower")?,
            range.attr("upper")?,
            structs,
        );
    } else {
        ty.elements("TypeName")?;
        syntax::folded(ty.required("TypeName")?.text.trim())
    };
    if let Some(raw) = name.strip_prefix("ARRAY") {
        if let Some(raw) = raw.trim_start().strip_prefix('[') {
            let (bounds, trailing) = raw.split_once(']').ok_or("配列型の ] がありません")?;
            let (lower, upper) = bounds.split_once("..").ok_or("配列の添字範囲が不正です")?;
            let mut parts = trailing.split_whitespace();
            if let (Some("OF"), Some(base), None) = (parts.next(), parts.next(), parts.next()) {
                return array_type(class, base, lower.trim(), upper.trim(), structs);
            }
            return Err("配列の要素型を指定してください".into());
        }
    }
    let name = syntax::ident(&name)?;
    if let Some(ty) = elementary(&name) {
        Ok(DeclType::Scalar(ty))
    } else if let Some(shape) = structs.get(&name)? {
        if !matches!(class, Class::Local | Class::Input | Class::Output | Class::InOut) {
            return Err("構造体はローカルVAR・入力・出力・VAR_IN_OUTに対応しています".into());
        }
        Ok(DeclType::Struct(shape))
    } else if class == Class::Local {
        Ok(DeclType::Fb(name))
    } else {
        Err(format!("未対応の宣言型 {name}"))
    }
}

fn array_type(
    class: Class,
    base: &str,
    lower: &str,
    upper: &str,
    structs: &Structs,
) -> Result<DeclType> {
    if !matches!(class, Class::Local | Class::Input | Class::Output | Class::InOut) {
        return Err("配列はローカルVAR・入力・出力・VAR_IN_OUTに対応しています".into());
    }
    let base = syntax::folded(base);
    let lower = lower.parse::<i32>().map_err(|_| "配列の下限が不正です")?;
    let upper = upper.parse::<i32>().map_err(|_| "配列の上限が不正です")?;
    let count = u32::try_from(i64::from(upper) - i64::from(lower) + 1)
        .ok()
        .filter(|count| *count > 0)
        .ok_or("配列の要素数が表現できる範囲にありません")?;
    if let Some(element) = elementary(&base) {
        return Ok(DeclType::Array { element, lower, count });
    }
    let element = structs.get(&base)?.ok_or("配列の要素型が未対応です")?;
    Ok(DeclType::Struct(Shape::array(element, lower, count)?))
}

fn declaration(node: &Node, class: Class, structs: &Structs) -> Result<Decl> {
    node.elements("Type")?;
    declared(node, class, structs)
}

/// Like `declaration`, when the caller has checked the elements.
fn declared(node: &Node, class: Class, structs: &Structs) -> Result<Decl> {
    if node.attrs.contains_key("address") || node.flag("retain")? {
        return Err("変数ごとの絶対割付・RETAIN は未対応です".into());
    }
    let ty = node.required("Type")?;
    let ty = declaration_type(ty, class, structs)?;
    Ok(Decl {
        name: syntax::ident(node.attr("name")?)?,
        class,
        ty,
        retain: false,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Execution {
    Initial,
    Scan,
    FixedScan,
    Event,
    Standby,
    None,
}

struct Scheduled<'a> {
    file: &'a str,
    program: String,
    execution: Execution,
}

/// The programs of the scan, for the GX3 side, which has no other type yet.
fn schedule(root: &Node) -> Result<Vec<(&str, String)>> {
    executions(root)?
        .into_iter()
        .map(|own| {
            if own.execution != Execution::Scan {
                return Err(format!("{}: スキャン以外の実行種別は、GX3への書込みと照合に未対応です", own.file));
            }
            Ok((own.file, own.program))
        })
        .collect()
}

/// Every program instance in the order of the XML.
fn executions(root: &Node) -> Result<Vec<Scheduled<'_>>> {
    let instances = root.required("Instances")?;
    instances.elements("Configuration")?;
    let configuration = instances.required("Configuration")?;
    let mut result = Vec::new();
    for resource in configuration.children.iter().filter(|child| !child.metadata() && child.tag != "GlobalVars") {
        if resource.tag != "Resource" {
            return Err(format!("Configuration: 未対応の要素 {}", resource.tag));
        }
        let name = resource.attr("name")?;
        let data = resource.required("AddData")?;
        let settings = data
            .all("Data")
            .filter(|node| {
                node.attrs.get("name").is_some_and(|key| {
                    key == "http://www.mitsubishielectric.com/xml/ResourceExecutionType"
                })
            })
            .collect::<Vec<_>>();
        let [setting] = settings.as_slice() else {
            return Err(format!("{name}: 実行種別の設定が必要です"));
        };
        let execution = match setting.required("ResourceExecutionType")?.attr("type")? {
            "initial" => Execution::Initial,
            "scan" => Execution::Scan,
            "standby" => Execution::Standby,
            "noExecution" => Execution::None,
            "fixedScan" => Execution::FixedScan,
            "event" => Execution::Event,
            other => return Err(format!("{name}: 実行種別 {other} は未対応です")),
        };
        let mut programs = resource
            .elements("ProgramInstance")?
            .into_iter()
            .map(|instance| {
                let instance_name = instance.attr("name")?;
                let type_name = instance.attr("typeName")?;
                let program = if type_name == "pou" {
                    instance_name
                } else {
                    type_name
                };
                Ok((instance.number("evaluationOrder")?, syntax::ident(program)?))
            })
            .collect::<Result<Vec<_>>>()?;
        programs.sort_by_key(|(order, _)| *order);
        if programs.windows(2).any(|pair| pair[0].0 == pair[1].0) {
            return Err(format!("{name}: プログラムの実行順が重複しています"));
        }
        result.extend(programs.into_iter().map(|(_, program)| Scheduled { file: name, program, execution }));
    }
    if !result.iter().any(|own| own.execution == Execution::Scan) {
        return Err("PLCopen XMLにスキャン実行する ProgramInstance がありません".into());
    }
    Ok(result)
}

fn read_xml(path: &Path) -> Result<(Node, Vec<u8>)> {
    let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    let mut raw = Vec::new();
    file.take(LIMIT + 1)
        .read_to_end(&mut raw)
        .map_err(|error| error.to_string())?;
    if raw.len() as u64 > LIMIT {
        return Err("PLCopen XML は8 MiBまでです".into());
    }
    Ok((xml(&raw)?, raw))
}

/// Check declaration names before sending a PLCopen XML project to GX Works3.
pub fn check_gx3_names(path: &Path) -> Result<()> {
    read_xml_for_gx3(path).map(|_| ())
}

fn read_xml_for_gx3(path: &Path) -> Result<(Node, Vec<u8>)> {
    let (root, raw) = read_xml(path)?;
    gx3_names::check(&root)?;
    Ok((root, raw))
}

fn parse_project(root: &Node, parse_body: bool) -> Result<(BTreeMap<String, Pou>, Globals)> {
    let namespace = root.required("Types")?.required("GlobalNamespace")?;
    let structs = Structs::read(namespace)?;
    let globals = Globals::read(root, &structs)?;
    let mut pous = BTreeMap::new();
    for node in namespace.children.iter().filter(|node| !node.metadata()) {
        let kind = match node.tag.as_str() {
            "Program" => Kind::Program,
            "FunctionBlock" => Kind::Fb,
            "Function" => Kind::Function,
            "DataTypeDecl" => continue,
            tag => return Err(format!("未対応のPOU定義 {tag}")),
        };
        let name = node.attr("name")?;
        let mut pou = parse_pou(node, kind, parse_body, &structs, &globals).map_err(|error| format!("{name}: {error}"))?;
        pou.macro_type = kind == Kind::Fb && is_macro_fb(namespace, node);
        if structs.contains(&pou.name) || pous.insert(pou.name.clone(), pou).is_some() {
            return Err(format!("POU名 {name} が重複しています"));
        }
    }
    // No ST names a program, and GX Works3 converts a label with the name of one.
    if let Some((name, _)) = pous.iter().find(|(name, pou)| pou.kind != Kind::Program && globals.contains(name)) {
        return Err(format!("グローバルラベル {name} と同じ名前のFBかFUNがあります"));
    }
    Ok((pous, globals))
}

// GX Works3 stores EN/ENO visibility on the FB type, so each graphical
// call site of a generated EN-enabled type must use the same interface.
fn ld_enabled_fbs(root: &Node) -> Result<BTreeSet<String>> {
    let namespace = root.required("Types")?.required("GlobalNamespace")?;
    let mut enabled = BTreeSet::new();
    let mut unconditional = BTreeSet::new();
    for pou in namespace.children.iter().filter(|node| !node.metadata()) {
        let body = pou.required("MainBody")?.required("BodyContent")?;
        let network = match body.variant() {
            "LD" => "Rung",
            "FBD" => "Network",
            _ => continue,
        };
        for block in body.all(network).flat_map(|network| network.all("FbdObject")) {
            if block.variant() != "Block" || !block.attrs.contains_key("instanceName") {
                continue;
            }
            let name = syntax::folded(block.attr("typeName")?);
            let has_enable = block
                .one("InputVariables")?
                .into_iter()
                .flat_map(|inputs| inputs.all("InputVariable"))
                .any(|pin| pin.attrs.get("parameterName").is_some_and(|name| name == "EN"));
            if body.variant() == "LD" && has_enable {
                enabled.insert(name);
            } else {
                unconditional.insert(name);
            }
        }
    }
    if let Some(name) = enabled.intersection(&unconditional).next() {
        return Err(format!("{name}: EN付きLD呼出しとENなしの図面呼出しには別々のFB型を使ってください"));
    }
    Ok(enabled)
}

/// Take out the programs that only stand by or have no execution type: the trial
/// never runs them, so what they contain does not have to be readable.
fn drop_unused_programs(root: &mut Node) -> Result<()> {
    let (mut running, mut unused) = (BTreeSet::new(), BTreeSet::new());
    for Scheduled { program, execution, .. } in executions(root)? {
        match execution {
            Execution::Scan | Execution::Initial | Execution::FixedScan | Execution::Event => running.insert(program),
            Execution::Standby | Execution::None => unused.insert(program),
        };
    }
    let namespace = root
        .children
        .iter_mut()
        .filter(|node| node.tag == "Types")
        .flat_map(|types| &mut types.children)
        .find(|node| node.tag == "GlobalNamespace")
        .ok_or("GlobalNamespace がありません")?;
    for name in unused {
        let program = |node: &Node| {
            node.tag == "Program"
                && node.attr("name").and_then(syntax::ident).is_ok_and(|own| own == name)
        };
        if !namespace.children.iter().any(program) {
            return Err(format!("プログラム {name} がありません"));
        }
        if !running.contains(&name) {
            namespace.children.retain(|node| !program(node));
        }
    }
    Ok(())
}

/// When a fixed scan or an event program runs. The XML does not say it, so the settings have to.
fn trigger(file: &str, execution: Execution, options: &Options) -> Result<gx3sim_ir::Trigger> {
    let fixed = execution == Execution::FixedScan;
    let (own, missing, example) = if fixed {
        ("定周期", "周期", r#"{"fixed_scan":"10ms"}"#)
    } else {
        ("イベント", "起動の条件", r#"{"event":{"bit_on":"M50"}}"#)
    };
    let setting = options.programs.get(file).ok_or_else(|| {
        format!("{file}: {own}実行のプログラムですが、XMLに{missing}がありません。--cpu-settings のJSONの programs に \"{file}\": {example} のように書いてください")
    })?;
    if setting.fixed_scan() != fixed {
        return Err(format!("{file}: XMLでは{own}実行ですが、programs の設定は別の実行種別です"));
    }
    setting.trigger().map_err(|error| format!("{file}: {error}"))
}

pub fn convert(path: &Path, options: &Options) -> Result<(Value, gx3sim_ir::TrialIr)> {
    let latch = options.initial == "latch";
    if !(latch || options.initial == "zero") || options.dm_member.is_some() || options.tree_from.is_some() {
        return Err(
            "PLCopen XML の初期状態には zero か latch を指定し、GX3の圧縮ツリー・保存メモリは指定しないでください"
                .into(),
        );
    }
    let (mut root, raw) = read_xml(path)?;
    drop_unused_programs(&mut root)?;
    let (pous, globals) = parse_project(&root, true)?;
    let ranges = options.latch_ranges.as_deref().map(crate::cpu_settings::trial_latch_ranges).transpose()?;
    // Without a restart no value is kept, so the ranges can be left out.
    if latch || ranges.is_some() {
        globals.check_latched(ranges.as_deref().unwrap_or_default())?;
    }
    let mut lower = lower::Lower::new(&pous, &globals)?;
    let mut plan = Vec::new();
    let mut sheets = Vec::new();
    let mut initial = BTreeSet::new();
    let mut triggers = BTreeMap::new();
    let mut skipped = Vec::new();
    for (index, Scheduled { file: resource, program: name, execution }) in executions(&root)?.into_iter().enumerate() {
        match execution {
            Execution::Scan => {}
            Execution::Initial => {
                initial.insert(resource);
            }
            Execution::FixedScan | Execution::Event => {
                triggers.insert(resource, trigger(resource, execution, options)?);
            }
            // No instruction of the trial can start these.
            Execution::Standby => {
                skipped.push((index + 1, resource, "standby"));
                continue;
            }
            Execution::None => {
                skipped.push((index + 1, resource, "no_execution_type"));
                continue;
            }
        }
        let pou = pous
            .get(&name)
            .filter(|pou| pou.kind == Kind::Program)
            .ok_or_else(|| format!("実行するプログラム {name} がありません"))?;
        let key = (resource.to_owned(), (index + 1).to_string());
        plan.push(
            json!({"program_position":index + 1,"block_position":0,"program_name":resource,
                         "block_name":name,"key":key,"language":pou.language}),
        );
        let steps = lower
            .program(pou)
            .map_err(|error| format!("{resource}/{name}: {error}"))?;
        sheets.push(gx3sim_ir::plcopen::Sheet { key, steps });
    }
    if let Some(name) = options.programs.keys().find(|name| !triggers.contains_key(name.as_str())) {
        return Err(format!("programs の {name} は、XMLの定周期・イベントのプログラムにありません"));
    }
    let fixed = |name: &str| matches!(triggers.get(name), Some(gx3sim_ir::Trigger::FixedScan { .. }));
    if !sheets.iter().any(|sheet| !fixed(&sheet.key.0) && gx3sim_ir::plcopen::Step::enables_interrupts(&sheet.steps)) {
        // The CPU starts with interrupts disabled, so these never run.
        for (index, own) in executions(&root)?.iter().enumerate().filter(|(_, own)| fixed(own.file)) {
            skipped.push((index + 1, own.file, "fixed_scan (no EI)"));
        }
        plan.retain(|sheet| !sheet["program_name"].as_str().is_some_and(fixed));
        sheets.retain(|sheet| !fixed(&sheet.key.0));
        triggers.retain(|_, trigger| !matches!(trigger, gx3sim_ir::Trigger::FixedScan { .. }));
        skipped.sort_by_key(|(position, ..)| *position);
    }
    let mut doc = json!({
        "format": "gx3reader.trial", "version": 2, "model_versions": [],
        "source": {"name":path.file_name().and_then(|name| name.to_str()).ok_or("XMLファイル名が不正です")?,
                   "sha256":hex::encode(Sha256::digest(&raw)), "cpu_model":null},
        "trial": {"initial":options.initial,"control_system":false,"clock":[2026,11,26,12,0,0,4],
                  "indeterminate":"stop","operation_error":options.operation_error,"scans":options.scans,
                  "scan_ms":options.scan_ms,"inputs":options.inputs,"timed_inputs":options.timed_inputs},
        "plan": {"sheets":plan,"not_run":[],"other_languages":{},"skipped_programs":skipped,"initial":initial},
        "labels":{"declarations":{},"fb_tables":[],"member_at":[],"member_locations":[]},
        "initial_state":{"words":[],"bits":[],"labels":null,"timers":[]},
        "rows":[], "plcopen":sheets
    });
    if !triggers.is_empty() {
        // Left out otherwise, so that saved states of other projects still fit.
        doc["plan"]["triggers"] = json!(triggers);
    }
    if !lower.retained.is_empty() {
        doc["retained_labels"] = json!(lower.retained);
    }
    if latch {
        // The XML has no CPU parameters: without the settings, no device is latched.
        doc["latch_ranges"] = json!(ranges.unwrap_or_default());
    }
    let decoded = crate::decode(&doc)?;
    Ok((doc, decoded))
}

/// The SHA-256 of an XML, and every value that an external device can name in its trial: `(name, operand,
/// type code)`, as [`crate::input_labels::InputLabels::external_leaves`] gives for a GX3.
pub fn external_leaves(path: &Path) -> Result<(String, Vec<(String, String, &'static str)>)> {
    let (root, raw) = read_xml(path)?;
    let structs = Structs::read(root.required("Types")?.required("GlobalNamespace")?)?;
    let globals = Globals::read(&root, &structs)?;
    // The rows of the global labels do not depend on the POUs.
    let pous = BTreeMap::new();
    let leaves = lower::Lower::new(&pous, &globals)?
        .global_leaves(&globals.external)
        .into_iter()
        .map(|(name, place)| {
            let code = match place.ty {
                Type::Bool => "Abl",
                Type::Int => "A16s",
                Type::Word => "A16",
                Type::Dint => "A32s",
                Type::Real => "Ar32",
            };
            (name, place.name, code)
        })
        .collect();
    Ok((hex::encode(Sha256::digest(&raw)), leaves))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagram_constants_stay_decimal_int() {
        generate_st_diagrams("D0 := D1 + 32767;", 10, 20).unwrap();
        for source in ["D0 := D1 + 32768;", "D0 := D1 + 16#10;", "M0 := D1 > 40000;"] {
            assert!(generate_st_diagrams(source, 10, 20).is_err(), "{source}");
        }
    }

    #[test]
    fn rejects_set_and_reset_coils_in_direct_trial() {
        let ordinary = generate_st_diagrams("M110 := M100 AND M101;", 10, 20).unwrap();
        assert!(parse_project(&xml(ordinary.as_bytes()).unwrap(), true).is_ok());
        for modifier in ["set", "reset"] {
            let source = ordinary.replace(
                "xsi:type=\"Coil\"",
                &format!("xsi:type=\"Coil\" storage=\"{modifier}\""),
            );
            let error = match parse_project(&xml(source.as_bytes()).unwrap(), true) {
                Ok(_) => panic!("accepted unsupported {modifier} coil"),
                Err(error) => error,
            };
            assert!(error.contains("Coil: storage"), "{error}");
        }
    }

    #[test]
    fn enabled_ladder_fb_infers_dint_and_real_device_sources() {
        use gx3sim_ir::plcopen::{Step, Type, Value};
        let project = br#"<Project xmlns="www.iec.ch/public/TC65SC65BWG7TF10" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
<Types><GlobalNamespace>
  <FunctionBlock name="CopyValues">
    <Parameters>
      <InputVars>
        <Variable name="WideIn" orderWithinParamSet="1"><Type><TypeName>DINT</TypeName></Type></Variable>
        <Variable name="RealIn" orderWithinParamSet="2"><Type><TypeName>REAL</TypeName></Type></Variable>
      </InputVars>
      <OutputVars>
        <Variable name="WideOut" orderWithinParamSet="3"><Type><TypeName>DINT</TypeName></Type></Variable>
        <Variable name="RealOut" orderWithinParamSet="4"><Type><TypeName>REAL</TypeName></Type></Variable>
      </OutputVars>
    </Parameters>
    <MainBody><BodyContent xsi:type="ST"><ST>WideOut := WideIn; RealOut := RealIn;</ST></BodyContent></MainBody>
  </FunctionBlock>
  <Program name="EnableTrial">
    <Vars accessSpecifier="private"><Variable name="CopyUnit"><Type><TypeName>CopyValues</TypeName></Type></Variable></Vars>
    <MainBody><BodyContent xsi:type="LD"><Rung evaluationOrder="1">
      <LdObject xsi:type="LeftPowerRail"><ConnectionPointOut connectionPointOutId="1" /></LdObject>
      <LdObject xsi:type="Contact" operand="M0">
        <ConnectionPointIn><Connection refConnectionPointOutId="1" /></ConnectionPointIn>
        <ConnectionPointOut connectionPointOutId="2" />
      </LdObject>
      <FbdObject xsi:type="DataSource" identifier="D0"><ConnectionPointOut connectionPointOutId="3" /></FbdObject>
      <FbdObject xsi:type="DataSource" identifier="D2"><ConnectionPointOut connectionPointOutId="4" /></FbdObject>
      <FbdObject xsi:type="Block" typeName="CopyValues" instanceName="CopyUnit">
        <InputVariables>
          <InputVariable parameterName="EN"><ConnectionPointIn><Connection refConnectionPointOutId="2" /></ConnectionPointIn></InputVariable>
          <InputVariable parameterName="WideIn"><ConnectionPointIn><Connection refConnectionPointOutId="3" /></ConnectionPointIn></InputVariable>
          <InputVariable parameterName="RealIn"><ConnectionPointIn><Connection refConnectionPointOutId="4" /></ConnectionPointIn></InputVariable>
        </InputVariables>
        <OutputVariables>
          <OutputVariable parameterName="WideOut"><ConnectionPointOut connectionPointOutId="5" /></OutputVariable>
          <OutputVariable parameterName="RealOut"><ConnectionPointOut connectionPointOutId="6" /></OutputVariable>
        </OutputVariables>
      </FbdObject>
      <FbdObject xsi:type="DataSink" identifier="D20"><ConnectionPointIn><Connection refConnectionPointOutId="5" /></ConnectionPointIn></FbdObject>
      <FbdObject xsi:type="DataSink" identifier="D22"><ConnectionPointIn><Connection refConnectionPointOutId="6" /></ConnectionPointIn></FbdObject>
    </Rung></BodyContent></MainBody>
  </Program>
</GlobalNamespace></Types></Project>"#;
        let (pous, globals) = parse_project(&xml(project).unwrap(), true).unwrap();
        let steps = lower::Lower::new(&pous, &globals).unwrap().program(&pous["ENABLETRIAL"]).unwrap();
        let sources = steps.iter().filter_map(|step| match step {
            Step::Assign { value: Value::Read(place), .. } if place.name.starts_with('D') => {
                Some((place.name.as_str(), place.ty))
            }
            _ => None,
        }).collect::<Vec<_>>();
        assert_eq!(sources, [("D0", Type::Dint), ("D2", Type::Real)]);
    }
}
