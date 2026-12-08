//! Clone registered GX Works3 project and navigation entries from the format references.
use super::{FileGroup, GeneratedPou};
use crate::plcopen::{Class, DeclType, Kind};
use crate::{
    tree::{Reader, XmlEvent},
    Result,
};
use gx3sim_ir::plcopen::Type;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

const BRIDGE_TAG: &str = "ProjectAndTreeViewBridge";
const BRIDGE_ATTR: &str = "TreeView_Project_ElementId";

#[derive(Clone)]
pub(super) struct Element {
    tag: String,
    attrs: BTreeMap<String, String>,
    children: Vec<Element>,
}

impl Element {
    pub(super) fn parse(xml: &[u8]) -> Result<Self> {
        let mut reader = Reader::new(xml, Some(c"UTF-16LE"), "GX3骨組みツリー")?;
        let mut stack: Vec<Element> = Vec::new();
        while let Some((event, depth)) = reader.next(true)? {
            match event {
                XmlEvent::Element(tag) => {
                    if !(0..64).contains(&depth) {
                        return Err("GX3のツリーが深すぎます".into());
                    }
                    let tag = tag.to_owned();
                    while stack.len() > depth as usize && stack.len() > 1 {
                        close(&mut stack);
                    }
                    if stack.len() != depth as usize {
                        return Err("GX3のツリー構造が不正です".into());
                    }
                    stack.push(Self {
                        tag,
                        attrs: reader.attributes()?,
                        children: Vec::new(),
                    });
                }
                XmlEvent::Text(text) if !text.trim().is_empty() => {
                    return Err("GX3ツリーで本文テキストを含む要素は未対応です".into())
                }
                _ => {}
            }
        }
        while stack.len() > 1 {
            close(&mut stack);
        }
        stack.pop().ok_or("GX3のツリーが空です".into())
    }

    fn tag(&self) -> &str {
        self.tag.rsplit('.').next().unwrap()
    }

    fn attr(&self, name: &str) -> Result<&str> {
        self.attrs
            .get(name)
            .map(String::as_str)
            .ok_or_else(|| format!("{}: {name} がありません", self.tag()))
    }

    fn id(&self) -> Result<u64> {
        parse_id(self.attr("TraceabilityId")?)
    }

    fn child(&self, tag: &str) -> Result<&Self> {
        one(self.children.iter().filter(|node| node.tag() == tag), tag)
    }

    fn list<'a>(&'a self, out: &mut Vec<&'a Self>) {
        out.push(self);
        for child in &self.children {
            child.list(out);
        }
    }

    fn find_mut(&mut self, tag: &str, name: Option<&str>) -> Option<&mut Self> {
        if self.tag() == tag
            && name.is_none_or(|value| self.attrs.get("Name").is_some_and(|n| n == value))
        {
            return Some(self);
        }
        self.children
            .iter_mut()
            .find_map(|child| child.find_mut(tag, name))
    }

    fn sorted(&mut self) -> Result<()> {
        let ids = self
            .children
            .iter()
            .map(|node| node.id().map(|id| format!("{id:016x}")))
            .collect::<Result<Vec<_>>>()?;
        self.attrs.insert("SortedChildID".into(), ids.join(","));
        Ok(())
    }

    pub(super) fn program_settings_name(&self) -> Result<String> {
        let mut entries = Vec::new();
        self.list(&mut entries);
        let id = one(
            entries
                .into_iter()
                .filter(|entry| entry.tag() == "ParameterCpuProgramSetting"),
            "ParameterCpuProgramSetting",
        )?
        .id()?;
        Ok(format!("{id:016x}.w3pa"))
    }

    pub(super) fn xml(&self) -> String {
        let mut out = String::from('\u{feff}');
        self.serialize(&mut out);
        out
    }

    fn serialize(&self, out: &mut String) {
        write!(out, "<{}", self.tag).unwrap();
        for (key, value) in &self.attrs {
            write!(out, " {key}=\"").unwrap();
            for c in value.chars() {
                match c {
                    '&' => out.push_str("&amp;"),
                    '<' => out.push_str("&lt;"),
                    '"' => out.push_str("&quot;"),
                    '\n' => out.push_str("&#10;"),
                    '\r' => out.push_str("&#13;"),
                    '\t' => out.push_str("&#9;"),
                    _ => out.push(c),
                }
            }
            out.push('"');
        }
        if self.children.is_empty() {
            out.push_str(" />");
        } else {
            out.push('>');
            for child in &self.children {
                child.serialize(out);
            }
            write!(out, "</{}>", self.tag).unwrap();
        }
    }
}

fn close(stack: &mut Vec<Element>) {
    let child = stack.pop().unwrap();
    stack.last_mut().unwrap().children.push(child);
}

fn parse_id(text: &str) -> Result<u64> {
    u64::from_str_radix(text, 16).map_err(|_| format!("不正なGX3要素ID: {text}"))
}

fn one<'a>(mut nodes: impl Iterator<Item = &'a Element>, what: &str) -> Result<&'a Element> {
    let node = nodes.next().ok_or_else(|| format!("{what} がありません"))?;
    if nodes.next().is_some() {
        return Err(format!("{what} が重複しています"));
    }
    Ok(node)
}

struct Seed<'a> {
    all: Vec<&'a Element>,
    paired: BTreeMap<u64, &'a Element>,
}

impl<'a> Seed<'a> {
    fn new(seed: &'a Element) -> Result<Self> {
        let mut all = Vec::new();
        seed.list(&mut all);
        let bridge = one(
            all.iter().copied().filter(|n| n.tag() == BRIDGE_TAG),
            BRIDGE_TAG,
        )?;
        let by_id = all
            .iter()
            .map(|node| Ok((node.id()?, *node)))
            .collect::<Result<BTreeMap<_, _>>>()?;
        let mut paired = BTreeMap::new();
        for (key, pair) in &bridge.attrs {
            if key.starts_with(BRIDGE_ATTR) {
                let (project, view) = pair
                    .split_once(',')
                    .ok_or("書式見本のナビゲーション参照が不正です")?;
                let view = by_id
                    .get(&parse_id(view)?)
                    .ok_or("書式見本のナビゲーション要素がありません")?;
                if paired.insert(parse_id(project)?, *view).is_some() {
                    return Err("書式見本のナビゲーション参照が重複しています".into());
                }
            }
        }
        Ok(Self { all, paired })
    }

    fn choose(&self, kind: &str, body: Option<&str>) -> Result<&'a Element> {
        self.all
            .iter()
            .copied()
            .find(|n| {
                n.tag() == kind
                    && n.id().is_ok_and(|id| self.paired.contains_key(&id))
                    && body.is_none_or(|body| n.child(body).is_ok())
            })
            .ok_or_else(|| format!("書式見本に {kind} {body:?} がありません"))
    }
}

struct Ids<'a> {
    namespace: &'a [u8],
    next: u64,
    used: BTreeSet<u64>,
    bridge: Vec<(u64, u64)>,
}

impl Ids<'_> {
    fn allocate(&mut self) -> u64 {
        loop {
            self.next += 1;
            let mut hash = Sha256::new();
            hash.update(self.namespace);
            hash.update(self.next.to_le_bytes());
            let digest = hash.finalize();
            let value = u64::from_le_bytes(digest[..8].try_into().unwrap());
            if value != 0 && self.used.insert(value) {
                return value;
            }
        }
    }

    fn clone_pair(
        &mut self,
        origin: &Element,
        seed: &Seed<'_>,
        name: &str,
    ) -> Result<(Element, Element)> {
        let view = seed
            .paired
            .get(&origin.id()?)
            .ok_or("書式見本のナビゲーション参照がありません")?;
        let project_id = self.allocate();
        let view_id = self.allocate();
        self.bridge.push((project_id, view_id));
        let create = |node: &Element, id: u64, name: String| {
            let mut attrs = node.attrs.clone();
            attrs.remove("SortedChildID");
            attrs.insert("TraceabilityId".into(), format!("{id:016x}"));
            attrs.insert("Name".into(), name);
            Element {
                tag: node.tag.clone(),
                attrs,
                children: Vec::new(),
            }
        };
        Ok((
            create(origin, project_id, name.into()),
            create(view, view_id, project_id.to_string()),
        ))
    }
}

pub(super) fn extend<'a>(
    target: &mut Element,
    seed: &Element,
    groups: &[FileGroup<'a>],
    namespace: &[u8],
    enabled_fbs: &BTreeSet<String>,
) -> Result<Vec<GeneratedPou<'a>>> {
    let mut all = Vec::new();
    target.list(&mut all);
    let used = all
        .iter()
        .map(|node| node.id())
        .collect::<Result<BTreeSet<_>>>()?;
    let seed = Seed::new(seed)?;
    let mut ids = Ids {
        namespace,
        next: 0,
        used,
        bridge: Vec::new(),
    };
    for (tag, name) in [
        ("ProgramFolder", Some("ProgramFolder")),
        ("ScanProgram", None),
        ("FbFunFolder", None),
        ("FbAndFunFolder", None),
    ] {
        let folder = target
            .find_mut(tag, name)
            .ok_or_else(|| format!("テンプレートに {tag} がありません"))?;
        if folder
            .children
            .iter()
            .any(|n| matches!(n.tag(), "ProgramFile" | "FbFile" | "FunFile"))
        {
            return Err("パラメータのみの空のGX3テンプレートが必要です".into());
        }
    }
    let mut generated = Vec::new();
    for group in groups {
        let kind = group.pous[0].pou.kind;
        let (file_kind, pou_kind, parent, parent_name, view_parent) = match kind {
            Kind::Program => (
                "ProgramFile",
                "PrgPou",
                "ProgramFolder",
                Some("ProgramFolder"),
                "ScanProgram",
            ),
            Kind::Fb => ("FbFile", "FbPou", "FbFunFolder", None, "FbAndFunFolder"),
            Kind::Function => ("FunFile", "FunPou", "FbFunFolder", None, "FbAndFunFolder"),
        };
        let (mut file, mut view) =
            ids.clone_pair(seed.choose(file_kind, None)?, &seed, &group.name)?;
        for (index, source) in group.pous.iter().enumerate() {
            let body_tag = match source.pou.language {
                "ST" => "StBody",
                "LD" => "LdBody",
                _ => "FbdLdBody",
            };
            let origin = seed.choose(pou_kind, Some(body_tag))?;
            let (mut project, mut nav) = ids.clone_pair(origin, &seed, source.name)?;
            if kind == Kind::Program {
                project
                    .attrs
                    .insert("ProgramExecuteOrder".into(), (index + 1).to_string());
            }
            if kind == Kind::Fb && enabled_fbs.contains(&source.pou.name) {
                project.attrs.insert("FbPouUseENENO".into(), "1".into());
            }
            if kind == Kind::Function {
                let ty = source
                    .pou
                    .declarations
                    .iter()
                    .find_map(|decl| match (decl.class, &decl.ty) {
                        (Class::Result, DeclType::Scalar(Type::Bool)) => Some("BOOL"),
                        (Class::Result, DeclType::Scalar(Type::Int)) => Some("INT"),
                        (Class::Result, DeclType::Scalar(Type::Dint)) => Some("DINT"),
                        (Class::Result, DeclType::Scalar(Type::Real)) => Some("REAL"),
                        _ => None,
                    })
                    .unwrap_or("@VOID");
                project.attrs.insert("FunPouReturnValue".into(), ty.into());
            }
            let old_label = origin.child("LocalLabel")?;
            let old_body = origin.child(body_tag)?;
            let (label, label_view) = ids.clone_pair(old_label, &seed, old_label.attr("Name")?)?;
            let (body, body_view) = ids.clone_pair(old_body, &seed, old_body.attr("Name")?)?;
            generated.push(GeneratedPou {
                source: *source,
                id: project.id()?,
                label: label.id()?,
                body: body.id()?,
                seed_label: old_label.id()?,
                seed_body: old_body.id()?,
            });
            project.children.extend([label, body]);
            nav.children.extend([label_view, body_view]);
            nav.sorted()?;
            file.children.push(project);
            view.children.push(nav);
        }
        view.sorted()?;
        target
            .find_mut(parent, parent_name)
            .unwrap()
            .children
            .push(file);
        let folder = target.find_mut(view_parent, None).unwrap();
        folder.children.push(view);
        folder.sorted()?;
    }
    let bridge = target
        .find_mut(BRIDGE_TAG, None)
        .ok_or("テンプレートにナビゲーション対応表がありません")?;
    let mut index = bridge
        .attrs
        .keys()
        .filter_map(|key| key.strip_prefix(BRIDGE_ATTR)?.parse::<usize>().ok())
        .max()
        .map_or(0, |index| index + 1);
    for (project, view) in ids.bridge {
        bridge.attrs.insert(
            format!("{BRIDGE_ATTR}{index}"),
            format!("{project:016x},{view:016x}"),
        );
        index += 1;
    }
    Ok(generated)
}
