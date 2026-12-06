//! Join the linear SFC source graph to the converted per-step MIL and LD Zoom rows.
use crate::archive::Archive;
use crate::database::{Database, Value};
use crate::mil::{self, MilEntry};
use crate::tree::Reader;
use crate::Result;
use serde_json::{json, Value as Json};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CStr;

#[derive(Debug)]
pub(crate) struct ZoomRow {
    pub body_member: String,
    pub mil_member: String,
    pub row_id: String,
    pub pos: f64,
}
#[derive(Debug)]
pub(crate) struct Block {
    pub number: u32,
    pub graph: Json,
    pub zoom_rows: Vec<ZoomRow>,
}

struct StepShape {
    initial: bool,
    action: bool,
    transition: u32,
    condition: String,
    target: Option<u32>,
}
#[derive(Default)]
struct Node {
    kind: String,
    initial: bool,
    incoming: Option<u32>,
    reference: Option<String>,
    step: Option<Option<u32>>,
    transition: Option<u32>,
}

fn numeric(text: &str) -> Result<u32> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("invalid SFC number {text:?}"));
    }
    text.parse()
        .map_err(|_| format!("SFC number out of range {text}"))
}
fn attr(r: &Reader, key: &CStr) -> Result<String> {
    r.attribute(key)?
        .ok_or_else(|| format!("missing SFC XML attribute {key:?}"))
}
fn only<T>(slot: &mut Option<T>, value: T, what: &str) -> Result<()> {
    if slot.replace(value).is_some() {
        return Err(format!("duplicate SFC {what}"));
    }
    Ok(())
}
fn shape(xml: &[u8]) -> Result<BTreeMap<u32, StepShape>> {
    let mut r = Reader::new(xml, None, "SFC worksheet XML")?;
    let mut path = Vec::<String>::new();
    let mut nodes = BTreeMap::<u32, Node>::new();
    let mut owner = None;
    let mut has_sfc = false;
    while let Some((tag, depth)) = r.element()? {
        let tag_owned = tag.to_owned();
        let tag = tag_owned.as_str();
        let depth = usize::try_from(depth).map_err(|_| "invalid XML depth")?;
        path.truncate(depth);
        path.push(tag.to_owned());
        if depth == 0 && tag != "body" {
            return Err("expected SFC worksheet body".into());
        }
        if depth == 1 && tag == "SFC" {
            if has_sfc {
                return Err("duplicate worksheet SFC graph".into());
            }
            has_sfc = true;
        }
        if path.get(1).map(String::as_str) != Some("SFC") {
            continue;
        }
        if depth == 2 {
            if !matches!(tag, "step" | "actionBlock" | "transition") {
                return Err(format!("unsupported SFC node {tag}"));
            }
            let id = numeric(&attr(&r, c"localId")?)?;
            let initial = match r.attribute(c"initialStep")?.as_deref() {
                None | Some("false") => false,
                Some("true") => true,
                _ => return Err("invalid SFC initialStep".into()),
            };
            if nodes
                .insert(
                    id,
                    Node {
                        kind: tag.into(),
                        initial,
                        ..Node::default()
                    },
                )
                .is_some()
            {
                return Err(format!("duplicate SFC localId {id}"));
            }
            owner = Some(id);
        } else if depth > 2 {
            let node = nodes
                .get_mut(&owner.ok_or("missing SFC node")?)
                .ok_or("unknown SFC node")?;
            let parent = &path[depth - 1];
            let allowed = matches!(
                (parent.as_str(), tag),
                (
                    "step" | "transition" | "actionBlock" | "connection",
                    "position"
                ) | ("step" | "transition" | "actionBlock", "connectionPointIn")
                    | ("step", "connectionPointOut" | "connectionPointOutAction")
                    | ("connectionPointIn", "connection")
                    | ("actionBlock", "action")
                    | ("action", "relPosition" | "reference")
                    | ("transition", "condition")
                    | ("condition", "reference")
                    | ("step" | "transition" | "connection", "addData")
                    | ("addData", "data")
                    | (
                        "data",
                        "stepInformation" | "transitionInformation" | "connectionInformation"
                    )
            );
            if !allowed {
                return Err(format!("unsupported SFC XML {parent}/{tag}"));
            }
            // Action qualifiers other than ordinary actions require separate semantics.
            if tag == "action" && r.attribute(c"qualifier")?.is_some_and(|q| q != "N") {
                return Err("unsupported SFC action qualifier".into());
            }
            match (node.kind.as_str(), tag, parent.as_str(), depth) {
                (_, "connection", "connectionPointIn", 4) => only(
                    &mut node.incoming,
                    numeric(&attr(&r, c"refLocalId")?)?,
                    "incoming connection",
                )?,
                ("step", "stepInformation", "data", 5) => {
                    for name in [c"stepProperty", c"stepPropertyTarget"] {
                        if r.attribute(name)?.is_some_and(|v| !v.is_empty()) {
                            return Err("unsupported SFC step property".into());
                        }
                    }
                    let step = match attr(&r, c"endStep")?.as_str() {
                        "true" => None,
                        "false" => Some(numeric(
                            attr(&r, c"stepDevice")?
                                .strip_prefix('S')
                                .ok_or("invalid SFC step device")?,
                        )?),
                        _ => return Err("invalid SFC endStep".into()),
                    };
                    if step.is_some_and(|n| n > 511) {
                        return Err("SFC step exceeds 511".into());
                    }
                    only(&mut node.step, step, "step information")?;
                }
                ("transition", "transitionInformation", "data", 5) => {
                    let number = numeric(
                        attr(&r, c"transitionDevice")?
                            .strip_prefix("TR")
                            .ok_or("invalid SFC transition device")?,
                    )?;
                    only(&mut node.transition, number, "transition device")?;
                }
                ("actionBlock", "reference", "action", 4)
                | ("transition", "reference", "condition", 4) => {
                    only(&mut node.reference, attr(&r, c"name")?, "reference")?;
                }
                _ => {}
            }
        }
    }
    if !has_sfc || nodes.is_empty() {
        return Err("empty SFC graph".into());
    }
    let mut successors = BTreeMap::new();
    let mut actions = BTreeSet::new();
    for (&id, node) in &nodes {
        if node.kind == "actionBlock" {
            let parent = node.incoming.ok_or("unattached SFC action")?;
            if node.reference.as_deref().is_none_or(str::is_empty)
                || nodes.get(&parent).and_then(|n| n.step.flatten()).is_none()
                || !actions.insert(parent)
            {
                return Err("unresolved or multiple SFC step actions".into());
            }
        } else if let Some(parent) = node.incoming {
            let previous = nodes.get(&parent).ok_or("unknown SFC predecessor")?;
            if !matches!(
                (previous.kind.as_str(), node.kind.as_str()),
                ("step", "transition") | ("transition", "step")
            ) || successors.insert(parent, id).is_some()
            {
                return Err("unsupported SFC branch or predecessor".into());
            }
        } else if node.kind != "step" || !node.initial {
            return Err("SFC node lacks predecessor".into());
        }
    }
    let mut result = BTreeMap::new();
    for (&id, step) in nodes.iter().filter(|(_, v)| v.kind == "step") {
        let Some(number) = step.step.ok_or("missing stepInformation")? else {
            if successors.contains_key(&id) || step.initial {
                return Err("invalid SFC terminal step".into());
            }
            continue;
        };
        let tr_id = successors.get(&id).ok_or("missing SFC transition")?;
        let tr = &nodes[tr_id];
        let target = nodes[successors
            .get(tr_id)
            .ok_or("missing SFC transition successor")?]
        .step
        .ok_or("invalid SFC target step")?;
        let entry = StepShape {
            initial: step.initial,
            action: actions.contains(&id),
            transition: tr.transition.ok_or("missing transitionInformation")?,
            condition: tr.reference.clone().ok_or("missing SFC condition")?,
            target,
        };
        if result.insert(number, entry).is_some() {
            return Err(format!("duplicate SFC step {number}"));
        }
    }
    Ok(result)
}

struct Cursor<'a>(&'a [MilEntry]);
impl<'a> Cursor<'a> {
    fn take(&mut self) -> Result<&'a MilEntry> {
        let (entry, rest) = self.0.split_first().ok_or("missing SFC MIL instruction")?;
        self.0 = rest;
        Ok(entry)
    }
    fn op(
        &mut self,
        expected: &str,
        kind: &str,
        logic: &str,
        condition: &str,
        types: &[&str],
    ) -> Result<&'a [String]> {
        match self.take()? {
            MilEntry::Instruction {
                kind: k,
                operation,
                logic_type,
                condition: c,
                operands,
                operand_types,
                ..
            } if operation == expected
                && k == kind
                && logic_type == logic
                && c == condition
                && operand_types == types
                && operands.len() == types.len() =>
            {
                Ok(operands)
            }
            other => Err(format!("expected SFC MIL {expected}, got {other:?}")),
        }
    }
    fn control(&mut self, op: &str, types: &[&str]) -> Result<&'a [String]> {
        self.op(op, "m", "", "", types)
    }
    fn note(&mut self, expected: &str) -> Result<&'a [(String, String)]> {
        match self.take()? {
            MilEntry::Annotation {
                key, parameters, ..
            } if key == expected => Ok(parameters),
            e => Err(format!("expected {expected}, got {e:?}")),
        }
    }
    fn finish(self) -> Result<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err("extra SFC MIL instructions".into())
        }
    }
}

fn saved_number(raw: &str, area: &str) -> Result<u32> {
    let prefix = format!("d{{s={area}:a=");
    numeric(
        raw.strip_prefix(&prefix)
            .and_then(|v| v.strip_suffix(":vt=nn}"))
            .ok_or_else(|| format!("invalid {area} operand {raw}"))?,
    )
}
fn position(v: &Value) -> Result<f64> {
    let n = match v {
        Value::Real(x) => *x,
        Value::Integer(x) => *x as f64,
        _ => return Err("invalid SFC Zoom position".into()),
    };
    if !n.is_finite() {
        return Err("nonfinite SFC Zoom position".into());
    }
    Ok(n)
}

fn zoom(
    archive: &Archive,
    cursor: &mut Cursor,
    transition: bool,
    all: &mut BTreeMap<(String, String), ZoomRow>,
) -> Result<Vec<(String, String)>> {
    if !cursor.note("@FE/ZOOM_START")?.is_empty() {
        return Err("invalid SFC Zoom start".into());
    }
    let [(name, id)] = cursor.note("@BE/INLINE")? else {
        return Err("invalid SFC INLINE parameters".into());
    };
    let id: u64 = id.parse().map_err(|_| "invalid SFC Zoom source id")?;
    if name != "src" || !cursor.note("@FE/ZOOM_END")?.is_empty() {
        return Err("invalid SFC Zoom boundaries".into());
    }
    let body_member = format!("{id:016x}_LDDB.db");
    let mil_member = format!("{id:016x}_MilDB.db");
    let body = Database::member(archive, &body_member)?;
    let mil = Database::member(archive, &mil_member)?;
    let mut keys = Vec::new();
    let mut outputs = Vec::new();
    for r in body.query("SELECT id,pos,blocktype,data FROM LadderBlocks ORDER BY pos,id")? {
        let kind = r[2].integer().ok_or("invalid SFC Zoom blocktype")?;
        if matches!(kind, 1 | 5) || (kind == 2 && r[3].text().is_some_and(mil::is_statement)) {
            continue;
        }
        if kind != 0 {
            return Err(format!("unsupported blocktype {kind} in {body_member}"));
        }
        let row_id = r[0].text().ok_or("invalid SFC Zoom GUID")?.to_owned();
        let saved = mil.query_params(
            "SELECT data FROM MIL WHERE id=? COLLATE NOCASE AND pos=?",
            &r[..2],
        )?;
        let [compiled] = saved.as_slice() else {
            return Err(format!(
                "missing or ambiguous SFC Zoom MIL {body_member}/{row_id}"
            ));
        };
        let steps = mil::scan_row(
            r[3].text().ok_or("missing SFC Zoom source")?,
            compiled[0].text().ok_or("missing SFC Zoom MIL")?,
        )?;
        if steps.is_empty() {
            return Err("empty SFC Zoom LD row".into());
        }
        outputs.extend(
            steps
                .into_iter()
                .filter(|s| s.ld_category == "cl")
                .map(|s| s.operation),
        );
        let key = (body_member.clone(), row_id.clone());
        if keys.contains(&key) {
            return Err(format!("duplicate Zoom row {key:?}"));
        }
        keys.push(key.clone());
        all.insert(
            key,
            ZoomRow {
                body_member: body_member.clone(),
                mil_member: mil_member.clone(),
                row_id,
                pos: position(&r[1])?,
            },
        );
    }
    if keys.is_empty() || (transition && outputs != ["TRAN"]) {
        return Err(format!(
            "incomplete SFC Zoom {body_member} (outputs {outputs:?})"
        ));
    }
    Ok(keys)
}

fn direct_name(archive: &Archive, operand: &str) -> Result<String> {
    let Some(label) = operand.strip_prefix("_lid/") else {
        return Ok(operand.into());
    };
    let (table, row) = label.split_once('/').ok_or("invalid SFC label")?;
    let db = Database::member(archive, "LabelData.db")?;
    let rows=db.query_params("SELECT n.ColumnStrValue, ty.ColumnIntValue FROM ColumnDataTbl n JOIN ColumnDataTbl ty ON n.LabelID=ty.LabelID AND n.RowID=ty.RowID WHERE n.ColumnID=2 AND ty.ColumnID=3 AND n.LabelID=? AND n.RowID=?",
       &[Value::Text(table.into()),Value::Text(row.into())])?;
    let [r] = rows.as_slice() else {
        return Err(format!("missing or ambiguous SFC label {operand}"));
    };
    if r[1].integer() != Some(1) {
        return Err(format!("SFC condition label is not BOOL {operand}"));
    }
    Ok(r[0].text().ok_or("invalid SFC label name")?.into())
}

pub(crate) fn load(archive: &Archive, diagram_member: &str) -> Result<Block> {
    let prefix = diagram_member
        .strip_suffix("_SFCDB.db")
        .ok_or("invalid SFC member name")?;
    let db = Database::member(archive, diagram_member)?;
    let sheets = db.query("SELECT data FROM worksheet")?;
    let [row] = sheets.as_slice() else {
        return Err("expected one SFC diagram worksheet".into());
    };
    let mut shape = shape(row[0].blob().ok_or("SFC worksheet is not XML bytes")?)?;
    let db = Database::member(archive, &format!("{prefix}_MilDB.db"))?;
    let mut groups = Vec::new();
    for row in db.query("SELECT data FROM MIL ORDER BY pos")? {
        let entries = mil::mil_entries(row[0].text().ok_or("invalid SFC MIL text")?)?;
        if !entries.is_empty() {
            groups.push(entries);
        }
    }
    let [header, block, step_groups @ .., bend, pend, end] = groups.as_slice() else {
        return Err("incomplete SFC MIL".into());
    };
    for (group, op) in [(header, "SFCP"), (bend, "BEND"), (pend, "SFCPEND")] {
        let mut cur = Cursor(group);
        cur.control(op, &[])?;
        cur.finish()?;
    }
    let mut end = Cursor(end);
    end.op("END", "cl", "", "a", &[])?;
    end.finish()?;
    let mut block = Cursor(block);
    let number = saved_number(&block.control("BLOCK", &["Abl"])?[0], "SfcBL")?;
    block.finish()?;
    if number > 319 {
        return Err("SFC block exceeds 319".into());
    }
    let mut steps = Vec::new();
    let mut zoom_rows = BTreeMap::new();
    for group in step_groups {
        let mut cur = Cursor(group);
        let Some(MilEntry::Instruction { operation, .. }) = cur.0.first() else {
            return Err("invalid SFC step header".into());
        };
        let n = saved_number(&cur.control(operation, &["Abl"])?[0], "SfcS")?;
        let step = shape
            .remove(&n)
            .ok_or_else(|| format!("SFC MIL step {n} absent from graph or duplicate"))?;
        if operation != if step.initial { "STEPI" } else { "STEPN" } {
            return Err("SFC initial step differs from MIL".into());
        }
        let action = if step.action {
            if cur.control("ZOOMSTR", &["A16u"])? != ["c{s=K_1:v=1:si=u}"] {
                return Err("unsupported ZOOMSTR".into());
            }
            zoom(archive, &mut cur, false, &mut zoom_rows)?
        } else {
            vec![]
        };
        if saved_number(&cur.control("TRANL", &["Abl"])?[0], "SfcTR")? != step.transition {
            return Err("SFC transition number differs from MIL".into());
        }
        let condition = if matches!(cur.0.first(), Some(MilEntry::Annotation { .. })) {
            json!(zoom(archive, &mut cur, true, &mut zoom_rows)?)
        } else {
            let operand = &cur.op("A", "lct", "l", "a", &["Abl"])?[0];
            if !direct_name(archive, operand)?.eq_ignore_ascii_case(&step.condition) {
                return Err("SFC direct condition differs from MIL".into());
            }
            json!(operand)
        };
        if saved_number(&cur.control("TSET", &["Abl"])?[0], "SfcS")? != step.target.unwrap_or(999) {
            return Err("SFC target differs from MIL".into());
        }
        cur.control("SEND", &[])?;
        cur.finish()?;
        steps.push(json!({"number":n,"initial":step.initial,"action":action,"condition":condition,"target":step.target}));
    }
    if !shape.is_empty() || steps.is_empty() {
        return Err("SFC diagram and converted step counts differ".into());
    }
    Ok(Block {
        number,
        graph: json!({"number":number,"steps":steps}),
        zoom_rows: zoom_rows.into_values().collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRAPH:&str=concat!("<body><SFC>",
        "<step localId='3'><connectionPointIn><connection refLocalId='2'/></connectionPointIn>",
        "<addData><data><stepInformation endStep='true'/></data></addData></step>",
        "<transition localId='2'><connectionPointIn><connection refLocalId='1'/></connectionPointIn>",
        "<condition><reference name='M152'/></condition><addData><data>",
        "<transitionInformation transitionDevice='TR1'/></data></addData></transition>",
        "<step localId='1' initialStep='true'><addData><data>",
        "<stepInformation endStep='false' stepDevice='S31'/></data></addData></step></SFC></body>");

    #[test]
    fn follows_local_ids_instead_of_xml_order() {
        let rows = shape(GRAPH.as_bytes()).unwrap();
        let s = &rows[&31];
        assert!(s.initial);
        assert_eq!(s.condition, "M152");
        assert_eq!(s.transition, 1);
        assert_eq!(s.target, None);
        assert!(shape(GRAPH.replace("refLocalId='2'", "refLocalId='8'").as_bytes()).is_err());
    }
}
