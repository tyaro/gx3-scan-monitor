use super::Result;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{c_char, c_int, c_void, CStr};
use std::ptr;

#[link(name = "xml2")]
extern "C" {
    fn xmlFreeTextReader(r: *mut c_void);
    fn xmlTextReaderRead(r: *mut c_void) -> c_int;
    fn xmlTextReaderNodeType(r: *mut c_void) -> c_int;
    fn xmlTextReaderDepth(r: *mut c_void) -> c_int;
    fn xmlTextReaderConstName(r: *mut c_void) -> *const c_char;
    fn xmlTextReaderConstValue(r: *mut c_void) -> *const c_char;
    fn xmlTextReaderConstNamespaceUri(r: *mut c_void) -> *const c_char;
    fn xmlTextReaderMoveToFirstAttribute(r: *mut c_void) -> c_int;
    fn xmlTextReaderMoveToNextAttribute(r: *mut c_void) -> c_int;
    fn xmlTextReaderMoveToElement(r: *mut c_void) -> c_int;
}
struct Reader(*mut c_void);
impl Drop for Reader {
    fn drop(&mut self) {
        unsafe { xmlFreeTextReader(self.0) }
    }
}
// libxml2 returns null or a borrowed NUL-terminated string until the next reader move.
unsafe fn xml_text(p: *const c_char) -> Result<String> {
    if p.is_null() {
        return Ok(String::new());
    }
    CStr::from_ptr(p)
        .to_str()
        .map(str::to_owned)
        .map_err(|_| "invalid worksheet XML text".into())
}
#[derive(Default)]
pub(super) struct Variable {
    pub input: bool,
    pub in_out: bool,
    pub reference: Option<Connection>,
    pub expression: Option<String>,
}
#[derive(Clone)]
pub(super) struct Connection {
    pub source: u32,
    pub formal: Option<String>,
}
#[derive(Default)]
pub(super) struct Block {
    pub name: String,
    pub instance: Option<String>,
    pub order: u32,
    pub inputs: BTreeMap<String, Option<Connection>>,
    pub outputs: BTreeSet<String>,
}
pub(super) struct Diagram {
    pub negated_inputs: BTreeSet<(u32, String)>,
    pub variables: BTreeMap<u32, Variable>,
    pub blocks: BTreeMap<u32, Block>,
}

pub(super) fn read(xml: &[u8]) -> Result<Diagram> {
    read_with_actions(xml, &[])
}

pub(super) fn read_with_actions(
    xml: &[u8],
    actions: &[crate::project::InlineAction],
) -> Result<Diagram> {
    let mut expected: BTreeMap<_, _> = actions
        .iter()
        .map(|action| (action.local_id.as_str(), action.name.as_str()))
        .collect();
    if expected.len() != actions.len() {
        return Err("duplicate FBD inline action ID".into());
    }
    let len = c_int::try_from(xml.len()).map_err(|_| "worksheet XML too long")?;
    // NOERROR, NOWARNING and NONET. DTDs and entity references are rejected below.
    let r = Reader(unsafe {
        crate::xml::reader_for_memory(xml.as_ptr().cast(), len, ptr::null(), 32 | 64 | 2048)
    });
    if r.0.is_null() {
        return Err("invalid worksheet XML".into());
    }
    let mut path = Vec::<String>::new();
    let mut negated_inputs = BTreeSet::new();
    let mut vars = BTreeMap::<u32, Variable>::new();
    let mut blocks = BTreeMap::<u32, Block>::new();
    let mut contacts = BTreeMap::<u32, super::contacts::Contact>::new();
    let mut rails = BTreeMap::<u32, Option<String>>::new();
    let mut owner = None;
    let mut formal = String::new();
    let mut seen_ld = false;
    let mut action_id = None;
    let mut verified_actions = BTreeSet::new();
    loop {
        // The XML buffer and reader stay alive throughout this loop.
        unsafe {
            match xmlTextReaderRead(r.0) {
                0 => break,
                1 => {}
                _ => return Err("malformed worksheet XML".into()),
            }
            let depth =
                usize::try_from(xmlTextReaderDepth(r.0)).map_err(|_| "invalid XML depth")?;
            match xmlTextReaderNodeType(r.0) {
                1 => {
                    path.truncate(depth);
                    let name = xml_text(xmlTextReaderConstName(r.0))?;
                    let namespace = xml_text(xmlTextReaderConstNamespaceUri(r.0))?;
                    // Rich-text comments carry only display content. Keep their XHTML
                    // grammar separate from the operational worksheet elements.
                    if path.get(2).map(String::as_str) == Some("comment") {
                        let parent = path.last().map(String::as_str).unwrap_or("");
                        if !matches!(
                            (parent, name.as_str()),
                            ("comment", "position" | "content" | "addData")
                                | ("addData", "data")
                                | ("data", "commentInformation")
                                | ("content", "html" | "html:html")
                                | ("html" | "html:html", "head" | "body")
                                | ("head", "title")
                                | ("body", "p")
                                | ("p", "br")
                        ) || !(namespace.is_empty()
                            || namespace == "http://www.w3.org/1999/xhtml"
                                && matches!(name.as_str(), "html" | "html:html"))
                        {
                            return Err(format!("unsupported FBD comment element {parent}/{name}"));
                        }
                        path.push(name);
                        continue;
                    }
                    if !namespace.is_empty()
                        && !(namespace == "http://www.w3.org/1999/xhtml"
                            && path.get(2).map(String::as_str) == Some("actionBlock")
                            && path.last().map(String::as_str) == Some("ST")
                            && matches!(name.as_str(), "html" | "html:html"))
                    {
                        return Err("unsupported worksheet namespace".into());
                    }
                    let parent = path.last().map(String::as_str).unwrap_or("");
                    let allowed = match (parent, name.as_str()) {
                        ("", "body") => true,
                        ("body", "LD") if !seen_ld => {
                            seen_ld = true;
                            true
                        }
                        ("LD", "inVariable" | "outVariable" | "inOutVariable" | "block")
                        | ("LD", "actionBlock" | "comment" | "contact" | "leftPowerRail")
                        | ("contact", "position" | "connectionPointIn" | "variable")
                        | ("leftPowerRail", "position" | "connectionPointOut")
                        | ("connectionPointOut", "addData")
                        | ("data", "linkInformation")
                        | ("actionBlock", "position" | "action")
                        | ("action", "relPosition" | "inline")
                        | ("inline", "ST")
                        | ("ST", "html" | "html:html")
                        | (
                            "inVariable" | "outVariable" | "inOutVariable",
                            "position" | "expression",
                        )
                        | (
                            "block",
                            "position" | "inputVariables" | "inOutVariables" | "outputVariables"
                            | "addData",
                        )
                        | ("inputVariables" | "inOutVariables" | "outputVariables", "variable")
                        | ("variable", "connectionPointIn" | "connectionPointOut")
                        | ("connectionPointIn" | "connectionPointOut", "relPosition")
                        | ("outVariable" | "inOutVariable", "connectionPointIn")
                        | ("connectionPointIn", "connection")
                        | ("connection", "position" | "addData")
                        | ("addData", "data")
                        | ("body", "addData")
                        | ("data", "docInformation")
                        | ("docInformation", "version" | "multilineOptions")
                        | (
                            "data",
                            "connectionInformation" | "blockInformation" | "parameterInformations",
                        )
                        | ("parameterInformations", "parameterInformation") => true,
                        _ => false,
                    };
                    if !allowed {
                        return Err(format!("unsupported FBD source element {parent}/{name}"));
                    }
                    let mut attrs = BTreeMap::new();
                    if xmlTextReaderMoveToFirstAttribute(r.0) == 1 {
                        loop {
                            let k = xml_text(xmlTextReaderConstName(r.0))?;
                            let v = xml_text(xmlTextReaderConstValue(r.0))?;
                            if k != "xmlns" && !k.starts_with("xmlns:") {
                                attrs.insert(k, v);
                            }
                            if xmlTextReaderMoveToNextAttribute(r.0) != 1 {
                                break;
                            }
                        }
                        xmlTextReaderMoveToElement(r.0);
                    }
                    let identifier = |key| {
                        attrs
                            .get(key)
                            .and_then(|v| v.parse::<u32>().ok())
                            .filter(|id| *id != 0)
                            .ok_or_else(|| format!("invalid FBD {key}"))
                    };
                    match name.as_str() {
                        "contact" | "leftPowerRail" => {
                            let id = identifier("localId")?;
                            if vars.contains_key(&id)
                                || blocks.contains_key(&id)
                                || verified_actions.contains(&id)
                                || contacts.contains_key(&id)
                                || rails.contains_key(&id)
                            {
                                return Err(format!("duplicate FBD localId {id}"));
                            }
                            let order = identifier("executionOrderId")?;
                            owner = Some(id);
                            if name == "contact" {
                                contacts.insert(id, super::contacts::Contact::new(order, &attrs)?);
                            } else {
                                if attrs.keys().any(|k| {
                                    !matches!(
                                        k.as_str(),
                                        "localId" | "height" | "width" | "executionOrderId"
                                    )
                                }) {
                                    return Err("invalid power rail attributes".into());
                                }
                                rails.insert(id, None);
                            }
                        }
                        "variable" if parent == "contact" => {
                            if !attrs.is_empty() {
                                return Err("unsupported contact variable".into());
                            }
                        }
                        "connectionPointOut" if parent == "leftPowerRail" => {
                            let pin = identifier("formalParameter")?.to_string();
                            if attrs.len() != 1
                                || rails
                                    .get_mut(&owner.ok_or("missing rail")?)
                                    .ok_or("missing rail")?
                                    .replace(pin)
                                    .is_some()
                            {
                                return Err("invalid rail output".into());
                            }
                        }
                        "linkInformation" => {
                            let id = owner.ok_or("missing rail")?;
                            if path.get(2).map(String::as_str) != Some("leftPowerRail")
                                || attrs.get("localId") != rails.get(&id).and_then(Option::as_ref)
                                || identifier("executionOrder").is_err()
                                || attrs.len() != 2
                            {
                                return Err("invalid power rail link information".into());
                            }
                        }
                        "actionBlock" => {
                            let id = identifier("localId")?;
                            if contacts.contains_key(&id)
                                || rails.contains_key(&id)
                                || vars.contains_key(&id)
                                || blocks.contains_key(&id)
                                || !verified_actions.insert(id)
                                || !expected.contains_key(attrs["localId"].as_str())
                                || attrs.keys().any(|k| {
                                    !matches!(
                                        k.as_str(),
                                        "localId" | "width" | "height" | "executionOrderId"
                                    )
                                })
                            {
                                return Err(format!("unverified FBD actionBlock {id}"));
                            }
                            action_id = attrs.remove("localId");
                        }
                        "action"
                            if !matches!(attrs.get("localId"), Some(id) if id == "0")
                                || attrs.len() != 1 =>
                        {
                            return Err("unsupported FBD inline action attributes".into());
                        }
                        "inline" => {
                            let name = action_id.as_deref().and_then(|id| expected.remove(id));
                            if name.is_none()
                                || attrs.len() != 1
                                || name != attrs.get("WorksheetName").map(String::as_str)
                            {
                                return Err(
                                    "FBD inline action name differs from its saved link".into()
                                );
                            }
                        }
                        "html" | "html:html"
                            if attrs.len() != 1
                                || attrs.get("xml:space").map(String::as_str)
                                    != Some("preserve") =>
                        {
                            return Err("unsupported inline ST placeholder".into());
                        }
                        "block" => {
                            if attrs.keys().any(|k| {
                                !matches!(
                                    k.as_str(),
                                    "localId"
                                        | "width"
                                        | "height"
                                        | "executionOrderId"
                                        | "instanceName"
                                        | "typeName"
                                )
                            }) {
                                return Err("unsupported FBD block attributes".into());
                            }
                            let id = identifier("localId")?;
                            let order = identifier("executionOrderId")?;
                            if contacts.contains_key(&id)
                                || rails.contains_key(&id)
                                || vars.contains_key(&id)
                                || blocks.contains_key(&id)
                                || verified_actions.contains(&id)
                            {
                                return Err("duplicate FBD localId".into());
                            }
                            let name = attrs
                                .get("typeName")
                                .filter(|v| !v.is_empty())
                                .ok_or("missing FBD typeName")?
                                .clone();
                            blocks.insert(
                                id,
                                Block {
                                    name,
                                    instance: attrs.get("instanceName").cloned(),
                                    order,
                                    inputs: BTreeMap::new(),
                                    outputs: BTreeSet::new(),
                                },
                            );
                            owner = Some(id);
                        }
                        "variable" => {
                            formal = attrs
                                .get("formalParameter")
                                .filter(|v| !v.is_empty())
                                .ok_or("missing FBD formalParameter")?
                                .clone();
                            if attrs.get("negated").is_some_and(|v| v == "true")
                                && parent == "inputVariables"
                            {
                                negated_inputs.insert((
                                    owner.ok_or("missing negated FBD port owner")?,
                                    formal.clone(),
                                ));
                            }
                            if attrs.iter().any(|(k, v)| {
                                k != "formalParameter"
                                    && !(parent == "inputVariables"
                                        && k == "negated"
                                        && v == "true")
                                    && !(parent == "outputVariables"
                                        && k == "hidden"
                                        && v == "true")
                            }) {
                                return Err("unsupported FBD port attributes".into());
                            }
                            let block = blocks
                                .get_mut(&owner.ok_or("missing FBD port owner")?)
                                .ok_or("missing FBD block")?;
                            let duplicate = if parent == "inOutVariables" {
                                !block.outputs.insert(formal.clone())
                                    || block.inputs.insert(formal.clone(), None).is_some()
                            } else if parent == "inputVariables" {
                                block.inputs.insert(formal.clone(), None).is_some()
                            } else {
                                !block.outputs.insert(formal.clone())
                            };
                            if duplicate {
                                return Err("duplicate FBD formalParameter".into());
                            }
                        }
                        "inVariable" | "outVariable" | "inOutVariable" => {
                            if attrs.keys().any(|k| {
                                !matches!(
                                    k.as_str(),
                                    "localId" | "width" | "height" | "executionOrderId"
                                )
                            }) {
                                return Err(format!("unsupported FBD attributes on {name}"));
                            }
                            let id = identifier("localId")?;
                            if contacts.contains_key(&id)
                                || rails.contains_key(&id)
                                || blocks.contains_key(&id)
                                || verified_actions.contains(&id)
                                || vars
                                    .insert(
                                        id,
                                        Variable {
                                            input: name == "inVariable",
                                            in_out: name == "inOutVariable",
                                            ..Variable::default()
                                        },
                                    )
                                    .is_some()
                            {
                                return Err(format!("duplicate FBD localId {id}"));
                            }
                            owner = Some(id);
                        }
                        "connection" => {
                            if attrs
                                .keys()
                                .any(|k| !matches!(k.as_str(), "refLocalId" | "formalParameter"))
                            {
                                return Err("unsupported FBD connection attributes".into());
                            }
                            let reference = Connection {
                                source: identifier("refLocalId")?,
                                formal: attrs.get("formalParameter").cloned(),
                            };
                            let id = owner.ok_or("missing FBD connection owner")?;
                            if let Some(contact) = contacts.get_mut(&id) {
                                contact.inputs.push(reference);
                                path.push(name);
                                continue;
                            }
                            let slot = if path.get(2).map(String::as_str) == Some("block") {
                                if !matches!(
                                    path.get(3).map(String::as_str),
                                    Some("inputVariables" | "inOutVariables")
                                ) {
                                    return Err("connection to unsupported FBD terminal".into());
                                }
                                blocks.get_mut(&id).and_then(|b| b.inputs.get_mut(&formal))
                            } else {
                                vars.get_mut(&id).map(|v| &mut v.reference)
                            }
                            .ok_or("missing FBD connection owner")?;
                            if slot.replace(reference).is_some() {
                                return Err("multiple FBD input connections".into());
                            }
                        }
                        "LD" | "inputVariables" | "inOutVariables" | "outputVariables"
                        | "expression" | "connectionPointIn" | "connectionPointOut"
                            if !attrs.is_empty() =>
                        {
                            return Err(format!("unsupported FBD {name} attribute"))
                        }
                        "data" => {
                            let supported = match path.get(depth - 2).map(String::as_str) {
                                Some("body") => matches!(
                                    attrs.get("name").map(String::as_str),
                                    Some("docInformation")
                                ),
                                Some("connectionPointOut")
                                    if path.get(2).map(String::as_str) == Some("leftPowerRail") =>
                                {
                                    attrs.get("name").map(String::as_str) == Some("linkInformation")
                                }
                                Some("block") => matches!(
                                    attrs.get("name").map(String::as_str),
                                    Some("blockInformation" | "parameterInformations")
                                ),
                                Some("connection") => matches!(
                                    attrs.get("name").map(String::as_str),
                                    Some("connectionInformation")
                                ),
                                _ => false,
                            };
                            if !supported {
                                return Err("unsupported FBD addData record".into());
                            }
                        }
                        "connectionInformation"
                            if attrs.iter().any(|(k, v)| {
                                !matches!(
                                    k.as_str(),
                                    "useAutoConnector"
                                        | "useUserConnector"
                                        | "invisible"
                                        | "wasExplicitFeedback"
                                ) || v != "false"
                            }) =>
                        {
                            return Err(format!("unsupported FBD connector metadata {attrs:?}"))
                        }
                        _ => {}
                    }
                    path.push(name);
                }
                3 | 4 => {
                    if path.get(2).map(String::as_str) == Some("comment") {
                        continue;
                    }
                    let value = xml_text(xmlTextReaderConstValue(r.0))?;
                    if depth == 4
                        && path.get(2).map(String::as_str) == Some("contact")
                        && path.get(3).map(String::as_str) == Some("variable")
                    {
                        let contact = contacts
                            .get_mut(&owner.ok_or("missing FBD contact")?)
                            .ok_or("missing FBD contact")?;
                        if contact.expression.replace(value).is_some() {
                            return Err("duplicate contact expression".into());
                        }
                    } else if depth == 4 && path.get(3).map(String::as_str) == Some("expression") {
                        let var = vars
                            .get_mut(&owner.ok_or("missing FBD variable")?)
                            .ok_or("missing FBD variable")?;
                        if var.expression.replace(value).is_some() {
                            return Err("duplicate FBD expression".into());
                        }
                    } else if !value.trim().is_empty()
                        && path.last().map(String::as_str) != Some("version")
                    {
                        return Err("unexpected text in FBD source".into());
                    }
                }
                15 => path.truncate(depth),
                13 | 14 => {}
                _ => return Err("unsupported worksheet XML node".into()),
            }
        }
    }
    if !seen_ld {
        return Err("FBD worksheet has no LD source container".into());
    }
    if !expected.is_empty() {
        return Err("FBD worksheet lacks its saved inline action".into());
    }
    let mut diagram = Diagram {
        negated_inputs,
        variables: vars,
        blocks,
    };
    super::contacts::lower(&mut diagram, contacts, rails)?;
    Ok(diagram)
}
