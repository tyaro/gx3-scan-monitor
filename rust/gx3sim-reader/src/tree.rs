//! Read the unencrypted _Project.ztxc trailer of a compressed-save companion.

use flate2::bufread::ZlibDecoder;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{c_char, c_int, c_void, CStr};
use std::{fs, io::Read, path::Path, ptr};

const SIGNATURE: &[u8] = b"7z\xbc\xaf\x27\x1c";
const CONFIG_START: &[u8] = b"\xef\xbb\xbf<?xml";
const CONFIG_END: &[u8] = b"</Project>";
const PROJECT: &str = ".ProjectInfo.Project.";
const TREE_VIEW: &str = ".ProjectInfo.TreeView.";

#[derive(Debug)]
pub struct Tree {
    pub programs: BTreeMap<String, Vec<u64>>,
    pub file_ids: BTreeMap<String, u64>,
    pub execution_folders: BTreeMap<String, String>,
    pub unresolved_order: BTreeSet<String>,
    pub blocks: BTreeMap<u64, TreeBlock>,
    pub sha256: String,
    pub unit: String,
    pub unit_id: String,
    pub app_version: Option<String>,
}

#[derive(Debug)]
pub struct TreeBlock {
    pub language: Option<String>,
    pub body_ids: Vec<u64>,
    pub inline_body_ids: Vec<u64>,
    pub zoom_body_ids: Vec<u64>,
    pub unresolved_body_order: bool,
    explicit_body_order: Option<Vec<u64>>,
    has_sfc_diagram: bool,
}

impl Tree {
    pub fn open(path: &Path) -> Result<Self, String> {
        Ok(Self::open_with_xml(path)?.0)
    }

    pub(crate) fn open_with_xml(path: &Path) -> Result<(Self, Vec<u8>), String> {
        let data =
            fs::read(path).map_err(|err| format!("圧縮保存のプロジェクトを開けません: {err}"))?;
        Self::from_compressed_bytes(&data)
    }

    pub(crate) fn from_compressed_bytes(data: &[u8]) -> Result<(Self, Vec<u8>), String> {
        let (config, tail) = extract(data)?;
        let (unit, unit_id) = parse_config(config)?;
        let raw = inflate(tail)?;
        let mut tree = Self {
            programs: BTreeMap::new(),
            file_ids: BTreeMap::new(),
            execution_folders: BTreeMap::new(),
            unresolved_order: BTreeSet::new(),
            blocks: BTreeMap::new(),
            sha256: hex::encode(Sha256::digest(data)),
            unit,
            unit_id,
            app_version: None,
        };
        tree.read_programs(&raw)?;
        Ok((tree, raw))
    }

    fn read_programs(&mut self, raw: &[u8]) -> Result<(), String> {
        let mut reader = Reader::new(raw, Some(c"UTF-16LE"), "プロジェクトツリーXML")?;
        let mut program: Option<Program> = None;
        let mut file_ids = BTreeSet::new();
        let mut current_block: Option<(u64, c_int)> = None;
        let mut placement = Placement::default();
        while let Some((name, depth)) = reader.element()? {
            if depth == 0 {
                self.app_version = reader.attribute(c"AppVersion")?;
                continue;
            }
            let kind = short(name);
            let view = name.contains(TREE_VIEW);
            let folder = view.then(|| execution_folder(kind)).flatten();
            let view_file = view && kind == "ProgramFile";
            let project_file = name.contains(PROJECT) && kind == "ProgramFile";
            let user_folder = kind == "PrgUserFolder";
            let prg_pou = kind == "PrgPou";
            let body_kind = match kind {
                "ExecuteOrderBody" => Some(BodyKind::Order),
                "SfcDiagramBody" => Some(BodyKind::Sfc),
                "LdBody" => Some(BodyKind::Ld),
                _ if kind.ends_with("Body") => Some(BodyKind::Other),
                _ => None,
            };
            placement.read(depth, folder, view_file, &reader)?;
            if let Some((id, block_depth)) = current_block {
                if depth <= block_depth {
                    current_block = None;
                } else if depth == block_depth + 1 {
                    if let Some(kind) = body_kind {
                        self.blocks.get_mut(&id).unwrap().read_body(kind, &reader)?;
                        continue;
                    }
                }
            }
            if program.as_ref().is_some_and(|p| depth <= p.depth) {
                self.finish_program(program.take().unwrap());
            }
            if project_file {
                if program.is_some() {
                    return Err("入れ子のProgramFileに対応していません。".into());
                }
                let name = reader.attribute(c"Name")?.unwrap_or_default();
                let id = traceability_id(&reader)?;
                if !file_ids.insert(id) || self.file_ids.insert(name.clone(), id).is_some() {
                    return Err(format!(
                        "プログラムファイルが重複しています（{name}, ID={id}）"
                    ));
                }
                program = Some(Program {
                    name,
                    depth,
                    folders: Vec::new(),
                    blocks: Vec::new(),
                });
                continue;
            }
            let Some(program) = program.as_mut() else {
                continue;
            };
            while program.folders.last().is_some_and(|&d| d >= depth) {
                program.folders.pop();
            }
            if depth != program.folders.last().unwrap_or(&program.depth) + 1 {
                continue;
            }
            if user_folder {
                program.folders.push(depth);
            } else if prg_pou {
                let id = traceability_id(&reader)?;
                let block = TreeBlock {
                    language: reader.attribute(c"PouLangType")?,
                    body_ids: Vec::new(),
                    inline_body_ids: Vec::new(),
                    zoom_body_ids: Vec::new(),
                    unresolved_body_order: false,
                    explicit_body_order: None,
                    has_sfc_diagram: false,
                };
                if self.blocks.insert(id, block).is_some() {
                    return Err(format!("PrgPou IDが重複しています（ID={id}）"));
                }
                current_block = Some((id, depth));
                let order = reader
                    .attribute(c"ProgramExecuteOrder")?
                    .as_deref()
                    .and_then(block_order);
                program.blocks.push((id, order));
            }
        }
        if let Some(program) = program {
            self.finish_program(program);
        }
        for block in self.blocks.values_mut() {
            if !block.has_sfc_diagram && !block.zoom_body_ids.is_empty() {
                block.zoom_body_ids.clear();
                block.unresolved_body_order = true;
            }
            if let Some(mut order) = block.explicit_body_order.take() {
                order.retain(|id| {
                    !block.zoom_body_ids.contains(id) && !block.inline_body_ids.contains(id)
                });
                block.body_ids = order;
                block.unresolved_body_order = false;
            } else if block.unresolved_body_order {
                block.body_ids.clear();
            }
        }
        self.execution_folders = placement.finish(&self.file_ids)?;
        Ok(())
    }

    fn finish_program(&mut self, mut program: Program) {
        let mut orders = BTreeSet::new();
        if !program.blocks.is_empty()
            && program
                .blocks
                .iter()
                .all(|(_, order)| order.is_some_and(|n| orders.insert(n)))
        {
            program.blocks.sort_by_key(|(_, order)| *order);
        } else {
            self.unresolved_order.insert(program.name.clone());
        }
        self.programs.insert(
            program.name,
            program.blocks.into_iter().map(|(id, _)| id).collect(),
        );
    }
}

#[derive(Clone, Copy)]
enum BodyKind {
    Order,
    Sfc,
    Ld,
    Other,
}

impl TreeBlock {
    fn read_body(&mut self, kind: BodyKind, reader: &Reader<'_>) -> Result<(), String> {
        if matches!(kind, BodyKind::Order) {
            if self.explicit_body_order.is_some() {
                return Err("ExecuteOrderBodyが複数あります。".into());
            }
            let raw = reader.attribute(c"BodyExecuteOrder")?.unwrap_or_default();
            self.explicit_body_order = Some(
                raw.split(',')
                    .filter(|text| !text.is_empty())
                    .map(hex_id)
                    .collect::<Result<_, _>>()?,
            );
        } else {
            let id = traceability_id(reader)?;
            self.has_sfc_diagram |= matches!(kind, BodyKind::Sfc);
            match reader.attribute(c"FunctionMode")?.as_deref() {
                Some("1" | "1000009") => self.body_ids.push(id),
                Some("2000001") => self.inline_body_ids.push(id),
                Some("80000001" | "40000001") if matches!(kind, BodyKind::Ld) => {
                    self.zoom_body_ids.push(id);
                }
                _ => self.unresolved_body_order = true,
            }
        }
        Ok(())
    }
}

type TreeViewFiles = BTreeMap<u64, String>;

#[derive(Default)]
struct Placement {
    active: Option<(&'static str, c_int)>,
    folders: BTreeMap<&'static str, Vec<TreeViewFiles>>,
}

impl Placement {
    fn read(
        &mut self,
        depth: c_int,
        folder: Option<&'static str>,
        file: bool,
        reader: &Reader<'_>,
    ) -> Result<(), String> {
        if self.active.is_some_and(|(_, parent)| depth <= parent) {
            self.active = None;
        }
        if let Some(folder) = folder {
            self.active = Some((folder, depth));
            self.folders
                .entry(folder)
                .or_default()
                .push(BTreeMap::new());
        } else if let Some((folder, parent)) = self.active {
            if file && depth == parent + 1 {
                let id = traceability_id(reader)?;
                let target = reader.attribute(c"Name")?.unwrap_or_default();
                let files = self.folders.get_mut(folder).unwrap().last_mut().unwrap();
                if files.insert(id, target).is_some() {
                    return Err(format!(
                        "ツリー表示のProgramFile IDが重複しています（{id}）"
                    ));
                }
            }
        }
        Ok(())
    }

    fn finish(self, file_ids: &BTreeMap<String, u64>) -> Result<BTreeMap<String, String>, String> {
        let names: BTreeMap<_, _> = file_ids
            .iter()
            .map(|(name, id)| (id.to_string(), name))
            .collect();
        let mut result = BTreeMap::new();
        for (folder, instances) in self.folders {
            let [files] = instances.as_slice() else {
                continue;
            };
            for target in files.values() {
                if let Some(name) = names.get(target) {
                    if let Some(previous) = result.insert((*name).clone(), folder.to_owned()) {
                        if previous != folder {
                            return Err(format!("ツリー表示の実行種別が重複しています（{name}）"));
                        }
                    }
                }
            }
        }
        Ok(result)
    }
}

fn execution_folder(kind: &str) -> Option<&'static str> {
    match kind {
        "InitialProgram" => Some("initial"),
        "ScanProgram" => Some("scan"),
        "FixedScanProgram" => Some("fixed_scan"),
        "EventProgram" => Some("event"),
        "StandbyProgram" => Some("standby"),
        "NoExecutionType" => Some("no_execution_type"),
        _ => None,
    }
}

struct Program {
    name: String,
    depth: c_int,
    folders: Vec<c_int>,
    blocks: Vec<(u64, Option<i64>)>,
}

fn short(name: &str) -> &str {
    name.rsplit_once('.').map_or(name, |(_, tail)| tail)
}

fn block_order(text: &str) -> Option<i64> {
    let unsigned = text.strip_prefix('-').unwrap_or(text);
    if unsigned.is_empty() || !unsigned.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn traceability_id(reader: &Reader<'_>) -> Result<u64, String> {
    hex_id(&reader.attribute(c"TraceabilityId")?.unwrap_or_default())
}

fn hex_id(id: &str) -> Result<u64, String> {
    if (1..=16).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return u64::from_str_radix(id, 16).map_err(|error| error.to_string());
    }
    Err(format!("TraceabilityId形式未対応（{id:?}）"))
}

pub(crate) fn extract(data: &[u8]) -> Result<(&[u8], &[u8]), String> {
    if !data.starts_with(SIGNATURE) {
        return Err("圧縮保存形式（7z）のプロジェクトを指定してください。".into());
    }
    let marker: Vec<_> = "_Project.ztxc"
        .encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    let mut markers = data
        .windows(marker.len())
        .enumerate()
        .filter(|(_, bytes)| *bytes == marker)
        .map(|(index, _)| index);
    let at = markers.next().ok_or("_Project.ztxc の名称がありません。")? + marker.len();
    if markers.next().is_some() {
        return Err("_Project.ztxc の名称が複数あります。".into());
    }
    let body = &data[at..];
    if !body.starts_with(CONFIG_START) {
        return Err("_Project.ztxc の名称の直後に設定XMLがありません。".into());
    }
    let end = body
        .windows(CONFIG_END.len())
        .position(|window| window == CONFIG_END)
        .ok_or("末尾の設定XMLが閉じていません。")?
        + CONFIG_END.len();
    Ok(body.split_at(end))
}

fn inflate(tail: &[u8]) -> Result<Vec<u8>, String> {
    let (size, zlib) = tail
        .split_at_checked(4)
        .ok_or("_Project.ztxc の展開後サイズがありません。")?;
    let size = u64::from(u32::from_le_bytes(size.try_into().unwrap()));
    let mut raw = Vec::new();
    let mut decoder = ZlibDecoder::new(zlib).take(size + 1);
    decoder
        .read_to_end(&mut raw)
        .map_err(|error| format!("_Project.ztxc を展開できません: {error}"))?;
    if raw.len() as u64 != size {
        return Err(format!(
            "_Project.ztxc の展開後サイズが一致しません（{} / {size}）。",
            raw.len()
        ));
    }
    if raw.len() % 2 != 0 {
        return Err("_Project.ztxc をUTF-16として読めません。".into());
    }
    Ok(raw)
}

fn parse_config(config: &[u8]) -> Result<(String, String), String> {
    let mut reader = Reader::new(config, None, "末尾の設定XML")?;
    let mut attributes = None;
    while let Some((name, depth)) = reader.element()? {
        if depth == 0 && name != "Project" {
            return Err("末尾の設定XMLのルートがProjectではありません。".into());
        }
        if depth == 1 && name == "Config" {
            if attributes.is_some() {
                return Err("末尾の設定XMLにConfigが複数あります。".into());
            }
            if reader.attribute(c"ArchiveType")?.as_deref() != Some("1") {
                return Err("末尾の設定XMLが圧縮保存（ArchiveType=1）ではありません。".into());
            }
            attributes = Some((
                reader.attribute(c"Unit")?.unwrap_or_default(),
                reader.attribute(c"UnitId")?.unwrap_or_default(),
            ));
        }
    }
    attributes.ok_or_else(|| "末尾の設定XMLにConfigがありません。".into())
}

#[link(name = "xml2")]
extern "C" {
    fn xmlFreeTextReader(reader: *mut c_void);
    fn xmlTextReaderRead(reader: *mut c_void) -> c_int;
    fn xmlTextReaderNodeType(reader: *mut c_void) -> c_int;
    fn xmlTextReaderDepth(reader: *mut c_void) -> c_int;
    fn xmlTextReaderConstName(reader: *mut c_void) -> *const c_char;
    fn xmlTextReaderConstNamespaceUri(reader: *mut c_void) -> *const c_char;
    fn xmlTextReaderMoveToAttribute(reader: *mut c_void, name: *const c_char) -> c_int;
    fn xmlTextReaderMoveToAttributeNs(
        reader: *mut c_void,
        name: *const c_char,
        uri: *const c_char,
    ) -> c_int;
    fn xmlTextReaderMoveToElement(reader: *mut c_void) -> c_int;
    fn xmlTextReaderMoveToFirstAttribute(reader: *mut c_void) -> c_int;
    fn xmlTextReaderMoveToNextAttribute(reader: *mut c_void) -> c_int;
    fn xmlTextReaderConstValue(reader: *mut c_void) -> *const c_char;
}

pub(crate) enum XmlEvent<'a> {
    Element(&'a str),
    Text(&'a str),
}

pub(crate) struct Reader<'a> {
    ptr: *mut c_void,
    label: &'static str,
    _input: std::marker::PhantomData<&'a [u8]>,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(
        bytes: &'a [u8],
        encoding: Option<&CStr>,
        label: &'static str,
    ) -> Result<Self, String> {
        const XML_PARSE_NOERROR_NOWARNING_NONET: c_int = (1 << 5) | (1 << 6) | (1 << 11);
        let length =
            c_int::try_from(bytes.len()).map_err(|_| format!("{label}が大きすぎます。"))?;
        // The input lifetime outlives the reader. DTD loading, entity substitution
        // and network loading are disabled.
        let ptr = unsafe {
            crate::xml::reader_for_memory(
                bytes.as_ptr().cast(),
                length,
                encoding.map_or(ptr::null(), CStr::as_ptr),
                XML_PARSE_NOERROR_NOWARNING_NONET,
            )
        };
        if ptr.is_null() {
            return Err(format!("{label}を解析できません。"));
        }
        Ok(Self {
            ptr,
            label,
            _input: std::marker::PhantomData,
        })
    }

    pub(crate) fn element(&mut self) -> Result<Option<(&str, c_int)>, String> {
        Ok(self.next(false)?.and_then(|(event, depth)| match event {
            XmlEvent::Element(name) => Some((name, depth)),
            XmlEvent::Text(_) => None,
        }))
    }

    pub(crate) fn next(
        &mut self,
        include_text: bool,
    ) -> Result<Option<(XmlEvent<'_>, c_int)>, String> {
        const ELEMENT: c_int = 1;
        const DOCUMENT_TYPE: c_int = 10;
        loop {
            // libxml2 owns the returned name until the reader advances.
            unsafe {
                match xmlTextReaderRead(self.ptr) {
                    0 => return Ok(None),
                    1 => {}
                    _ => return Err(self.error()),
                }
                match xmlTextReaderNodeType(self.ptr) {
                    DOCUMENT_TYPE => return Err(self.error()),
                    ELEMENT => {
                        let name = xmlTextReaderConstName(self.ptr);
                        if name.is_null() {
                            return Err(self.error());
                        }
                        let name = CStr::from_ptr(name).to_str().map_err(|_| self.error())?;
                        return Ok(Some((
                            XmlEvent::Element(name),
                            xmlTextReaderDepth(self.ptr),
                        )));
                    }
                    3 | 4 if include_text => {
                        let value = xmlTextReaderConstValue(self.ptr);
                        if value.is_null() {
                            return Err(self.error());
                        }
                        let text = CStr::from_ptr(value).to_str().map_err(|_| self.error())?;
                        return Ok(Some((XmlEvent::Text(text), xmlTextReaderDepth(self.ptr))));
                    }
                    _ => {}
                }
            }
        }
    }

    pub(crate) fn attribute(&self, name: &CStr) -> Result<Option<String>, String> {
        self.read_attribute(unsafe { xmlTextReaderMoveToAttribute(self.ptr, name.as_ptr()) })
    }

    pub(crate) fn attributes(&self) -> Result<BTreeMap<String, String>, String> {
        // Each name and value is copied before moving the reader.
        unsafe {
            let mut result = BTreeMap::new();
            let mut more = xmlTextReaderMoveToFirstAttribute(self.ptr);
            while more == 1 {
                let name = xmlTextReaderConstName(self.ptr);
                let value = xmlTextReaderConstValue(self.ptr);
                if name.is_null() || value.is_null() {
                    return Err(self.error());
                }
                let name = CStr::from_ptr(name).to_str().map_err(|_| self.error())?.to_owned();
                let value = CStr::from_ptr(value).to_str().map_err(|_| self.error())?.to_owned();
                result.insert(name, value);
                more = xmlTextReaderMoveToNextAttribute(self.ptr);
            }
            xmlTextReaderMoveToElement(self.ptr);
            if more != 0 { return Err(self.error()); }
            Ok(result)
        }
    }

    pub(crate) fn attribute_ns(&self, name: &CStr, uri: &CStr) -> Result<Option<String>, String> {
        self.read_attribute(unsafe {
            xmlTextReaderMoveToAttributeNs(self.ptr, name.as_ptr(), uri.as_ptr())
        })
    }

    pub(crate) fn namespace_uri(&self) -> Result<&str, String> {
        let value = unsafe { xmlTextReaderConstNamespaceUri(self.ptr) };
        if value.is_null() {
            Ok("")
        } else {
            unsafe { CStr::from_ptr(value) }
                .to_str()
                .map_err(|_| self.error())
        }
    }

    fn read_attribute(&self, found: c_int) -> Result<Option<String>, String> {
        // Attribute values are copied before returning to the element.
        unsafe {
            match found {
                0 => return Ok(None),
                1 => {}
                _ => return Err(self.error()),
            }
            let value = xmlTextReaderConstValue(self.ptr);
            let value = if value.is_null() {
                Err(self.error())
            } else {
                CStr::from_ptr(value)
                    .to_str()
                    .map(str::to_owned)
                    .map_err(|_| self.error())
            };
            xmlTextReaderMoveToElement(self.ptr);
            value.map(Some)
        }
    }

    fn error(&self) -> String {
        format!("{}を解析できません。", self.label)
    }
}

impl Drop for Reader<'_> {
    fn drop(&mut self) {
        // This reader owns the allocation returned by xmlReaderForMemory.
        unsafe { xmlFreeTextReader(self.ptr) }
    }
}
