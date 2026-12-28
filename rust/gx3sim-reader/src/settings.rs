//! CPU parameter records and label shapes used by the portable trial.
use crate::database::{Database, Value};
use crate::{word_bits::WordBits, Archive, Result};
use serde_json::{json, Value as Json};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) fn timer_limits(data: &[u8]) -> Result<Json> {
    if data.len() < 16 || !data.starts_with(&[0x80, 0]) {
        return Err("CPU.PRM のヘッダー形式が未対応".into());
    }
    let word = |at| u16::from_le_bytes([data[at], data[at + 1]]);
    let mut position = usize::from(word(2));
    if position < 16 || position % 2 != 0 {
        return Err("CPU.PRM のヘッダー長が不正".into());
    }
    let mut limits = Json::Null;
    while let Some(header) = data.get(position..position.saturating_add(8)) {
        let words = u32::from_le_bytes(header[..4].try_into().unwrap()) as usize;
        let size = words.checked_mul(2).ok_or("CPU.PRM の長さが不正")?;
        let end = position.checked_add(size).ok_or("CPU.PRM の長さが不正")?;
        if words < 4 || end > data.len() {
            return Err(format!("CPU.PRM のレコード長が不正 byte {position}"));
        }
        if word(position + 4) == 0x3200 {
            if !limits.is_null() || size != 20 {
                return Err("CPU.PRM のタイマ時限レコードの長さまたは件数が不正".into());
            }
            let interval = |offset| -> Result<String> {
                let value = word(position + offset);
                Ok(match word(position + offset + 2) {
                    0x6000 => value.to_string(),
                    0x4000 => format!("{}.{:02}", value / 100, value % 100),
                    0x3000 => format!("{}.{:03}", value / 1000, value % 1000),
                    code => return Err(format!("CPU.PRM のタイマ時限単位が未対応 {code:04X}")),
                })
            };
            limits = json!({
                "low_speed_ms": interval(8)?,
                "high_speed_ms": interval(12)?,
                "long_ms": interval(16)?,
                "offset": position,
            });
        }
        position = end;
    }
    if data.get(position..) != Some(&[0xff; 4]) {
        return Err(format!("CPU.PRM の終端が不正 byte {position}"));
    }
    Ok(limits)
}

pub(crate) struct Hardware {
    pub control_system: bool,
    pub cpu_model: Option<String>,
    pub units: Vec<(u32, String)>,
}

pub(crate) fn hardware(archive: &Archive) -> Result<Hardware> {
    let db = Database::member(archive, "UnitConfig.dat")?;
    let cpus = db.query(
        "SELECT DISTINCT obj.ObjectName FROM CPUUnit cpu
        JOIN Object obj ON obj.ObjectID = cpu.ObjectID",
    )?;
    if cpus.is_empty() {
        return Err("UnitConfig.dat の CPUUnit に構成CPUがありません".into());
    }
    let mut control = false;
    let mut cpu_models = Vec::new();
    for row in cpus {
        let name = row[0]
            .text()
            .filter(|name| !name.trim().is_empty())
            .ok_or("UnitConfig.dat の CPU型式を特定できません")?;
        control |= name
            .strip_prefix('R')
            .and_then(|name| name.strip_suffix("PCPU"))
            .is_some_and(|digits| {
                !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
            });
        cpu_models.push(name.to_owned());
    }
    let cpu_model = if cpu_models.len() == 1 {
        cpu_models.pop()
    } else {
        cpu_models.into_iter().find(|model| {
            model == &archive.unit || model.strip_suffix("CPU") == Some(archive.unit.as_str())
        })
    };
    let mut units = BTreeMap::new();
    for row in db.query(
        "SELECT o.ObjectName,p.StartIO,p.IOPoint FROM Object o
        JOIN ParameterUnit p ON p.ObjectID=o.ObjectID AND p.Identificationkey=0
        LEFT JOIN CPUUnit c ON c.ObjectID=o.ObjectID WHERE c.ObjectID IS NULL ORDER BY o.ObjectID",
    )? {
        if let (Some(name), Some(start), Some(points)) =
            (row[0].text(), row[1].integer(), row[2].integer())
        {
            if (0..0xffff).contains(&start) && points > 0 {
                units.entry((start >> 4) as u32).or_insert(name.to_owned());
            }
        }
    }
    Ok(Hardware {
        control_system: control,
        cpu_model,
        units: units.into_iter().collect(),
    })
}

fn id_part(value: &Value) -> Result<String> {
    if let Some(name) = value.text() {
        Ok(name.to_owned())
    } else if let Some(number) = value.integer() {
        Ok(number.to_string())
    } else {
        Err("LabelData.db の宣言IDが不正".into())
    }
}

fn label_key(columns: &[Value]) -> Result<String> {
    Ok(format!(
        "_lid/{}/{}",
        id_part(&columns[0])?,
        id_part(&columns[1])?
    ))
}

type Shapes = BTreeMap<String, (Option<i64>, Vec<(i64, i64)>)>;
type DeviceAliases = BTreeMap<String, (String, u32)>;
type BitAliases = BTreeMap<String, (String, u32, u8)>;
/// A label and what the trial cannot honour about it. It stops the conversion
/// only when a circuit uses the label.
pub(crate) type Unsupported = (String, String);

/// An array of STRING assigned to words. Where its elements lie depends on the size of the STRING,
/// which these tables do not give.
#[derive(Debug, PartialEq)]
pub(crate) struct StringArray {
    pub label: String,
    pub area: String,
    pub address: u32,
    pub first: i64,
    pub count: i64,
}

pub(crate) struct Labels {
    pub shapes: Json,
    pub aliases: DeviceAliases,
    pub bit_aliases: BitAliases,
    pub constants: Vec<((String, i64), String)>,
    pub retained: Vec<(String, i64)>,
    pub unsupported: Vec<Unsupported>,
    pub string_arrays: Vec<StringArray>,
}

/// The decimal (or TRUE/FALSE) text the engine reads as an initial value.
fn constant_value(kind: Option<i64>, text: &str) -> Option<String> {
    let text = text.trim().replace('_', "").to_ascii_uppercase();
    if kind == Some(1) {
        return match text.strip_prefix("BOOL#").unwrap_or(&text) {
            "TRUE" | "1" => Some("TRUE".into()),
            "FALSE" | "0" => Some("FALSE".into()),
            _ => None,
        };
    }
    if matches!(kind, Some(6 | 7)) {
        let digits = ["LREAL#", "REAL#", "E"].iter().find_map(|prefix| text.strip_prefix(prefix)).unwrap_or(&text);
        let valid = if kind == Some(6) {
            gx3sim_ir::real_constant(digits).is_some()
        } else {
            digits.parse::<f64>().is_ok_and(f64::is_finite)
        };
        return valid.then(|| digits.to_owned());
    }
    let limits = match kind {
        Some(2 | 4) => i64::from(i16::MIN)..=i64::from(u16::MAX),
        Some(3 | 5) => i64::from(i32::MIN)..=i64::from(u32::MAX),
        _ => return None,
    };
    let digits = ["DWORD#", "UDINT#", "DINT#", "WORD#", "UINT#", "INT#", "K"]
        .iter()
        .find_map(|prefix| text.strip_prefix(prefix))
        .unwrap_or(&text);
    let radix = [("16#", 16), ("H", 16), ("8#", 8), ("2#", 2)]
        .into_iter()
        .find_map(|(prefix, radix)| digits.strip_prefix(prefix).map(|digits| (digits, radix)));
    let value = match radix {
        Some((digits, _)) if digits.starts_with(['+', '-']) => return None,
        Some((digits, radix)) => i64::from_str_radix(digits, radix),
        None => digits.parse(),
    };
    value.ok().filter(|value| limits.contains(value)).map(|value| value.to_string())
}

fn label_constants(
    db: &Database,
    declarations: &Shapes,
    unsupported: &mut Vec<Unsupported>,
) -> Result<Vec<((String, i64), String)>> {
    let mut constants = Vec::new();
    for row in db.query(
        "SELECT class.LabelID,class.RowID,value.ColumnStrValue
         FROM ColumnDataTbl class LEFT JOIN ColumnDataTbl value
           ON value.LabelID=class.LabelID AND value.RowID=class.RowID AND value.ColumnID=5
         WHERE class.ColumnID=1 AND class.RowID>0
           AND class.ColumnStrValue IN ('VAR_GLOBAL_CONSTANT','VAR_CONSTANT')
         ORDER BY class.LabelID,class.RowID",
    )? {
        let key = label_key(&row)?;
        let text = row[2].text().unwrap_or_default();
        let Some((kind, dims)) = declarations.get(&key) else {
            continue;
        };
        match constant_value(*kind, text).filter(|_| dims.is_empty()) {
            Some(value) => constants.push((
                (id_part(&row[0])?, row[1].integer().ok_or("定数ラベルの行IDが不正")?),
                value,
            )),
            None => unsupported.push((key, format!("定数ラベルの値 {text}"))),
        }
    }
    Ok(constants)
}

/// Labels that keep their values over a power cycle or reset of the CPU: global ones, those of
/// a program, and those of a function block, which every instance of it keeps.
fn retained_labels(db: &Database) -> Result<Vec<(String, i64)>> {
    db.query(
        "SELECT LabelID,RowID FROM ColumnDataTbl
         WHERE ColumnID=1 AND RowID>0 AND ColumnStrValue IN
         ('VAR_GLOBAL_RETAIN','VAR_RETAIN','VAR_OUTPUT_RETAIN','VAR_PUBLIC_RETAIN')
         ORDER BY LabelID,RowID",
    )?
    .iter()
    .map(|row| Ok((id_part(&row[0])?, row[1].integer().ok_or("保持ラベルの行IDが不正")?)))
    .collect()
}

/// Refuse a circuit that uses a label whose value or storage would differ.
pub(crate) fn check_used(unsupported: &[Unsupported], names: impl Fn(&str) -> String, circuits: &[&Json]) -> Result<()> {
    fn uses(value: &Json, id: &str) -> bool {
        match value {
            Json::String(text) => text.match_indices(id).any(|(at, _)| {
                !text[at + id.len()..].starts_with(|next: char| next.is_ascii_digit())
            }),
            Json::Array(items) => items.iter().any(|item| uses(item, id)),
            // Object keys name every declaration; only operands are uses.
            Json::Object(fields) => fields.values().any(|field| uses(field, id)),
            _ => false,
        }
    }
    for (id, reason) in unsupported {
        if circuits.iter().any(|circuit| uses(circuit, id)) {
            return Err(format!("ラベル {} を使う回路があるが、{reason} に未対応", names(id)));
        }
    }
    Ok(())
}

fn device_aliases(
    db: &Database,
    declarations: &Shapes,
    bits: &mut BitAliases,
    unsupported: &mut Vec<Unsupported>,
    string_arrays: &mut Vec<StringArray>,
) -> Result<DeviceAliases> {
    let columns = db.query("PRAGMA table_info(DeviceAssignTbl)")?;
    if ![
        "LabelID",
        "RowID",
        "RelatedLabelID",
        "RelatedRowID",
        "MELSECDevice",
        "UseBit",
    ]
    .iter()
    .all(|name| columns.iter().any(|row| row[1].text() == Some(*name)))
    {
        return Ok(DeviceAliases::new());
    }
    let mut candidates: BTreeMap<String, Option<(String, u32)>> = BTreeMap::new();
    let manual = if columns.iter().any(|row| row[1].text() == Some("ManualSet")) {
        "a.ManualSet"
    } else {
        "0"
    };
    for row in db.query(&format!(
        "SELECT a.LabelID,a.RowID,a.MELSECDevice,a.UseBit,{manual}
        FROM DeviceAssignTbl a JOIN LabelTbl scope ON a.LabelID=scope.LabelID
        WHERE scope.LabelTypeID=5122 AND a.RowID>0
          AND a.LabelID=a.RelatedLabelID AND a.RowID=a.RelatedRowID",
    ))? {
        let key = label_key(&row)?;
        let Some((kind, dims)) = declarations.get(&key) else {
            continue;
        };
        let written = row[2].text().unwrap_or_default().to_ascii_uppercase();
        let assignment = crate::device::parse(&written)
            .filter(|device| {
                row[3].integer() == Some(0)
                    && (dims.is_empty() || row[4].integer() == Some(1))
                    && gx3sim_ir::valid_dimensions_device_alias(device.area, *kind, dims, device.address)
            })
            .map(|device| (device.area.to_owned(), device.address));
        if let Some(bit) = word_bit(&written, *kind, dims).filter(|_| row[3].integer() == Some(0)) {
            bits.insert(key.clone(), bit);
        }
        // The trial would otherwise keep such an array apart from its devices.
        if assignment.is_none() && !dims.is_empty() && row[4].integer() == Some(1) && !written.is_empty() {
            let words = crate::device::parse(&written)
                .filter(|device| row[3].integer() == Some(0) && gx3sim_ir::valid_scalar_device_alias(device.area, *kind, device.address));
            if let (Some(9), [(first, count)], Some(device)) = (kind, dims.as_slice(), words) {
                string_arrays.push(StringArray {
                    label: key,
                    area: device.area.to_owned(),
                    address: device.address,
                    first: *first,
                    count: *count,
                });
                continue;
            }
            unsupported.push((key.clone(), format!("配列ラベルのデバイス割付 {written}")));
        }
        candidates
            .entry(key)
            .and_modify(|previous| {
                if *previous != assignment {
                    *previous = None;
                }
            })
            .or_insert(assignment);
    }
    Ok(candidates
        .into_iter()
        .filter_map(|(key, device)| device.map(|v| (key, v)))
        .collect())
}

/// Members of global structures have assignments of their own, at any depth.
fn member_aliases(
    db: &Database,
    declarations: &Shapes,
    aliases: &mut DeviceAliases,
    bits: &mut BitAliases,
    unsupported: &mut Vec<Unsupported>,
) -> Result<()> {
    let columns = db.query("PRAGMA table_info(DeviceAssignTbl)")?;
    let has = |name| columns.iter().any(|row| row[1].text() == Some(name));
    let manual = if has("ManualSet") { "a.ManualSet" } else { "0" };
    let offset = if has("Offset") { "a.Offset" } else { "-1" };
    // GV and the like are places in label memory that GX Works3 chose.
    let rows = db.query(&format!(
        "SELECT a.InstanceID,a.MELSECDevice,a.UseBit,{manual},a.LabelID,a.RowID,{offset}
         FROM DeviceAssignTbl a JOIN LabelTbl scope ON a.LabelID=scope.LabelID
         WHERE scope.LabelTypeID=5122 AND a.RowID>0 AND a.RelatedRowID>0
           AND (a.LabelID<>a.RelatedLabelID OR a.RowID<>a.RelatedRowID)
           AND a.MELSECDevice<>'' AND a.MELSECDevice NOT LIKE 'GV:%'",
    ))?;
    if rows.is_empty() {
        return Ok(());
    }
    let mut layers = BTreeMap::new();
    for row in db.query("SELECT InstanceID,ParentInstanceID,LabelID,RowID FROM InstanceLayerTbl")? {
        if let Some((id, parent)) = row[0].integer().zip(row[1].integer()) {
            layers.insert(id, (parent, label_key(&row[2..])?));
        }
    }
    let mut children = BTreeMap::<_, Vec<_>>::new();
    for (id, (parent, _)) in &layers {
        children.entry(*parent).or_default().push(*id);
    }
    let mut seen = BTreeSet::new();
    let mut in_word_layouts = BTreeMap::<i64, Option<WordLayout>>::new();
    let mut bases = BTreeMap::new();
    let mut budget = MAX_MEMBER_ALIASES;
    for row in rows {
        let root = label_key(&row[4..6])?;
        let Some((mut path, mut ids)) = row[0].integer().and_then(|id| {
            let mut path = Vec::new();
            let mut ids = Vec::new();
            let mut next = id;
            // A structure cannot contain itself. The limit is for a damaged file.
            while next != -1 && path.len() < 32 {
                let (parent, key) = layers.get(&next)?;
                path.push(key.as_str());
                ids.push(next);
                next = *parent;
            }
            (next == -1 && path.len() > 1).then_some((path, ids))
        }) else {
            continue;
        };
        path.reverse();
        ids.reverse();
        let written = row[1].text().unwrap_or_default().to_ascii_uppercase();
        let (leaf, owners) = path.split_last().ok_or("構造体のメンバーの割付が不正")?;
        let Some((kind, dims)) = declarations.get(*leaf) else {
            continue;
        };
        let is_manual = row[3].integer() == Some(1);
        let in_words = row[2].integer() == Some(1);
        let of_structures = path[0] == root
            && owners.iter().all(|id| declarations.get(*id).is_some_and(|(kind, _)| *kind == Some(99)));
        // The distance of the outermost array, which the file has, and those of the arrays inside it.
        let elements = (of_structures && matches!(row[2].integer(), Some(0 | 1)) && seen.insert(path.clone()))
            .then(|| {
                let mut paths = vec![(Vec::new(), 0_u32)];
                let mut outermost = true;
                for (step, id) in ids.iter().enumerate() {
                    let arrays = if step + 1 == ids.len() { &[][..] } else { declarations.get(path[step])?.1.as_slice() };
                    let (first, count, distance) = match arrays {
                        [] => {
                            paths.iter_mut().for_each(|(own, _)| own.push((path[step], None)));
                            continue;
                        }
                        [(first, count)] if outermost => (*first, *count, row[6].integer().filter(|own| *own > 0)?),
                        [(first, count)] if in_words => {
                            let (places, distances) = in_word_layouts.entry(ids[0]).or_insert_with(|| {
                                let mut found = Default::default();
                                word_layout(ids[0], &mut WordBits::default(), &layers, &children, declarations, &mut found)
                                    .map(|()| found)
                            }).as_ref()?;
                            // GX Works3 has the place of the member in the first element, which has to agree.
                            let (word, bit) = places.get(ids.last()?)?;
                            let (base, own_bit) = match word_bit(&written, *kind, &[]) {
                                Some((_, base, own)) => (base, own),
                                None => (crate::device::parse(&written)?.address, 0),
                            };
                            let base = i64::from(base) - word;
                            if own_bit != *bit || *bases.entry(ids[0]).or_insert(base) != base {
                                return None;
                            }
                            (*first, *count, *distances.get(id)?)
                        }
                        [(first, count)] => {
                            (*first, *count, structure_points(*id, *kind == Some(1), &layers, &children, declarations)?)
                        }
                        _ => return None,
                    };
                    outermost = false;
                    budget = budget.checked_sub(usize::try_from(count).ok()?.checked_mul(paths.len())?)?;
                    let mut next = Vec::new();
                    for (own, start) in &paths {
                        for at in 0..count {
                            let mut own = own.clone();
                            own.push((path[step], Some(i32::try_from(first.checked_add(at)?).ok()?)));
                            next.push((own, u32::try_from(at.checked_mul(distance)?.checked_add((*start).into())?).ok()?));
                        }
                    }
                    paths = next;
                }
                Some(paths)
            })
            .flatten();
        let key = |path: &[gx3sim_ir::alias::PathStep]| gx3sim_ir::alias::label_path_key(path);
        let device = crate::device::parse(&written).filter(|_| dims.is_empty() || is_manual);
        let devices = device.zip(elements.as_ref()).and_then(|(device, elements)| {
            elements
                .iter()
                .map(|(path, offset)| {
                    let address = device.address.checked_add(*offset)?;
                    gx3sim_ir::valid_dimensions_device_alias(device.area, *kind, dims, address)
                        .then(|| (key(path), (device.area.to_owned(), address)))
                })
                .collect::<Option<Vec<_>>>()
        });
        let mut word_bits = || {
            // The BOOLs of an array take the next bits, also those of the words after it.
            let (area, word, bit) = word_bit(&written, *kind, &[])?;
            let own = match dims.as_slice() {
                [] => vec![(None, bit.into())],
                [(first, count)] if in_words && *count > 0 => {
                    let all = usize::try_from(*count).ok()?.checked_mul(elements.as_ref()?.len())?;
                    budget = budget.checked_sub(all)?;
                    (0..*count)
                        .map(|at| Some((Some(i32::try_from(first.checked_add(at)?).ok()?), i64::from(bit) + at)))
                        .collect::<Option<_>>()?
                }
                _ => return None,
            };
            let mut found = Vec::new();
            for (path, offset) in elements.as_ref()? {
                let word = word.checked_add(*offset)?;
                for (at, bit) in &own {
                    let mut path = path.clone();
                    path.last_mut()?.1 = *at;
                    let word = word.checked_add(u32::try_from(bit / 16).ok()?)?;
                    found.push((key(&path), (area.clone(), word, (bit % 16) as u8)));
                }
            }
            Some(found)
        };
        if let Some(devices) = devices {
            aliases.extend(devices);
        } else if let Some(found) = word_bits() {
            bits.extend(found);
        } else if is_manual {
            // The trial would otherwise keep the member apart from its device.
            unsupported.push((root, format!("構造体のメンバーのデバイス割付 {written}")));
        }
    }
    Ok(())
}

/// More elements than a project assigns. The limit is for a damaged file.
const MAX_MEMBER_ALIASES: usize = 1 << 20;

/// The word and the bit of every member at its layer, in the first elements of the arrays inside, and the words
/// from one element to the next of each array of structures.
type WordLayout = (BTreeMap<i64, (i64, u8)>, BTreeMap<i64, i64>);

/// The members of the structure at the layer `id`, whose BOOLs take bits of the words.
fn word_layout(
    id: i64,
    place: &mut WordBits,
    layers: &BTreeMap<i64, (i64, String)>,
    children: &BTreeMap<i64, Vec<i64>>,
    declarations: &Shapes,
    found: &mut WordLayout,
) -> Option<()> {
    let only_bits = structure_points(id, false, layers, children, declarations)? == 0;
    place.begin(only_bits).ok()?;
    let mut members = Vec::new();
    for child in children.get(&id)? {
        let key = &layers.get(child)?.1;
        // The rows are in the order of the declaration.
        members.push((key.rsplit_once('/')?.1.parse::<i64>().ok()?, *child, declarations.get(key)?));
    }
    members.sort_by_key(|(row, ..)| *row);
    for (_, child, (kind, dims)) in members {
        let count = dims.iter().try_fold(1_i64, |own, (_, count)| own.checked_mul(*count))?;
        if count < 1 {
            return None;
        }
        match kind {
            Some(99) => {
                let first_bit = place.first_bit();
                word_layout(child, place, layers, children, declarations, found)?;
                if count > 1 {
                    // The others are alike, so the second one tells the distance.
                    let before = place.words;
                    place.next_element(first_bit);
                    word_layout(child, place, layers, children, declarations, &mut WordLayout::default())?;
                    let distance = place.words - before;
                    place.words = distance.checked_mul(count - 2)?.checked_add(place.words)?;
                    found.1.insert(child, distance);
                } else {
                    found.1.insert(child, 1);
                }
            }
            Some(1) => {
                found.0.insert(child, place.take_bits(count).ok()?);
            }
            Some(2..=7) => {
                let points = i64::from(gx3sim_ir::alias_stride(*kind)).checked_mul(count)?;
                found.0.insert(child, (place.take_words(points)?, 0));
            }
            _ => return None,
        }
    }
    place.end(only_bits);
    Some(())
}

/// The words, or the bits, of one element of the structure at the layer `id`. GX Works3 leaves no gap.
fn structure_points(
    id: i64,
    bits: bool,
    layers: &BTreeMap<i64, (i64, String)>,
    children: &BTreeMap<i64, Vec<i64>>,
    declarations: &Shapes,
) -> Option<i64> {
    children.get(&id)?.iter().try_fold(0_i64, |total, child| {
        let (kind, dims) = declarations.get(&layers.get(child)?.1)?;
        let one = match kind {
            Some(99) => structure_points(*child, bits, layers, children, declarations)?,
            Some(1) => i64::from(bits),
            Some(2..=7) if bits => 0,
            Some(2..=7) => gx3sim_ir::alias_stride(*kind).into(),
            _ => return None,
        };
        let own = dims.iter().try_fold(one, |own, (_, count)| own.checked_mul(*count))?;
        total.checked_add(own)
    })
}

/// The word and the bit of `D10.5`, for a BOOL.
fn word_bit(written: &str, kind: Option<i64>, dims: &[(i64, i64)]) -> Option<(String, u32, u8)> {
    let (word, bit) = written.split_once('.')?;
    let bit = (bit.len() == 1).then(|| u8::from_str_radix(bit, 16).ok())??;
    let word = crate::device::parse(word)?;
    gx3sim_ir::alias::valid_bit_alias(word.area, kind, dims, bit).then(|| (word.area.to_owned(), word.address, bit))
}

pub(crate) fn labels(archive: &Archive) -> Result<Labels> {
    let mut declarations = Shapes::new();
    let mut fb_tables = BTreeSet::new();
    let mut member_locations = Vec::new();
    let mut member_at = Vec::new();
    let mut aliases = DeviceAliases::new();
    let mut bit_aliases = BitAliases::new();
    let mut constants = Vec::new();
    let mut retained = Vec::new();
    let mut unsupported = Vec::new();
    let mut string_arrays = Vec::new();
    if archive.names().any(|name| name == "LabelData.db") {
        let db = Database::member(archive, "LabelData.db")?;
        let tables = db.query("SELECT lower(name) FROM sqlite_master WHERE type='table'")?;
        let has = |name| tables.iter().any(|row| row[0].text() == Some(name));
        if has("labeltbl") {
            for row in db.query("SELECT LabelID FROM LabelTbl WHERE LabelTypeID=5126")? {
                fb_tables.insert(id_part(&row[0])?);
            }
        }
        for row in db.query(
            "SELECT LabelID,RowID,ColumnIntValue FROM ColumnDataTbl
            WHERE ColumnID=3 AND (RowID>0 OR RowID=-1)",
        )? {
            if declarations
                .insert(label_key(&row)?, (row[2].integer(), Vec::new()))
                .is_some()
            {
                return Err("LabelData.db で宣言のキーが重複".into());
            }
        }
        if has("arrayinfotbl") {
            for row in db.query(
                "SELECT LabelID,RowID,StartNo,ArrayCount FROM ArrayInfoTbl
                ORDER BY LabelID,RowID,ArrayNo",
            )? {
                if let Some((_, dimensions)) = declarations.get_mut(&label_key(&row)?) {
                    dimensions.push((
                        row[2].integer().ok_or("配列の開始添字が不正")?,
                        row[3].integer().ok_or("配列の要素数が不正")?,
                    ));
                }
            }
        }
        constants = label_constants(&db, &declarations, &mut unsupported)?;
        retained = retained_labels(&db)?;
        if has("labeltbl") && has("deviceassigntbl") {
            aliases = device_aliases(&db, &declarations, &mut bit_aliases, &mut unsupported, &mut string_arrays)?;
            if has("instancelayertbl") {
                let columns = db.query("PRAGMA table_info(DeviceAssignTbl)")?;
                if ["InstanceID", "RelatedLabelID", "RelatedRowID", "UseBit", "MELSECDevice"]
                    .iter().all(|name| columns.iter().any(|row| row[1].text() == Some(*name)))
                {
                    member_aliases(&db, &declarations, &mut aliases, &mut bit_aliases, &mut unsupported)?;
                }
            }
        }
        if has("instancelayertbl") && has("deviceassigntbl") {
            let columns = db.query("PRAGMA table_info(DeviceAssignTbl)")?;
            let has_columns = [
                "InstanceID",
                "MELSECDevice",
                "BaseRegisterNo",
                "BaseRegisterOffset",
                "UseBit",
            ]
            .iter()
            .all(|name| columns.iter().any(|row| row[1].text() == Some(*name)));
            if has_columns {
                let mut by_member = BTreeMap::<_, BTreeSet<_>>::new();
                let mut by_location = BTreeMap::<_, BTreeSet<_>>::new();
                for row in db.query(
                    "SELECT parent.LabelID,parent.RowID,child.LabelID,child.RowID,
                    address.BaseRegisterNo,address.BaseRegisterOffset
                    FROM InstanceLayerTbl child
                    JOIN InstanceLayerTbl parent ON child.ParentInstanceID=parent.InstanceID
                    JOIN DeviceAssignTbl address ON child.InstanceID=address.InstanceID
                    WHERE parent.ParentInstanceID=-1 AND address.UseBit=0
                    AND (address.MELSECDevice LIKE 'LV:%' OR address.MELSECDevice LIKE 'LLV:%')",
                )? {
                    if !fb_tables.contains(&id_part(&row[2])?) {
                        continue;
                    }
                    let Some((register, offset)) = row[4].integer().zip(row[5].integer()) else {
                        continue;
                    };
                    let instance = label_key(&row)?;
                    let member = label_key(&row[2..])?;
                    by_member
                        .entry((instance.clone(), member.clone()))
                        .or_default()
                        .insert((register, offset));
                    by_location
                        .entry((instance, register, offset))
                        .or_default()
                        .insert(member);
                }
                for ((instance, member), locations) in by_member {
                    if locations.len() == 1 {
                        let (register, offset) = locations.into_iter().next().unwrap();
                        member_locations.push((instance, member, register, offset));
                    }
                }
                for ((instance, register, offset), members) in by_location {
                    if members.len() == 1 {
                        member_at.push((
                            instance,
                            register,
                            offset,
                            members.into_iter().next().unwrap(),
                        ));
                    }
                }
            }
        }
    }
    Ok(Labels {
        shapes: json!({ "declarations": declarations, "fb_tables": fb_tables,
        "member_locations": member_locations, "member_at": member_at }),
        aliases,
        bit_aliases,
        constants,
        retained,
        unsupported,
        string_arrays,
    })
}

pub(crate) fn fbd_aggregates(archive: &Archive) -> Result<Json> {
    type Fields = (Option<i64>, Vec<(i64, i64)>, Option<String>);
    let mut declarations: BTreeMap<String, Fields> = BTreeMap::new();
    let mut structures = BTreeMap::<String, Vec<i64>>::new();
    if archive
        .names()
        .any(|name| name.eq_ignore_ascii_case("LabelData.db"))
    {
        let db = Database::member(archive, "LabelData.db")?;
        for row in db.query(
            "SELECT c.LabelID,c.RowID,c.ColumnIntValue,t.LabelTypeID
             FROM ColumnDataTbl c LEFT JOIN LabelTbl t ON t.LabelID=c.LabelID
             WHERE c.ColumnID=3 ORDER BY c.LabelID,c.RowID",
        )? {
            let key = label_key(&row)?;
            let number = row[1].integer().ok_or("構造体のラベル行IDが不正")?;
            if row[3].integer() == Some(5123) && number > 0 {
                structures
                    .entry(id_part(&row[0])?)
                    .or_default()
                    .push(number);
            }
            if declarations
                .insert(key.clone(), (row[2].integer(), vec![], None))
                .is_some()
            {
                return Err(format!("{key}: FBD宣言が重複"));
            }
        }
        if !db.query("PRAGMA table_info(ArrayInfoTbl)")?.is_empty() {
            for row in db.query(
                "SELECT LabelID,RowID,StartNo,ArrayCount FROM ArrayInfoTbl ORDER BY LabelID,RowID,ArrayNo",
            )? {
                if let Some((_, dimensions, _)) = declarations.get_mut(&label_key(&row)?) {
                    dimensions.push((
                        row[2].integer().ok_or("配列の開始添字が不正")?,
                        row[3].integer().ok_or("配列の要素数が不正")?,
                    ));
                }
            }
        }
        if !db.query("PRAGMA table_info(RowRelationTbl)")?.is_empty() {
            let mut relations = BTreeMap::<_, BTreeSet<_>>::new();
            for row in db.query(
                "SELECT r.LabelID,r.RowID,r.RelatedLabelID FROM RowRelationTbl r
                 JOIN LabelTbl t ON t.LabelID=r.RelatedLabelID WHERE t.LabelTypeID=5123",
            )? {
                relations
                    .entry(label_key(&row)?)
                    .or_default()
                    .insert(id_part(&row[2])?);
            }
            for (key, targets) in relations {
                if let Some((Some(99), _, structure)) = declarations.get_mut(&key) {
                    if targets.len() == 1 {
                        *structure = targets.into_iter().next();
                    }
                }
            }
        }
    }
    Ok(json!({"declarations": declarations, "structures": structures}))
}

pub(crate) fn fbd_classes(archive: &Archive) -> Result<BTreeMap<String, Vec<(i64, String)>>> {
    let mut classes: BTreeMap<String, Vec<(i64, String)>> = BTreeMap::new();
    if !archive
        .names()
        .any(|name| name.eq_ignore_ascii_case("LabelData.db"))
    {
        return Ok(classes);
    }
    let db = Database::member(archive, "LabelData.db")?;
    for row in db.query(
        "SELECT r.LabelID,r.RowID,c.ColumnStrValue FROM RowTbl r
         LEFT JOIN ColumnDataTbl c ON c.LabelID=r.LabelID AND c.RowID=r.RowID AND c.ColumnID=1
         ORDER BY r.LabelID,r.RowID",
    )? {
        let class = row[2].text().unwrap_or_default().to_owned();
        classes
            .entry(id_part(&row[0])?)
            .or_default()
            .push((row[1].integer().ok_or("FBD宣言の行番号が不正")?, class));
    }
    Ok(classes)
}

#[cfg(test)]
mod special_device_tests {
    use super::*;

    /// samples/label-device-alias.gx3 with ALIASW moved from D200 to `device` (four letters).
    fn alias(device: &str, kind: i64) -> Option<(String, u32)> {
        let utf16 = |text: &str| text.encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<_>>();
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/label-device-alias.gx3");
        let mut data = Archive::open(&path).unwrap().read("LabelData.db").unwrap();
        let (from, to) = (utf16("D200"), utf16(device));
        assert_eq!(from.len(), to.len());
        let found: Vec<_> = (0..data.len() - from.len()).filter(|&at| data[at..].starts_with(&from)).collect();
        assert!(!found.is_empty());
        for at in found {
            data[at..at + to.len()].copy_from_slice(&to);
        }
        let db = Database::open(data, "LabelData.db").unwrap();
        let key = "_lid/669554587792821562/6";
        let declarations = Shapes::from([(key.to_owned(), (Some(kind), Vec::new()))]);
        device_aliases(&db, &declarations, &mut BitAliases::new(), &mut Vec::new(), &mut Vec::new()).unwrap().remove(key)
    }

    #[test]
    fn labels_keep_their_special_device_assignments() {
        assert_eq!(alias("D200", 4), Some(("D".into(), 200)));
        assert_eq!(alias("SM52", 1), Some(("SM".into(), 52)));
        assert_eq!(alias("SD20", 4), Some(("SD".into(), 20)));
        assert_eq!(alias("SM52", 4), None);
        assert_eq!(alias("D2.0", 1), None);
    }

    /// The members of samples/iec-struct-addresses.gx3, with Tank.Go moved from M100 to `device` (four letters).
    fn members(device: &str) -> (DeviceAliases, BitAliases, Vec<Unsupported>) {
        changed("iec-struct-addresses", "M100", device)
    }

    /// The members of a sample, with `device` in place of `own`.
    fn changed(sample: &str, own: &str, device: &str) -> (DeviceAliases, BitAliases, Vec<Unsupported>) {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../samples/{sample}.gx3"));
        let archive = Archive::open(&path).unwrap();
        let declarations = serde_json::from_value(labels(&archive).unwrap().shapes["declarations"].clone()).unwrap();
        let mut data = archive.read("LabelData.db").unwrap();
        let wide = |text: &str| -> Vec<Vec<u8>> {
            let units = || text.encode_utf16();
            vec![units().flat_map(u16::to_be_bytes).collect(), units().flat_map(u16::to_le_bytes).collect(), text.into()]
        };
        for (from, to) in wide(own).into_iter().zip(wide(device)) {
            for at in 0..data.len() - from.len() {
                if data[at..].starts_with(&from) {
                    data[at..at + to.len()].copy_from_slice(&to);
                }
            }
        }
        let db = Database::open(data, "LabelData.db").unwrap();
        let (mut aliases, mut bits, mut unsupported) = (DeviceAliases::new(), BitAliases::new(), Vec::new());
        member_aliases(&db, &declarations, &mut aliases, &mut bits, &mut unsupported).unwrap();
        (aliases, bits, unsupported)
    }

    #[test]
    fn members_of_every_type_and_depth_keep_their_devices() {
        let (aliases, bits, unsupported) = members("M100");
        assert!(bits.is_empty() && unsupported.is_empty());
        let mut devices: Vec<_> = aliases.values().map(|(area, address)| (area.as_str(), *address)).collect();
        devices.sort_unstable();
        assert_eq!(devices, [
            ("B", 0x1F), ("D", 100), ("D", 104), ("D", 110), ("D", 120), ("D", 130), ("D", 140), ("D", 141),
            ("D", 200), ("D", 204), ("D", 210), ("D", 211), ("D", 220), ("D", 230), ("D", 240), ("D", 241),
            ("D", 250), ("D", 260), ("D", 264), ("M", 100), ("M", 110), ("M", 200), ("M", 210), ("M", 220), ("W", 0x1F),
        ]);
        // Tank.Inner.PY
        let nested = aliases.iter().find(|(_, device)| device.1 == 140).unwrap().0;
        assert_eq!(gx3sim_ir::alias::label_path(nested).unwrap().len(), 3);
    }

    #[test]
    fn every_element_of_an_array_of_structures_has_its_devices() {
        let path = |device: &(&str, u32), aliases: &DeviceAliases| -> Vec<Option<i32>> {
            let (key, _) = aliases.iter().find(|(_, own)| (own.0.as_str(), own.1) == *device).unwrap();
            gx3sim_ir::alias::label_path(key).unwrap().iter().map(|(_, element)| *element).collect()
        };
        // Boxes[0..1].Sp[0..1], and Lone.Sp[0..1].
        let (aliases, bits, unsupported) = changed("struct-array-addresses-nested", "M1300", "M1300");
        assert!(bits.is_empty() && unsupported.is_empty());
        assert_eq!(aliases.len(), 2 * (3 + 2 * 3) + 3 + 2 * 3);
        assert_eq!(path(&("D", 1314), &aliases), [Some(1), Some(1), None]);
        assert_eq!(path(&("M", 1309), &aliases), [Some(1), Some(1), None]);
        assert_eq!(path(&("D", 1355), &aliases), [None, Some(1), None]);

        // InWord[0..1]: On1, On2, Marks[0..2], Inner.Lit and Last.
        let sample = "struct-array-addresses-bits";
        let (aliases, bits, unsupported) = changed(sample, "D1403.0", "D1403.D");
        assert!(unsupported.is_empty());
        assert_eq!((aliases.len(), bits.len()), (2 * 5 + 2 * 2 + 2, 2 * 7));
        let (key, _) = bits.iter().find(|(_, own)| **own == ("D".to_owned(), 1423, 15)).unwrap();
        let path: Vec<_> = gx3sim_ir::alias::label_path(key).unwrap().iter().map(|(_, element)| *element).collect();
        assert_eq!(path, [Some(1), Some(2)]);
        // The third BOOL from bit 14 is on the next word.
        let (_, bits, unsupported) = changed(sample, "D1403.0", "D1403.E");
        assert_eq!((bits.len(), unsupported.len()), (2 * 7, 0));
        assert!(bits.values().any(|own| *own == ("D".to_owned(), 1404, 0)));

        // Longs[0..1]: 18 BOOLs and one more. Edges[0..1].PartList[0..1] starts on bit 1 of a word.
        let sample = "struct-array-addresses-word-layout";
        let (_, bits, unsupported) = changed(sample, "D1683.1", "D1683.1");
        assert!(unsupported.is_empty());
        assert_eq!(bits.len(), 2 * 19 + 2 * (4 + 2 * 2));
        for (word, bit, expected) in [
            (1662, 1, vec![Some(0), Some(17)]),
            (1686, 1, vec![Some(0), Some(1), None]),
            (1704, 0, vec![Some(1), Some(1), None]),
        ] {
            let (key, _) = bits.iter().find(|(_, own)| **own == ("D".to_owned(), word, bit)).unwrap();
            let path: Vec<_> = gx3sim_ir::alias::label_path(key).unwrap().iter().map(|(_, element)| *element).collect();
            assert_eq!(path, expected);
        }
        // A place that does not agree with the layout.
        for other in ["D1683.2", "D1682.1"] {
            assert!(!changed(sample, "D1683.1", other).2.is_empty(), "{other}");
        }
    }

    #[test]
    fn a_member_on_a_bit_of_a_word_is_that_bit_and_others_that_do_not_fit_are_refused() {
        let (aliases, bits, unsupported) = members("D1.F");
        assert_eq!(aliases.len(), 24);
        assert_eq!(bits.values().collect::<Vec<_>>(), [&("D".to_owned(), 1, 15)]);
        assert!(unsupported.is_empty());
        // A BOOL cannot be a whole word.
        for device in ["D100", "M1.F", "U0.1"] {
            let (aliases, bits, unsupported) = members(device);
            assert_eq!((aliases.len(), bits.len()), (24, 0), "{device}");
            assert_eq!(unsupported.len(), 1, "{device}");
            assert!(unsupported[0].1.contains(device), "{:?}", unsupported[0]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::constant_value;

    #[test]
    fn a_real_constant_label_out_of_range_is_not_read_as_zero() {
        for text in ["1.5", "REAL#1.5", "E1.5", "0.0", "-0.0", "1.18E-38"] {
            assert!(constant_value(Some(6), text).is_some(), "{text}");
        }
        for text in ["1.0E-99", "1.0E-999", "REAL#1.0E-999", "3.4028236E+38", "1.0E999"] {
            assert_eq!(constant_value(Some(6), text), None, "{text}");
        }
        assert_eq!(constant_value(Some(7), "1.0E-99").as_deref(), Some("1.0E-99"));
    }
}
