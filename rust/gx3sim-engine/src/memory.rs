use crate::address_cells::{Address, AddressRef, WordCell, WordValue};
use crate::address_trace::Access as AddressAccess;
use crate::clock::CpuClock;
use crate::fc_memory::{FunctionMemory, Layout as FunctionLayout};
use crate::initial::{instance_member, PreparedLabels};
use crate::real::Real32;
use crate::subroutine::{function_slot, Frame};
use crate::units::{fields as node_fields, BufferRef, UnitBuffers};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

mod bank;
pub(crate) use bank::BLOCK_WORDS;
mod labels;
mod word_block;
pub(crate) use labels::LabelSlots;
use labels::{Binding as LabelBinding, LabelBank, LabelRef};
pub(crate) mod digest;
pub(crate) mod external;
use bank::DeviceBank;

type Device = (String, u32);
type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Scalar {
    Bool(bool),
    Int(i64),
    Float(Real32),
    LongReal(f64),
}

impl Scalar {
    /// Whether both hold the same bits: `0.0` and `-0.0` differ, and a NaN is the same as itself.
    pub fn same(self, other: Self) -> bool {
        match (self, other) {
            (Self::Float(one), Self::Float(other)) => one.bits() == other.bits(),
            (Self::LongReal(one), Self::LongReal(other)) => one.to_bits() == other.to_bits(),
            _ => self == other,
        }
    }

    pub fn bit(self) -> Result<bool> {
        match self {
            Self::Bool(v) => Ok(v),
            _ => Err("type_mismatch: expected BOOL".into()),
        }
    }

    pub fn integer(self) -> Result<i64> {
        match self {
            Self::Int(v) => Ok(v),
            _ => Err("type_mismatch: expected integer".into()),
        }
    }

    pub fn real(self) -> Result<Real32> {
        match self {
            Self::Float(value) => Ok(value),
            _ => Err("type_mismatch: expected REAL".into()),
        }
    }

    pub fn long_real(self) -> Result<f64> {
        match self {
            Self::LongReal(value) if value.is_finite() => Ok(value),
            Self::LongReal(value) => Err(format!("non_finite_real: {value}")),
            _ => Err("type_mismatch: expected LREAL".into()),
        }
    }

    fn word_pattern(self) -> Result<i64> {
        match self {
            Self::Float(value) => Ok(i64::from(value.bits())),
            _ => self.integer(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Code {
    Text,
    Bool,
    Word,
    Unsigned16,
    Unsigned32,
    Signed16,
    Double,
    Signed32,
    Real32,
    Real64,
}

impl Code {
    pub fn parse(code: &str) -> Result<Self> {
        Ok(match code {
            "Ass" => Self::Text,
            "Abl" => Self::Bool,
            "A16" => Self::Word,
            "A16u" => Self::Unsigned16,
            "A16s" => Self::Signed16,
            "A32" => Self::Double,
            "A32u" => Self::Unsigned32,
            "A32s" => Self::Signed32,
            "Ar32" => Self::Real32,
            "Ar64" => Self::Real64,
            _ => return Err(format!("unsupported_type: {code}")),
        })
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Text => "Ass",
            Self::Bool => "Abl",
            Self::Word => "A16",
            Self::Unsigned16 => "A16u",
            Self::Signed16 => "A16s",
            Self::Double => "A32",
            Self::Unsigned32 => "A32u",
            Self::Signed32 => "A32s",
            Self::Real32 => "Ar32",
            Self::Real64 => "Ar64",
        }
    }
    /// A 16-bit integer.
    fn single_word(self) -> bool {
        matches!(self, Code::Word | Code::Unsigned16 | Code::Signed16)
    }

    fn double(self) -> bool {
        matches!(
            self,
            Self::Double | Self::Unsigned32 | Self::Signed32 | Self::Real32
        )
    }
    fn read_mask(self) -> u64 {
        match self {
            Self::Word | Self::Unsigned16 | Self::Signed16 => u16::MAX.into(),
            Self::Double | Self::Unsigned32 | Self::Signed32 => u32::MAX.into(),
            Self::Text | Self::Bool | Self::Real32 | Self::Real64 => u64::MAX,
        }
    }
    pub(crate) fn normalize(self, v: Scalar) -> Result<Scalar> {
        if self == Self::Bool {
            return match v {
                Scalar::Int(0) => Ok(Scalar::Bool(false)),
                Scalar::Int(1) => Ok(Scalar::Bool(true)),
                _ => Ok(Scalar::Bool(v.bit()?)),
            };
        }
        if self == Self::Real32 {
            return match v {
                Scalar::Int(n) => Ok(Scalar::Float(Real32::new(n as f64)?)),
                Scalar::LongReal(_) => Ok(Scalar::Float(Real32::new(v.long_real()?)?)),
                _ => Ok(Scalar::Float(v.real()?)),
            };
        }
        if self == Self::Real64 {
            return Ok(Scalar::LongReal(match v {
                Scalar::Int(n) => n as f64,
                Scalar::Float(value) => value.as_f64(),
                _ => v.long_real()?,
            }));
        }
        let n = v.integer()?;
        Ok(Scalar::Int(match self {
            Self::Word | Self::Unsigned16 => n as u16 as i64,
            Self::Signed16 => n as i16 as i64,
            Self::Double | Self::Unsigned32 => n as u32 as i64,
            Self::Signed32 => n as i32 as i64,
            Self::Text => return Err("type_mismatch: scalar as STRING".into()),
            Self::Bool | Self::Real32 | Self::Real64 => unreachable!(),
        }))
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
enum Place {
    Bit(Device),
    Word(Device),
    WordBit(Box<Arg>, u8),
    Indirect(Box<Arg>, u32),
    Digits(Device, u8),
    Indexed {
        base: Device,
        register: u32,
        word: bool,
        /// An LZ register, whose 32-bit value is the offset.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        long: bool,
    },
    IndexedElement(IndexedElement),
    ArrayWordBlock {
        label: String,
        first: i32,
        length: u32,
    },
    MemberWordBlock(Arc<[String]>),
    Label(LabelRef),
    MemberWord {
        member: String,
        storage: Code,
        shift: u8,
    },
    Timer(String, TimedDevice),
    Buffer(BufferRef),
    Formal(usize, Option<u32>),
    Constant(Scalar),
    // A checkpoint has the number of the variant: new ones go to the end.
    /// Whether the last OUT of a timer or counter label was ON.
    TimerCoil(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum TimedDevice {
    Timer,
    Counter,
    Retentive,
    LongTimer,
    LongRetentive,
    LongCounter,
}

// Legacy states can contain the literal spelling used by the instruction.
fn unpad_counter(name: &str) -> Option<String> {
    let digits = name.strip_prefix("C0")?;
    if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let number = digits.trim_start_matches('0');
    Some(format!("C{}", if number.is_empty() { "0" } else { number }))
}

/// The area and the number of `d{s=TS:a=100:vt=nn}`, a device of a timer or a counter as ST saves it.
fn timer_device(raw: &str) -> Option<(&str, u32)> {
    let (area, number) = raw.strip_prefix("d{s=")?.strip_suffix(":vt=nn}")?.split_once(":a=")?;
    matches!(area, "TS" | "TC" | "TN" | "CS" | "CC" | "CN").then_some(())?;
    Some((area, number.parse().ok()?))
}

impl TimedDevice {
    pub fn long(self) -> bool {
        matches!(
            self,
            Self::LongTimer | Self::LongRetentive | Self::LongCounter
        )
    }
    pub(crate) fn counter(self) -> bool {
        matches!(self, Self::Counter | Self::LongCounter)
    }
    fn retained(self) -> bool {
        matches!(self, Self::Retentive | Self::LongRetentive)
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Arg {
    place: Place,
    pub code: Code,
}

const AREAS: &[&str] = &[
    "DY", "SM", "SD", "ZR", "SW", "SB", "D", "R", "W", "Z", "X", "Y", "M", "L", "F", "V", "B",
];

/// The long index registers LZn, kept as two words each: the low word at 2n and the high word after
/// it. They are outside `AREAS` because one register is one 32-bit value, not a word.
pub(crate) const LONG_REGISTERS: &str = "LZ";

fn long_register(register: u32) -> Option<u32> {
    register.checked_mul(2)
}

/// The number of a long index register written as `LZ0` or saved as `d{s=LZ:a=0:vt=nn}`.
fn long_register_number(raw: &str) -> Option<u32> {
    let digits = raw
        .strip_prefix("d{s=LZ:a=")
        .and_then(|rest| rest.strip_suffix(":vt=nn}"))
        .or_else(|| raw.strip_prefix(LONG_REGISTERS))?;
    (!digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit()))
        .then(|| digits.parse().ok())?
}

fn word_area(area: &str) -> bool {
    matches!(area, "D" | "SD" | "R" | "ZR" | "W" | "SW" | "Z")
}

enum SystemRelay {
    Constant(bool),
    FirstScan(bool),
    ClockMs(u16),
}

fn system_relay(area: &str, number: u32) -> Option<SystemRelay> {
    match (area, number) {
        ("SM", 400) => Some(SystemRelay::Constant(true)),
        ("SM", 401) => Some(SystemRelay::Constant(false)),
        ("SM", 402) => Some(SystemRelay::FirstScan(true)),
        ("SM", 403) => Some(SystemRelay::FirstScan(false)),
        ("SM", 409) => Some(SystemRelay::ClockMs(10)),
        ("SM", 410) => Some(SystemRelay::ClockMs(100)),
        ("SM", 411) => Some(SystemRelay::ClockMs(200)),
        ("SM", 412) => Some(SystemRelay::ClockMs(1000)),
        ("SM", 413) => Some(SystemRelay::ClockMs(2000)),
        _ => None,
    }
}

/// The block number of R.
const FILE_REGISTER_BLOCK: u32 = 312;

fn word_count(code: Code) -> u32 {
    if code == Code::Real64 {
        4
    } else {
        1 + u32::from(code.double())
    }
}

pub(crate) fn check_writable_bit_range(area: &str, cells: std::ops::RangeInclusive<u32>) -> Result<()> {
    if area == "SM" {
        if let Some(number) =
            (400..=413).find(|&n| cells.contains(&n) && system_relay(area, n).is_some())
        {
            return Err(format!("special_relay_write: {area}{number}"));
        }
    }
    Ok(())
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
enum BitCell {
    Known(bool),
    Unknown(#[serde(with = "crate::checkpoint::sources")] Arc<str>),
}
impl From<bool> for BitCell {
    fn from(value: bool) -> Self {
        Self::Known(value)
    }
}
impl std::fmt::Display for BitCell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Known(value) => std::fmt::Display::fmt(value, f),
            Self::Unknown(source) => write!(f, r#"["indeterminate","{source}"]"#),
        }
    }
}
fn device_bit(
    bits: &DeviceBank<BitCell>,
    key: &Device,
    now_ms: f64,
    first_scan: bool,
) -> Result<bool> {
    if let Some(relay) = system_relay(&key.0, key.1) {
        return Ok(match relay {
            SystemRelay::Constant(value) => value,
            SystemRelay::FirstScan(polarity) => first_scan == polarity,
            // Virtual power-on starts the OFF half of each period at 0 ms.
            SystemRelay::ClockMs(period) => now_ms % f64::from(period) >= f64::from(period) / 2.0,
        });
    }
    match bits.get(&key.0, key.1) {
        None => Ok(false),
        Some(BitCell::Known(value)) => Ok(*value),
        Some(BitCell::Unknown(source)) => Err(format!("indeterminate_value_used: {source}")),
    }
}

pub(crate) fn array_fields(raw: &str) -> Option<(&str, &str)> {
    let node = node_fields(raw, "A").filter(|node| node.len() == 2)?;
    let base = *node.get("a")?;
    let index = node.get("i")?.strip_prefix('[')?.strip_suffix(']')?;
    Some((base, index))
}

fn written_path(raw: &str) -> String {
    if let Some((base, indexes)) = array_fields(raw) {
        if let Some(indexes) = constant_array_indexes(indexes) {
            let indexes: Vec<_> = indexes.iter().map(i32::to_string).collect();
            return format!("{}[{}]", written_path(base), indexes.join(","));
        }
    }
    if let Some(fields) = node_fields(raw, "I") {
        if let (Some(base), Some(member)) = (fields.get("b"), fields.get("m")) {
            let member = member.strip_prefix('p').unwrap_or(member);
            return format!("{}.{}", written_path(base), written_path(member));
        }
    }
    raw.strip_prefix("l{id=").and_then(|id| id.strip_suffix('}')).unwrap_or(raw).to_owned()
}

fn array_element(raw: &str) -> Option<(&str, i32)> {
    let (base, index) = array_fields(raw)?;
    let base = base.strip_prefix("l{id=")?.strip_suffix('}')?;
    Some((base, constant_array_index(index)?))
}

/// An element whose indexes are all constants, of an array of any rank.
fn constant_element(raw: &str) -> Option<(&str, Vec<i32>)> {
    let (base, indexes) = array_fields(raw)?;
    let base = base.strip_prefix("l{id=")?.strip_suffix('}')?;
    Some((base, constant_array_indexes(indexes)?))
}

/// Whether an array of the operand has several indexes, `i=[c{...}:l{...}]`. Every other colon
/// after a brace is followed by a field name: `}:m=`, `}:i=`.
fn has_index_list(raw: &str) -> bool {
    raw.contains("A{a=")
        && raw.split("}:").skip(1).any(|next| {
            next.find('{').is_some_and(|brace| !next[..brace].contains('='))
        })
}

fn constant_array_indexes(indexes: &str) -> Option<Vec<i32>> {
    // A constant has no braces of its own.
    indexes.split_inclusive('}').map(|index| constant_array_index(index.strip_prefix(':').unwrap_or(index))).collect()
}

/// How many elements come before this one, the last index moving fastest.
fn element_offset(dims: &[(i64, i64)], indexes: &[i32]) -> Option<u32> {
    if dims.is_empty() || dims.len() != indexes.len() {
        return None;
    }
    let offset = dims.iter().zip(indexes).try_fold(0_i64, |offset, ((first, count), index)| {
        let index = i64::from(*index).checked_sub(*first).filter(|n| (0..*count).contains(n))?;
        offset.checked_mul(*count)?.checked_add(index)
    })?;
    u32::try_from(offset).ok()
}

fn constant_array_index(index: &str) -> Option<i32> {
    let index = node_fields(index, "c").filter(|index| index.len() == 4)?;
    let value = index.get("v")?.parse::<i32>().ok()?;
    let text = value.to_string();
    if index.get("s") != Some(&"K_1")
        || index.get("si") != Some(&"s")
        || index.get("v") != Some(&text.as_str())
        || index.get("t") != Some(&text.as_str())
    {
        return None;
    }
    Some(value)
}

/// The outermost label of a cell name such as `I{b=A{a=l{id=_lid/1/7}:i=[...]}:m=pl{...}}`,
/// then the members on the way to the cell.
fn label_ids(name: &str) -> impl Iterator<Item = (&str, i64)> {
    name.split("_lid/").skip(1).filter_map(|part| {
        let (table, row) = part.split_once('/')?;
        let digits = row.len() - row.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        Some((table, row[..digits].parse().ok()?))
    })
}

pub(crate) fn element_key(base: &str, index: i32) -> String {
    format!("A{{a=l{{id={base}}}:i=[c{{s=K_1:v={index}:t={index}:si=s}}]}}")
}

/// Whether the saved operand `d{s=D:a=50:vt=nn}` is this word device, which the reader names `D50`.
pub(crate) fn is_saved_word(saved: &str, name: &str) -> bool {
    let word = |raw| match Arg::parse(raw, "A16s", false).ok()?.place {
        Place::Word(device) => Some(device),
        _ => None,
    };
    saved.starts_with("d{") && word(saved).is_some_and(|device| word(name) == Some(device))
}

/// Whether the saved operand is this element. GX Works3 saves an index that does not fit INT as
/// DINT (`K_2`), and may leave the display text `t` out. `element_key` is the one name used here.
pub(crate) fn is_saved_element(saved: &str, base: &str, index: i64) -> bool {
    let size = if i16::try_from(index).is_ok() { "K_1" } else { "K_2" };
    ["", &format!(":t={index}")].iter().any(|text| {
        saved == format!("A{{a=l{{id={base}}}:i=[c{{s={size}:v={index}{text}:si=s}}]}}")
    })
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct IndexedElement {
    label: String,
    index: Box<Arg>,
    first: i64,
    count: i64,
    /// The member of a structure element, as in `STORE[Z0].ID`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    member: Option<String>,
    /// The element of an array member, as in `STORE[1].ARR[Z1]`: index, first, count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    member_index: Option<(Box<Arg>, i64, i64)>,
}

/// The current value of an array index, within `first..first + count`.
fn index_in_range(memory: &Memory, index: &Arg, first: i64, count: i64, label: &str) -> Result<i32> {
    let index = memory.read(index)?.integer()?;
    if !index
        .checked_sub(first)
        .is_some_and(|i| (0..count).contains(&i))
    {
        return Err(format!("address_out_of_range: {label}[{index}]"));
    }
    i32::try_from(index).map_err(|_| format!("address_out_of_range: {label}[{index}]"))
}

impl IndexedElement {
    fn current_index(&self, memory: &Memory) -> Result<i32> {
        index_in_range(memory, &self.index, self.first, self.count, &self.label)
    }

    fn resolve(&self, memory: &Memory, code: Code) -> Result<Arg> {
        let index = self.current_index(memory)?;
        let element = element_key(&self.label, index);
        let mut key = match &self.member {
            Some(member) => format!("I{{b={element}:m=pl{{id={member}}}}}"),
            None => element,
        };
        if let Some((index, first, count)) = &self.member_index {
            let index = index_in_range(memory, index, *first, *count, &key)?;
            key = format!("A{{a={key}:i=[c{{s=K_1:v={index}:t={index}:si=s}}]}}");
        }
        Ok(Arg { place: Place::Label(key.into()), code })
    }
}

fn declared_array_place(raw: &str, code: &str, labels: &gx3sim_ir::LabelShapes) -> Option<Place> {
    let (base, index) = array_fields(raw)?;
    if base.starts_with("I{") {
        let Some((Some(1), dims)) =
            structure_member(base).and_then(|leaf| labels.declarations.get(leaf))
        else {
            return None;
        };
        let [(first, length)] = dims.as_slice() else {
            return None;
        };
        return (code == "Abl"
            && constant_array_index(index)
                .and_then(|i| i64::from(i).checked_sub(*first))
                .is_some_and(|offset| (0..*length).contains(&offset)))
        .then(|| Place::Label(member_name(raw).as_ref().into()));
    }
    let base = base.strip_prefix("l{id=")?.strip_suffix('}')?;
    if code == "Abl" && scalar_label_id(base) {
        let (Some(1), dims) = labels.declarations.get(base)? else {
            return None;
        };
        let [(first, count)] = dims.as_slice() else {
            return None;
        };
        let register = index.strip_prefix("d{s=Z:a=")?.strip_suffix(":vt=nn}")?;
        if !register.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        return Some(Place::IndexedElement(IndexedElement {
            label: base.into(),
            index: Box::new(Arg {
                place: Place::Word(("Z".into(), register.parse().ok()?)),
                code: Code::Signed16,
            }),
            first: *first,
            count: *count,
            member: None,
            member_index: None,
        }));
    }
    let (owner, array) = member_fields(base)?;
    let index = index.strip_prefix("l{id=")?.strip_suffix('}')?;
    let (index_owner, index_label) = member_fields(index)?;
    if owner != index_owner || array.rsplit_once('/')?.0 != index_label.rsplit_once('/')?.0 {
        return None;
    }
    let index_code = match labels.declarations.get(index_label)? {
        (Some(4), dims) if dims.is_empty() => Code::Signed16,
        (Some(5), dims) if dims.is_empty() => Code::Signed32,
        _ => return None,
    };
    let (declaration, dims) = labels.declarations.get(array)?;
    let [(first, count)] = dims.as_slice() else {
        return None;
    };
    if !matches!(
        (declaration, code),
        (Some(1), "Abl") | (Some(2), "A16") | (Some(5), "A32" | "A32s") | (Some(6), "Ar32")
    ) {
        return None;
    }
    Some(Place::IndexedElement(IndexedElement {
        label: base.into(),
        index: Box::new(Arg {
            place: Place::Label(index.into()),
            code: index_code,
        }),
        first: *first,
        count: *count,
        member: None,
        member_index: None,
    }))
}

/// `STORE[Z0].ID`: a member of a structure array element chosen by an index register.
/// A constant element (`STORE[1].ID`) is an ordinary label cell and is not handled here.
fn indexed_member_place(raw: &str, labels: &gx3sim_ir::LabelShapes) -> Option<Place> {
    let fields = node_fields(raw, "I").filter(|fields| fields.len() == 2)?;
    let member = fields.get("m")?.strip_prefix("pl{id=")?.strip_suffix('}')?;
    let (base, index) = array_fields(fields.get("b")?)?;
    let base = base.strip_prefix("l{id=")?.strip_suffix('}')?;
    if !scalar_label_id(base) || !scalar_label_id(member) {
        return None;
    }
    let register = index.strip_prefix("d{s=Z:a=")?.strip_suffix(":vt=nn}")?;
    if register.is_empty() || !register.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let (_, dims) = labels.declarations.get(base)?;
    let [(first, count)] = dims.as_slice() else {
        return None;
    };
    if !labels.declarations.get(member)?.1.is_empty() {
        return None;
    }
    Some(Place::IndexedElement(IndexedElement {
        label: base.into(),
        index: Box::new(Arg {
            place: Place::Word(("Z".into(), register.parse().ok()?)),
            code: Code::Signed16,
        }),
        first: *first,
        count: *count,
        member: Some(member.into()),
        member_index: None,
    }))
}

/// `STORE[i].ARR[j]`, an element of an array member of a structure array element, is saved
/// as `A{a=I{b=A{a=l{id=STORE}:i=[i]}:m=pl{id=ARR}}:i=[j]}`: `(STORE, i, ARR, j)`.
fn member_array_fields(raw: &str) -> Option<(&str, &str, &str, &str)> {
    let (path, inner) = array_fields(raw)?;
    let fields = node_fields(path, "I").filter(|fields| fields.len() == 2)?;
    let member = fields.get("m")?.strip_prefix("pl{id=")?.strip_suffix('}')?;
    let (base, outer) = array_fields(fields.get("b")?)?;
    let base = base.strip_prefix("l{id=")?.strip_suffix('}')?;
    (scalar_label_id(base) && scalar_label_id(member)).then_some((base, outer, member, inner))
}

/// The cell name of a member of a structure. Outside its FB, GX Works3 saves `Inst.Item.ID` with
/// `Inst.Item` as the base itself; in the body, `Item.ID` gets it as a label. The label is used for both.
fn member_name(raw: &str) -> std::borrow::Cow<'_, str> {
    let Some(start) = ["b=I{", "a=I{"].iter().filter_map(|base| raw.find(base)).min().map(|at| at + 2) else {
        return raw.into();
    };
    let mut depth = 0;
    let Some(end) = raw[start..].bytes().position(|c| {
        depth += i32::from(c == b'{') - i32::from(c == b'}');
        c == b'}' && depth == 0
    }) else {
        return raw.into();
    };
    let (node, rest) = raw[start..].split_at(end + 1);
    let of_instance = node_fields(node, "I").is_some_and(|fields| fields.get("m").is_some_and(|m| m.starts_with("l{")));
    let own = if of_instance { format!("l{{id={node}}}") } else { member_name(node).into_owned() };
    format!("{}{own}{rest}", &raw[..start]).into()
}

/// Whether the operand is a constant element of an array member of a structure: `STORE[1].ARR[2]`, or
/// `ITEM.ARR[2]` of a structure that is not in an array.
fn is_member_element(raw: &str) -> bool {
    array_fields(raw).is_some_and(|(path, index)| {
        constant_array_indexes(index).is_some()
            && node_fields(path, "I").is_some_and(|fields| fields.get("m").is_some_and(|m| m.starts_with("pl{")))
            && structure_member(path).is_some()
    })
}

/// Whether the operand is `Inst.List[1]`, a declared element of a one-dimensional array in an FB instance seen from
/// outside, and `code` is the type of its numbers.
fn is_instance_element(raw: &str, code: &str, labels: &gx3sim_ir::LabelShapes) -> bool {
    let shape = array_fields(raw).and_then(|(path, index)| {
        let (_, leaf) = member_fields(path).filter(|_| path.starts_with("I{"))?;
        Some((labels.declarations.get(leaf)?, i64::from(constant_array_index(index)?)))
    });
    let Some(((kind, dims), index)) = shape else { return false };
    let [(first, count)] = dims.as_slice() else { return false };
    index.checked_sub(*first).is_some_and(|offset| (0..*count).contains(&offset))
        && match kind {
            Some(2 | 4) => matches!(code, "A16" | "A16s" | "A16u"),
            Some(3 | 5) => matches!(code, "A32" | "A32s" | "A32u"),
            Some(6) => code == "Ar32",
            _ => false,
        }
}

/// A constant or index-register array index, read as INT.
fn array_index_arg(index: &str) -> Option<Arg> {
    let place = match constant_array_index(index) {
        Some(value) => Place::Constant(Scalar::Int(value.into())),
        None => {
            let register = index.strip_prefix("d{s=Z:a=")?.strip_suffix(":vt=nn}")?;
            if register.is_empty() || !register.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            Place::Word(("Z".into(), register.parse().ok()?))
        }
    };
    Some(Arg { place, code: Code::Signed16 })
}

/// `STORE[Z0].ARR[1]`, `STORE[0].ARR[Z1]`: an element of an array member with an index
/// register on either level. With both indexes constant (`STORE[1].ARR[2]`) the element is
/// an ordinary label cell, as `STORE[1].ID` is.
fn member_array_place(raw: &str, labels: &gx3sim_ir::LabelShapes) -> Option<Place> {
    let (base, outer, member, inner) = member_array_fields(raw)?;
    let [(first, count)] = labels.declarations.get(base)?.1.as_slice() else {
        return None;
    };
    let (member_type, member_dims) = labels.declarations.get(member)?;
    let [(member_first, member_count)] = member_dims.as_slice() else {
        return None;
    };
    if *member_type == Some(99) {
        return None;
    }
    let (outer, inner) = (array_index_arg(outer)?, array_index_arg(inner)?);
    if matches!((&outer.place, &inner.place), (Place::Constant(_), Place::Constant(_))) {
        return Some(Place::Label(raw.into()));
    }
    Some(Place::IndexedElement(IndexedElement {
        label: base.into(),
        index: Box::new(outer),
        first: *first,
        count: *count,
        member: Some(member.into()),
        member_index: Some((Box::new(inner), *member_first, *member_count)),
    }))
}

fn member_key(owner: &str, leaf: &str) -> String {
    format!("I{{b=l{{id={owner}}}:m=l{{id={leaf}}}}}")
}

pub(crate) fn member_fields(raw: &str) -> Option<(&str, &str)> {
    let inner = raw.strip_prefix("I{b=l{id=")?.strip_suffix("}}")?;
    let (owner, leaf) = inner.rsplit_once("}:m=l{id=")?;
    if owner.starts_with("I{") {
        structure_member(raw)?;
        if !scalar_label_id(leaf) {
            return None;
        }
    } else {
        instance_member(raw)?;
    }
    Some((owner, leaf))
}

fn scalar_label_id(raw: &str) -> bool {
    raw.strip_prefix("_lid/")
        .and_then(|id| id.split_once('/'))
        .is_some_and(|(table, row)| {
            !table.is_empty()
                && table.bytes().all(|b| b.is_ascii_digit())
                && row.parse::<i64>().is_ok()
        })
}

/// The member `STORE[1].TRACK` of its constant element `STORE[1].TRACK[2]`.
fn inner_element(raw: &str) -> Option<&str> {
    let (path, indexes) = array_fields(raw)?;
    (path.starts_with("I{") && constant_array_indexes(indexes).is_some()).then_some(path)
}

/// Whether the operand is a member of such an element, or of an element of an array in an FB instance.
fn has_inner_element(mut raw: &str) -> bool {
    while let Some(base) = node_fields(raw, "I").and_then(|fields| fields.get("b").copied()) {
        let of_instance = constant_element(base).is_some_and(|(array, _)| array.starts_with("I{"));
        if of_instance || inner_element(base).is_some() {
            return true;
        }
        raw = base;
    }
    false
}

pub(crate) fn structure_member(mut raw: &str) -> Option<&str> {
    let mut leaf = None;
    loop {
        // A constant element of an array of structures inside a structure: `STORE[1].TRACK[2]`.
        if let Some(path) = inner_element(raw) {
            raw = path;
        }
        if !raw.starts_with("I{") {
            break;
        }
        let fields = node_fields(raw, "I").filter(|fields| fields.len() == 2)?;
        let member = fields.get("m")?;
        let id = member
            .strip_prefix("l{id=")
            .or_else(|| member.strip_prefix("pl{id="))?
            .strip_suffix('}')
            .filter(|id| scalar_label_id(id))?;
        leaf.get_or_insert(id);
        raw = fields.get("b")?;
        if let Some(inner) = raw.strip_prefix("l{id=").and_then(|s| s.strip_suffix('}')) {
            if inner.starts_with("I{") {
                raw = inner;
            }
        }
    }
    // A member of a constant element of a structure array: STORE[1].ID.
    let id = match constant_element(raw) {
        Some((base, _)) => base,
        None => raw.strip_prefix("l{id=")?.strip_suffix('}')?,
    };
    // The label may be one of an FB instance, as `Kept` is in the body of the FB.
    (scalar_label_id(id) || id.starts_with("I{") && instance_member(id).is_some()).then_some(())?;
    leaf
}

fn scalar_storage(shape: &gx3sim_ir::LabelShape) -> Option<Code> {
    match (&shape.0, shape.1.as_slice()) {
        (Some(2 | 4), []) => Some(Code::Word),
        (Some(3), []) => Some(Code::Double),
        (Some(5), []) => Some(Code::Signed32),
        (Some(6), []) => Some(Code::Real32),
        _ => None,
    }
}

/// Scalar WORD/INT members form a block only while consecutive declaration
/// rows keep the exact same scalar type. Every key retains the original owner.
fn member_word_block(raw: &str, labels: &gx3sim_ir::LabelShapes) -> Option<Arc<[String]>> {
    let member = member_fields(raw);
    let own = member.map_or(raw, |(_, own)| own);
    let (table, row) = own.strip_prefix("_lid/")?.split_once('/')?;
    if member.is_none() && !labels.fb_tables.iter().any(|fb_table| fb_table == table) {
        return None;
    }
    let first: i64 = row.parse().ok()?;
    let shape = labels.declarations.get(own)?;
    if first < 1 || !matches!(shape, (Some(2 | 4), dims) if dims.is_empty()) {
        return None;
    }
    let keys: Vec<_> = (first..=i64::MAX)
        .map(|row| format!("_lid/{table}/{row}"))
        .take_while(|key| labels.declarations.get(key) == Some(shape))
        .map(|key| match member {
            Some((owner, _)) => member_key(owner, &key),
            None => key,
        })
        .collect();
    (!keys.is_empty()).then(|| keys.into())
}

#[derive(Clone, Copy)]
struct WordArray {
    first: i32,
    length: u32,
}

impl WordArray {
    fn from_shape(shape: &gx3sim_ir::LabelShape) -> Option<Self> {
        let (Some(2 | 4), dims) = shape else {
            return None;
        };
        Self::from_dimensions(dims)
    }

    fn real_from_shape(shape: &gx3sim_ir::LabelShape) -> Option<Self> {
        let (Some(6), dims) = shape else {
            return None;
        };
        Self::from_dimensions(dims)
    }

    fn from_dimensions(dims: &[(i64, i64)]) -> Option<Self> {
        let [(first, length)] = dims else {
            return None;
        };
        Some(Self {
            first: i32::try_from(*first).ok()?,
            length: u32::try_from(*length).ok()?,
        })
    }

    fn declared(raw: &str, labels: &gx3sim_ir::LabelShapes) -> Option<Self> {
        let leaf = member_fields(raw).map_or(raw, |(_, leaf)| leaf);
        Self::from_shape(labels.declarations.get(leaf)?)
    }

    fn allocated_member(raw: &str, labels: &gx3sim_ir::LabelShapes) -> Option<Self> {
        let (owner, member) = member_fields(raw)?;
        labels
            .member_locations
            .iter()
            .any(|(i, m, _, _)| i == owner && m == member)
            .then(|| Self::declared(member, labels))?
    }

    fn index(self, offset: u32, code: Code) -> Option<i32> {
        let width = match code {
            Code::Real64 => 4,
            Code::Double | Code::Unsigned32 | Code::Signed32 | Code::Real32 => 2,
            _ => 1,
        };
        let end = offset.checked_add(width)?;
        if end > self.length {
            return None;
        }
        i32::try_from(i64::from(self.first) + i64::from(offset)).ok()
    }
}

/// A label assigned to a device behaves like a device operand of the same type
/// there: a multi-word value occupies consecutive words, low word first. The
/// areas match `gx3sim_ir::valid_scalar_device_alias`.
fn alias_place(key: &str, device: &Device, code: Code, storage: Option<Code>) -> Result<Place> {
    let bit_area = matches!(device.0.as_str(), "X" | "Y" | "M" | "L" | "F" | "V" | "B" | "SB" | "SM");
    let word_area = matches!(device.0.as_str(), "D" | "W" | "R" | "ZR" | "SW" | "SD");
    match (code, storage) {
        (Code::Bool, None) if bit_area => Ok(Place::Bit(device.clone())),
        (Code::Word | Code::Signed16 | Code::Unsigned16, None | Some(Code::Word))
        | (
            Code::Double | Code::Unsigned32 | Code::Signed32,
            Some(Code::Double | Code::Signed32),
        )
        | (Code::Real32, Some(Code::Real32))
        | (Code::Real64, Some(Code::Real64))
        | (Code::Text, None)
            if word_area =>
        {
            Ok(Place::Word(device.clone()))
        }
        _ => Err(format!("type_mismatch: {key} as {}", code.name())),
    }
}

/// Declared storage of a scalar label for its device assignment. LREAL is kept
/// out of `scalar_storage`, whose word-addressing users do not cover it.
fn alias_storage(shape: &gx3sim_ir::LabelShape) -> Option<Code> {
    match (&shape.0, shape.1.as_slice()) {
        (Some(7), []) => Some(Code::Real64),
        _ => scalar_storage(shape),
    }
}

fn assigned_device<'a>(aliases: &'a BTreeMap<String, Device>, id: &str) -> Option<&'a Device> {
    gx3sim_ir::alias::assigned(aliases, id)
}

/// Bounds and element storage of an array that can be assigned to devices.
/// Words and bits have no separate storage: the device cell is the element.
type AliasArray = (Vec<(i64, i64)>, Option<Code>);

fn alias_array(shape: &gx3sim_ir::LabelShape) -> Option<AliasArray> {
    let storage = match shape.0 {
        Some(1 | 2 | 4) => None,
        Some(3) => Some(Code::Double),
        Some(5) => Some(Code::Signed32),
        Some(6) => Some(Code::Real32),
        Some(7) => Some(Code::Real64),
        _ => return None,
    };
    let bounded = |(first, count): &(i64, i64)| i32::try_from(*first).is_ok() && u32::try_from(*count).is_ok();
    (!shape.1.is_empty() && shape.1.iter().all(bounded)).then(|| (shape.1.clone(), storage))
}

/// The declaration of a label or, for a member in any spelling, of the member.
fn declared_id(id: &str) -> &str {
    structure_member(id).unwrap_or(id)
}

/// `locate` gets the declaration of the array, which may be a member of a structure.
fn assigned_element(
    aliases: &BTreeMap<String, Device>,
    key: &str,
    locate: impl FnOnce(&str, &[i32]) -> Option<(u32, Option<Code>)>,
) -> Option<(Device, Option<Code>)> {
    let (base, indexes) = array_fields(key)?;
    let (area, start) = assigned_device(aliases, base)?;
    let base = base.strip_prefix("l{id=").and_then(|id| id.strip_suffix('}')).unwrap_or(base);
    let (offset, storage) = locate(declared_id(base), &constant_array_indexes(indexes)?)?;
    let width = match storage {
        None => 1,
        Some(Code::Real64) => 4,
        Some(_) => 2,
    };
    let device = (area.clone(), start.checked_add(offset.checked_mul(width)?)?);
    Some((device, storage))
}

#[cfg(test)]
#[test]
fn an_element_of_a_multidimensional_array_is_its_device_in_st_and_refused_in_ld() {
    let base = "_lid/10/3";
    let element = |row: i32, col: i32| {
        let index = |n: i32| format!("c{{s=K_1:v={n}:t={n}:si=s}}");
        format!("A{{a=l{{id={base}}}:i=[{}:{}]}}", index(row), index(col))
    };
    for (kind, code, stride) in [(4, "A16s", 1), (5, "A32s", 2)] {
        let shape = (Some(kind), vec![(1, 2), (-1, 3)]);
        let labels: gx3sim_ir::LabelShapes = serde_json::from_value(serde_json::json!({
            "declarations": {base: shape}, "member_locations": [], "member_at": [], "fb_tables": []
        }))
        .unwrap();
        let mut memory = Memory::default();
        memory.label_device_aliases.insert(base.into(), ("D".into(), 1100));
        memory.alias_arrays.insert(base.into(), alias_array(&shape).unwrap());
        // [2, 0] comes after the three elements of the first row and [2, -1].
        memory.write(&Arg::parse(&element(2, 0), code, true).unwrap(), Scalar::Int(-7)).unwrap();
        let device = Arg::parse(&format!("D{}", 1100 + 4 * stride), code, false).unwrap();
        assert_eq!(memory.read(&device), Ok(Scalar::Int(-7)));
        let refused = Arg::for_ld(&element(2, 0), code, false, &labels);
        assert!(refused.unwrap_err().starts_with("unsupported LD label shape"));
    }
    assert!(!has_index_list(
        "A{a=I{b=A{a=l{id=_lid/1/1}:i=[c{s=K_1:v=1:t=1:si=s}]}:m=pl{id=_lid/2/5}}:i=[d{s=Z:a=1:vt=nn}]}"
    ));
}

#[cfg(test)]
#[test]
fn manually_assigned_word_array_and_direct_device_share_storage() {
    let base = "_lid/10/3";
    let mut memory = Memory::default();
    memory.label_device_aliases.insert(base.into(), ("D".into(), 1100));
    memory.declared_word_arrays.insert(base.into(), WordArray { first: -1, length: 2 });
    let element = Arg::parse(&element_key(base, 0), "A16s", true).unwrap();
    let device = Arg::parse("D1101", "A16s", true).unwrap();
    memory.write(&element, Scalar::Int(-12)).unwrap();
    assert_eq!(memory.read(&device).unwrap(), Scalar::Int(-12));
    memory.write(&device, Scalar::Int(34)).unwrap();
    assert_eq!(memory.read(&element).unwrap(), Scalar::Int(34));
}

#[cfg(test)]
#[test]
fn assigned_arrays_of_every_plain_type_share_the_device_cells() {
    let cases = [
        (1, "M", 100, 0, "Abl", 2, "M102", Scalar::Bool(true)),
        (7, "D", 1400, 0, "Ar64", 2, "D1408", Scalar::LongReal(1.0000000000000002)),
        (2, "W", 0x200, 1, "A16u", 3, "W202", Scalar::Int(65000)),
        (4, "ZR", 40, -1, "A16s", 1, "ZR42", Scalar::Int(-7)),
        (5, "D", 1200, 0, "A32s", 2, "D1204", Scalar::Int(-70_001)),
        (6, "D", 1300, 1, "Ar32", 2, "D1302", Scalar::Float(Real32::new(2.5).unwrap())),
    ];
    for (kind, area, start, first, code, index, device, value) in cases {
        let base = "_lid/10/3";
        let mut memory = Memory::default();
        memory.label_device_aliases.insert(base.into(), (area.into(), start));
        memory.alias_arrays.insert(base.into(), alias_array(&(Some(kind), vec![(first, 4)])).unwrap());
        let element = Arg::parse(&element_key(base, index), code, true).unwrap();
        let device = Arg::parse(device, code, true).unwrap();
        memory.write(&element, value.clone()).unwrap();
        assert_eq!(memory.read(&device).unwrap(), value, "{area}");
        let cleared = match value {
            Scalar::Bool(_) => Scalar::Bool(false),
            Scalar::Int(_) => Scalar::Int(0),
            Scalar::LongReal(_) => Scalar::LongReal(0.0),
            _ => Scalar::Float(Real32::new(0.0).unwrap()),
        };
        memory.write(&device, cleared.clone()).unwrap();
        assert_eq!(memory.read(&element).unwrap(), cleared, "{area}");
    }
}

impl Arg {
    /// The word that a pointer leads to.
    #[cfg(test)]
    pub(crate) fn through(pointer: Arg) -> Self {
        Self { place: Place::Indirect(Box::new(pointer), 0), code: Code::Word }
    }

    /// A bit of this word operand.
    pub(crate) fn word_bit(self, bit: u8) -> Self {
        Self { place: Place::WordBit(Box::new(self), bit), code: Code::Bool }
    }

    /// The operand as another saved operand holds it, such as the base of a word bit.
    pub(crate) fn as_base(raw: &str) -> Option<String> {
        // A member of a structure is a base as it is, a member of an FB instance is a label.
        if raw.starts_with("_lid/") || raw.starts_with("I{") && !raw.rsplit_once(":m=").is_some_and(|(_, own)| own.starts_with("pl{")) {
            return Some(format!("l{{id={raw}}}"));
        }
        if raw.contains('{') {
            return Some(raw.into());
        }
        match Self::parse(raw, "A16", false).or_else(|_| Self::parse(raw, "Abl", false)).ok()?.place {
            Place::Word((area, address)) | Place::Bit((area, address)) => {
                Some(format!("d{{s={area}:a={address}:vt=nn}}"))
            }
            _ => None,
        }
    }

    /// The label cell this operand names directly, if any (not an indexed or device access).
    pub(crate) fn label_name(&self) -> Option<&str> {
        match &self.place {
            Place::Label(key) => Some(key.name()),
            _ => None,
        }
    }

    /// The label cell that holds this operand, which may be one of its bits.
    pub(crate) fn stored_label(&self) -> Option<&str> {
        match &self.place {
            Place::WordBit(base, _) => base.stored_label(),
            _ => self.label_name(),
        }
    }

    /// The label with its members and indexes as they are written: `_lid/10/2[1]._lid/20/6[0]`.
    pub(crate) fn written_label(&self) -> Option<String> {
        match &self.place {
            Place::WordBit(base, bit) => base.written_label().map(|name| format!("{name}.{bit:X}")),
            _ => self.label_name().map(written_path),
        }
    }

    pub(crate) fn trace_target(&self) -> Option<String> {
        let device = |area: &str, address: u32| {
            if matches!(area, "X" | "Y" | "B" | "W" | "SB" | "SW" | "DX" | "DY") {
                format!("{area}{address:X}")
            } else {
                format!("{area}{address}")
            }
        };
        match &self.place {
            Place::Word((area, low)) if area == LONG_REGISTERS => Some(device(area, low / 2)),
            Place::Label(label) => Some(label.to_string()),
            Place::MemberWord { member, .. } => Some(member.clone()),
            Place::Word((area, address)) | Place::Bit((area, address)) => {
                Some(device(area, *address))
            }
            Place::WordBit(base, bit) => base.trace_target().map(|name| format!("{name}.{bit:X}")),
            Place::Indexed {
                base: (area, address),
                register,
                long,
                ..
            } => Some(format!(
                "{}{}{register}",
                device(area, *address),
                if *long { LONG_REGISTERS } else { "Z" }
            )),
            Place::Timer(name, _) | Place::TimerCoil(name) => Some(name.clone()),
            _ => None,
        }
    }

    /// Bind a static access only when its single storage cell is known. A mismatch
    /// is still checked when the instruction executes, including gated outputs.
    pub(crate) fn bind_label(
        &mut self,
        doc: &gx3sim_ir::TrialIr,
        initial: &PreparedLabels,
        slots: &mut LabelSlots,
    ) {
        match &mut self.place {
            Place::WordBit(base, _) | Place::Indirect(base, _) => {
                base.bind_label(doc, initial, slots)
            }
            Place::IndexedElement(element) => element.index.bind_label(doc, initial, slots),
            Place::Label(key) => {
                let id = key
                    .strip_prefix("l{id=")
                    .and_then(|v| v.strip_suffix('}'))
                    .unwrap_or(key);
                if let Some((device, storage)) = assigned_element(&doc.label_device_aliases, id, |base, indexes| {
                    let (dims, storage) = alias_array(doc.labels.declarations.get(base)?)?;
                    Some((element_offset(&dims, indexes)?, storage))
                }) {
                    key.binding = Some(Arc::new(LabelBinding::Alias { device, storage }));
                    return;
                }
                if let Some(device) = assigned_device(&doc.label_device_aliases, id) {
                    let storage = doc.labels.declarations.get(declared_id(id))
                        .and_then(alias_storage);
                    key.binding = Some(Arc::new(LabelBinding::Alias {
                        device: device.clone(),
                        storage,
                    }));
                    return;
                }
                if let Some((area, word, bit)) = gx3sim_ir::alias::assigned(&doc.label_bit_aliases, id) {
                    key.binding = Some(Arc::new(LabelBinding::Bit((area.clone(), *word), *bit)));
                    return;
                }
                // This spelling may span two allocated WORD cells if accessed as a DWORD.
                if key.starts_with("A{a=l{id=I{") {
                    return;
                }
                let next = slots.len();
                let slot = *slots.entry(key.to_string()).or_insert(next);
                key.binding = Some(Arc::new(LabelBinding::Scalar {
                    slot,
                    code: self.code,
                    initial: initial.resolve(key, self.code).unwrap_or(Scalar::Int(0)),
                }));
            }
            _ => {}
        }
    }

    pub fn clock_words<const N: usize>(
        raw: &str,
        labels: &gx3sim_ir::LabelShapes,
        target: bool,
    ) -> Result<[Self; N]> {
        Self::block_words(raw, "A16s", target, labels, N as u32)?
            .try_into()
            .map_err(|_| "clock word count".into())
    }

    pub fn block_words(
        raw: &str,
        code: &str,
        target: bool,
        labels: &gx3sim_ir::LabelShapes,
        count: u32,
    ) -> Result<Vec<Self>> {
        let (base, index) = array_element(raw).map_or((raw, None), |(base, i)| (base, Some(i)));
        if let Some(shape) = WordArray::declared(base, labels) {
            let start =
                u32::try_from(i32::from(index.unwrap_or(shape.first)) - i32::from(shape.first))
                    .map_err(|_| "word block out of range")?;
            (0..count)
                .map(|offset| {
                    let index = start
                        .checked_add(offset)
                        .and_then(|offset| shape.index(offset, Code::Signed16))
                        .ok_or("word block out of range")?;
                    Self::parse(&element_key(base, index), code, target)
                })
                .collect()
        } else {
            let block = Self::word_block(raw, code, target, labels)?;
            block.check_member_count(count)?;
            (0..count).map(|offset| block.word_at(offset)).collect()
        }
    }

    pub fn constant_word(raw: &str) -> Result<u32> {
        match Self::parse(raw, "A16", false)?.place {
            Place::Constant(Scalar::Int(value)) => Ok(value as u32),
            _ => Err("count_not_constant".into()),
        }
    }

    /// Single scalar word addressed by the mixed-width BMOV frames.
    pub fn scalar_low_word(
        raw: &str,
        formal: &str,
        target: bool,
        labels: &gx3sim_ir::LabelShapes,
    ) -> Result<Self> {
        let leaf = member_fields(raw).map_or(raw, |(_, leaf)| leaf);
        let declared = labels.declarations.get(leaf).and_then(scalar_storage);
        let storage = match (formal, declared) {
            ("A16", Some(Code::Word)) => Code::Word,
            ("A32", Some(Code::Double | Code::Unsigned32 | Code::Signed32)) => Code::Double,
            _ => return Err(format!("block_unresolved: {raw} as {formal}")),
        };
        let Place::Label(key) = Self::for_ld(raw, formal, target, labels)?.place else {
            return Err(format!("block_unresolved: {raw}"));
        };
        Ok(Memory::scalar_word(key.to_string(), storage, 0, Code::Word))
    }

    pub fn dint_pair(
        raw: &str,
        labels: &gx3sim_ir::LabelShapes,
        signed: bool,
    ) -> Result<Option<Vec<Self>>> {
        let leaf = member_fields(raw).map_or(raw, |(_, leaf)| leaf);
        let Some((Some(code), dims)) = labels.declarations.get(leaf) else {
            return Ok(None);
        };
        if *code != if signed { 5 } else { 3 } {
            return Ok(None);
        }
        let [(first, length)] = dims.as_slice() else {
            return Ok(None);
        };
        if *length < 2 {
            return Ok(None);
        }
        let first = i32::try_from(*first).map_err(|_| "array origin out of range")?;
        let next = first.checked_add(1).ok_or("array index out of range")?;
        Ok(Some(
            [first, next]
                .into_iter()
                .map(|index| Self {
                    place: Place::Label(element_key(raw, index).into()),
                    code: if signed {
                        Code::Signed32
                    } else {
                        Code::Unsigned32
                    },
                })
                .collect(),
        ))
    }

    pub fn address_source(raw: &str, labels: &gx3sim_ir::LabelShapes) -> Result<Address> {
        let (base, index) =
            array_element(raw).map_or((raw, None), |(base, index)| (base, Some(index)));
        if let Some(array) = WordArray::declared(base, labels) {
            let offset = index.map_or(0, |index| i64::from(index) - i64::from(array.first));
            if !(0..i64::from(array.length)).contains(&offset) {
                return Err(format!("address_out_of_range: {raw}"));
            }
            return Ok(Address {
                base: base.into(),
                offset,
            });
        }
        let leaf = member_fields(base).map_or(base, |(_, leaf)| leaf);
        if let Some(array) = labels
            .declarations
            .get(leaf)
            .and_then(WordArray::real_from_shape)
        {
            let offset = index.map_or(0, |index| i64::from(index) - i64::from(array.first));
            if !(0..i64::from(array.length)).contains(&offset) {
                return Err(format!("address_out_of_range: {raw}"));
            }
            return Ok(Address {
                base: base.into(),
                offset: 2 * offset,
            });
        }
        let leaf = member_fields(raw).map_or(raw, |(_, leaf)| leaf);
        if labels
            .declarations
            .get(leaf)
            .and_then(scalar_storage)
            .is_some()
        {
            return Ok(Address {
                base: raw.into(),
                offset: 0,
            });
        }
        let source = Self::parse(raw, "A16", false)?;
        if !matches!(source.place, Place::Word((ref area, _)) if area != "Z")
            || raw.starts_with("d{")
        {
            return Err(format!("address_unresolved: {raw}"));
        }
        Ok(Address {
            base: raw.into(),
            offset: 0,
        })
    }

    /// `Label.S` (contact), `Label.C` (coil) and `Label.N` (current value) of a timer or counter
    /// label. GX Works3 saves them as members of a structure, whose rows are S, C and N. Other paths through such
    /// a label have no cell here, so they are refused instead of being read as 0. Only
    /// the current value of a counter can be written: the other writes have not been compared with GX Works3.
    pub(crate) fn timer_member(
        raw: &str,
        code: &str,
        target: bool,
        labels: &gx3sim_ir::LabelShapes,
    ) -> Result<Option<Self>> {
        if !raw.contains(":m=pl{") {
            return Ok(None);
        }
        let kind = |id: &str| match labels.declarations.get(id) {
            Some((Some(12), _)) => Some(TimedDevice::Timer),
            Some((Some(13), _)) => Some(TimedDevice::Counter),
            Some((Some(14), _)) => Some(TimedDevice::LongCounter),
            Some((Some(15), _)) => Some(TimedDevice::Retentive),
            Some((Some(16), _)) => Some(TimedDevice::LongRetentive),
            Some((Some(17), _)) => Some(TimedDevice::LongTimer),
            _ => None,
        };
        if !label_ids(raw).any(|(table, row)| kind(&format!("_lid/{table}/{row}")).is_some()) {
            return Ok(None);
        }
        let unsupported = || format!("unsupported {}timer or counter member: {raw}", if target { "write to a " } else { "" });
        let (owner, member) = raw
            .strip_prefix("I{b=l{id=")
            .and_then(|path| path.strip_suffix("}}"))
            .and_then(|path| path.rsplit_once("}:m=pl{id="))
            .ok_or_else(unsupported)?;
        let leaf = member_fields(owner).map_or(owner, |(_, leaf)| leaf);
        let kind = kind(leaf)
            .filter(|_| labels.declarations[leaf].1.is_empty())
            .ok_or_else(unsupported)?;
        let code = Code::parse(code)?;
        let row = member.rsplit_once('/').map(|(_, row)| row);
        if target && !(kind.counter() && row == Some("3")) {
            return Err(unsupported());
        }
        match (row, code) {
            (Some("1"), Code::Bool) => {}
            (Some("2"), Code::Bool) => {
                return Ok(Some(Self { place: Place::TimerCoil(owner.into()), code }))
            }
            (Some("3"), Code::Word | Code::Unsigned16 | Code::Signed16) if !kind.long() => {}
            (Some("3"), Code::Double | Code::Unsigned32 | Code::Signed32) if kind.long() => {}
            _ => return Err(unsupported()),
        }
        Ok(Some(Self { place: Place::Timer(owner.into(), kind), code }))
    }

    /// The timer or counter whose coil is written `Label.C`, `TC100` or `CC0`: the label, `T100` or `C0`.
    pub(crate) fn coil_owner(raw: &str, labels: &gx3sim_ir::LabelShapes) -> Result<String> {
        if let Some((area, number)) = timer_device(raw) {
            return match area {
                "TC" | "CC" => Ok(format!("{}{number}", &area[..1])),
                _ => Err(format!("not a coil: {raw}")),
            };
        }
        match Self::timer_member(raw, "Abl", false, labels)? {
            Some(Self { place: Place::TimerCoil(owner), .. }) => Ok(owner),
            _ => Err(format!("not a coil: {raw}")),
        }
    }

    /// An argument of CALL/ECALL. The subroutine may write what it is given, so an element that a ladder only
    /// reads is refused here.
    pub(crate) fn for_call(raw: &str, code: &str, target: bool, labels: &gx3sim_ir::LabelShapes) -> Result<Self> {
        Self::for_ld(raw, code, target || is_instance_element(raw, code, labels), labels)
    }

    pub fn for_ld(
        raw: &str,
        code: &str,
        target: bool,
        labels: &gx3sim_ir::LabelShapes,
    ) -> Result<Self> {
        if let Some(member) = Self::timer_member(raw, code, target, labels)? {
            return Ok(member);
        }
        // `GRID[1, 2]` of LD and FBD has not been compared with GX Works3.
        if has_index_list(raw) {
            return Err(format!("unsupported LD label shape: {raw}"));
        }
        if raw.starts_with("I{b=A{") {
            if let Some(place) = indexed_member_place(raw, labels) {
                return Ok(Self {
                    place,
                    code: Code::parse(code)?,
                });
            }
        }
        if member_array_fields(raw).is_some() {
            let place = member_array_place(raw, labels)
                .ok_or_else(|| format!("unsupported LD label shape: {raw}"))?;
            return Ok(Self {
                place,
                code: Code::parse(code)?,
            });
        }
        if raw.starts_with("A{") {
            if let Some(place) = declared_array_place(raw, code, labels) {
                return Ok(Self {
                    place,
                    code: Code::parse(code)?,
                });
            }
        }
        // A ladder reads `Inst.List[1]` from the cell that the body of the FB writes, as ST does.
        if !target && is_instance_element(raw, code, labels) {
            return Self::parse(raw, code, false);
        }
        // `ITEM.ARR[2]`, `STORE[1].TRACK[2].ID` or a write to `Inst.List[1]` in LD and FBD has not been compared with
        // GX Works3.
        if is_member_element(raw) || has_inner_element(raw) || raw.starts_with("A{a=I{") {
            return Err(format!("unsupported LD label shape: {raw}"));
        }
        if code == "Ar64" {
            let label = raw
                .strip_prefix("l{id=")
                .and_then(|s| s.strip_suffix('}'))
                .unwrap_or(raw);
            let label = member_fields(label).map_or(label, |(_, leaf)| leaf);
            if labels
                .declarations
                .get(label)
                .is_some_and(|(ty, dims)| !dims.is_empty() || matches!(ty, Some(12 | 13)))
            {
                return Err(format!("unsupported scalar LREAL label: {raw}"));
            }
            return Self::parse(raw, code, target);
        }
        if let Some(index) = function_slot(raw) {
            return Ok(Self {
                place: Place::Formal(index, None),
                code: Code::parse(code)?,
            });
        }
        let mut timed = [
            ("T", TimedDevice::Timer),
            ("C", TimedDevice::Counter),
            ("ST", TimedDevice::Retentive),
            ("LT", TimedDevice::LongTimer),
            ("LST", TimedDevice::LongRetentive),
            ("LC", TimedDevice::LongCounter),
        ]
        .into_iter()
        .find_map(|(prefix, kind)| {
            raw.strip_prefix(prefix)
                .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                .map(|_| kind)
        });
        let leaf = member_fields(raw).map_or(raw, |(_, leaf)| leaf);
        if let Some((declaration, dimensions)) = labels.declarations.get(leaf) {
            if !dimensions.is_empty() && leaf == raw {
                return Err(format!("unsupported LD label shape: {raw}"));
            }
            timed = match (declaration, dimensions.as_slice()) {
                (Some(12), []) => Some(TimedDevice::Timer),
                (Some(13), []) => Some(TimedDevice::Counter),
                (Some(15), []) => Some(TimedDevice::Retentive),
                (Some(17), []) => Some(TimedDevice::LongTimer),
                (Some(16), []) => Some(TimedDevice::LongRetentive),
                (Some(14), []) => Some(TimedDevice::LongCounter),
                _ => timed,
            };
        }
        if let Some(kind) = timed {
            let code = Code::parse(code)?;
            if matches!(code, Code::Real32 | Code::Real64) {
                return Err(format!("timer_read: {raw} as {code:?}"));
            }
            return Ok(Self {
                place: Place::Timer(unpad_counter(raw).unwrap_or_else(|| raw.into()), kind),
                code,
            });
        }
        if let Some(shape) = WordArray::allocated_member(raw, labels) {
            return Self::parse(&element_key(raw, shape.first), code, target);
        }
        if leaf != raw && matches!(code, "A16" | "A16s" | "A16u") {
            if let Some(shape) = WordArray::declared(raw, labels) {
                return Self::parse(&element_key(raw, shape.first), code, target);
            }
        }
        Self::parse(raw, code, target)
    }

    pub fn parse(raw: &str, type_code: &str, target: bool) -> Result<Self> {
        let code = Code::parse(type_code)?;
        let invalid = || format!("unsupported operand: {raw} as {type_code}");
        if let Some((area, number)) = timer_device(raw) {
            // A write of anything but CN has not been compared with GX Works3.
            let word = matches!(code, Code::Word | Code::Unsigned16 | Code::Signed16);
            let kind = if area.starts_with('T') { TimedDevice::Timer } else { TimedDevice::Counter };
            if target && area != "CN" || !(area.ends_with('S') && code == Code::Bool || area.ends_with('N') && word) {
                return Err(invalid());
            }
            return Ok(Self { place: Place::Timer(format!("{}{number}", &area[..1]), kind), code });
        }
        let label = raw.strip_prefix("_lid/").or_else(|| {
            raw.strip_prefix("l{id=_lid/")
                .and_then(|s| s.strip_suffix('}'))
        });
        if code == Code::Text && label.is_none() && member_fields(raw).is_none() && constant_element(raw).is_none() {
            return Err(invalid());
        }
        let direct_word = || {
            raw.starts_with("d{")
                || AREAS.iter().any(|area| {
                    word_area(area)
                        && raw.strip_prefix(area).is_some_and(|address| {
                            !address.is_empty() && address.bytes().all(|b| b.is_ascii_hexdigit())
                        })
                })
        };
        if code == Code::Real64 && !target {
            if let Some(value) = crate::real::long_constant(raw) {
                return Ok(Self { place: Place::Constant(Scalar::LongReal(value?)), code });
            }
        }
        if code == Code::Real64
            && label.is_none()
            && member_fields(raw).is_none()
            && !direct_word()
            && constant_element(raw).is_none()
            && !is_member_element(raw)
        {
            return Err(invalid());
        }
        let place = if let Some(buffer) = BufferRef::parse(raw)? {
            buffer.check_type(code == Code::Bool)?;
            Place::Buffer(buffer)
        } else if raw.starts_with("I{") {
            structure_member(raw).ok_or_else(invalid)?;
            Place::Label(member_name(raw).as_ref().into())
        } else if is_member_element(raw) {
            // STORE[1].ARR[2] or ITEM.ARR[2]: one label cell, as STORE[1].ID.
            Place::Label(member_name(raw).as_ref().into())
        } else if raw.starts_with("A{") {
            // Outside its FB, `Inst.List[1]` has the member itself as the base.
            let raw = member_name(raw);
            let (base, _) = constant_element(&raw).ok_or_else(invalid)?;
            if !base.starts_with("_lid/") && member_fields(base).is_none() {
                return Err(invalid());
            }
            Self::parse(base, type_code, target)?;
            Place::Label(raw.as_ref().into())
        } else if raw.starts_with("M{") {
            let node = node_fields(raw, "M")
                .filter(|fields| fields.len() == 2)
                .ok_or_else(invalid)?;
            let base = node.get("b").ok_or_else(invalid)?;
            let modifier = node.get("m").ok_or_else(invalid)?;
            if let Some(index) = node_fields(modifier, "d") {
                if !base.starts_with("d{")
                    || index.len() != 3
                    || !matches!(index.get("s"), Some(&"Zs" | &"LZs"))
                    || index.get("vt") != Some(&"nn")
                {
                    return Err(invalid());
                }
                let register = index
                    .get("a")
                    .filter(|a| a.bytes().all(|b| b.is_ascii_digit()))
                    .and_then(|a| a.parse().ok())
                    .ok_or_else(invalid)?;
                let base = Self::parse(base, type_code, false)?;
                let (base, word) = match base.place {
                    Place::Word(base) => (base, true),
                    Place::Bit(base) => (base, false),
                    _ => return Err(invalid()),
                };
                return Ok(Self {
                    place: Place::Indexed {
                        base,
                        register,
                        word,
                        long: index.get("s") == Some(&"LZs"),
                    },
                    code,
                });
            }
            let modifier = node_fields(modifier, "c")
                .filter(|fields| fields.len() == 2)
                .ok_or_else(invalid)?;
            let number = modifier
                .get("v")
                .filter(|value| value.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|value| value.parse::<u8>().ok())
                .ok_or_else(invalid)?;
            match (modifier.get("s"), code) {
                (Some(&"Dots"), Code::Bool) => {
                    let direct = base.starts_with("d{");
                    let indexed = node_fields(base, "M").is_some_and(|fields| {
                        fields.get("m").is_some_and(|value| {
                            value.starts_with("d{s=Zs:")
                                || value.starts_with("d{s=LZs:")
                                || *value == "c{s=Ats:v=0}"
                        })
                    });
                    let label = base.starts_with("A{")
                        || base.starts_with("I{")
                        || base.starts_with("l{id=");
                    if !direct && !indexed && !label {
                        return Err(invalid());
                    }
                    if number > if label { 31 } else { 15 } {
                        return Err(invalid());
                    }
                    let raw_word = base
                        .strip_prefix("l{id=")
                        .and_then(|id| id.strip_suffix('}'))
                        .unwrap_or(base);
                    let word = Self::parse(raw_word, "A16", target)?;
                    if !matches!(
                        word.place,
                        Place::Word(_)
                            | Place::Indexed { word: true, .. }
                            | Place::Indirect(..)
                            | Place::Label(_)
                    ) {
                        return Err(invalid());
                    }
                    Place::WordBit(Box::new(word), number)
                }
                (Some(&"Ats"), code) if number == 0 && code != Code::Bool => {
                    let pointer = Self::parse(base, "A32", false)?;
                    if !matches!(&pointer.place, Place::Indexed { base: (area, _), word: true, .. } | Place::Word((area, _))
                        if area != "Z")
                    {
                        return Err(invalid());
                    }
                    Place::Indirect(Box::new(pointer), 0)
                }
                (Some(&"Ks"), code)
                    if !matches!(code, Code::Bool | Code::Real32)
                        && (1..=if code.double() { 8 } else { 4 }).contains(&number) =>
                {
                    if !base.starts_with("d{") {
                        return Err(invalid());
                    }
                    let Place::Bit(key) = Self::parse(base, "Abl", target)?.place else {
                        return Err(invalid());
                    };
                    let last = key
                        .1
                        .checked_add(u32::from(number) * 4 - 1)
                        .ok_or_else(invalid)?;
                    if target {
                        check_writable_bit_range(&key.0, key.1..=last)?;
                    }
                    Place::Digits(key, number * 4)
                }
                _ => return Err(invalid()),
            }
        } else if let Some(text) = label {
            let (table, row) = text.split_once('/').ok_or_else(invalid)?;
            let number = row.strip_prefix('-').unwrap_or(row);
            if table.is_empty()
                || number.is_empty()
                || !table
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                || !number.bytes().all(|b| b.is_ascii_digit())
            {
                return Err(invalid());
            }
            Place::Label(raw.into())
        } else if let Some(body) = raw.strip_prefix("c{").and_then(|s| s.strip_suffix('}')) {
            let fields = fields(body).ok_or_else(invalid)?;
            if code == Code::Real32 {
                if target {
                    return Err(invalid());
                }
                let value = Real32::from_constant(
                    fields.get("s").ok_or_else(invalid)?,
                    fields.get("v").ok_or_else(invalid)?,
                )?;
                return Ok(Self {
                    place: Place::Constant(Scalar::Float(value)),
                    code,
                });
            }
            let width = match fields.get("s") {
                Some(&"K_1" | &"H_1") => 16,
                Some(&"K_2" | &"H_2") => 32,
                _ => return Err(invalid()),
            };
            let n = fields
                .get("v")
                .and_then(|v| v.parse::<i64>().ok())
                .ok_or_else(invalid)?;
            if target
                || code == Code::Bool
                || (width == 32) != code.double()
                || n < -(1i64 << (width - 1))
                || n >= 1i64 << width
            {
                return Err(invalid());
            }
            Place::Constant(code.normalize(Scalar::Int(n))?)
        } else if let Some(register) = long_register_number(raw) {
            if !matches!(code, Code::Double | Code::Unsigned32 | Code::Signed32) {
                return Err(invalid());
            }
            let low = long_register(register).ok_or_else(invalid)?;
            Place::Word((LONG_REGISTERS.to_owned(), low))
        } else {
            let (area, address) =
                if let Some(body) = raw.strip_prefix("d{").and_then(|s| s.strip_suffix('}')) {
                    let f = fields(body).ok_or_else(invalid)?;
                    if !f.keys().all(|key| matches!(*key, "s" | "a" | "t" | "vt"))
                        || !(matches!(f.get("vt"), Some(&"nn" | &"d" | &"u" | &"ud" | &"r"))
                            || (code == Code::Real64 && f.get("vt") == Some(&"lr")))
                    {
                        return Err(invalid());
                    }
                    let area = *f.get("s").ok_or_else(invalid)?;
                    if !AREAS.contains(&area) {
                        return Err(invalid());
                    }
                    (
                        area,
                        f.get("a")
                            .filter(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()))
                            .and_then(|s| s.parse::<u32>().ok())
                            .ok_or_else(invalid)?,
                    )
                } else {
                    let area = *AREAS
                        .iter()
                        .find(|&&a| raw.starts_with(a))
                        .ok_or_else(invalid)?;
                    let base = if matches!(area, "DY" | "X" | "Y" | "B" | "W" | "SB" | "SW") {
                        16
                    } else {
                        10
                    };
                    let address = &raw[area.len()..];
                    if address.is_empty()
                        || !address.bytes().all(|c| {
                            c.is_ascii_digit() || (base == 16 && (b'A'..=b'F').contains(&c))
                        })
                    {
                        return Err(invalid());
                    }
                    (
                        area,
                        u32::from_str_radix(address, base).map_err(|_| invalid())?,
                    )
                };
            let word = word_area(area);
            if word == (code == Code::Bool)
                || (code.double() && address == u32::MAX)
                || (code == Code::Real64 && address.checked_add(3).is_none())
            {
                return Err(invalid());
            }
            if target && system_relay(area, address).is_some() {
                return Err(format!("special_relay_write: {raw}"));
            }
            let key = (area.to_owned(), address);
            if word {
                Place::Word(key)
            } else {
                Place::Bit(key)
            }
        };
        Ok(Self { place, code })
    }

    pub fn rotation_width(&self, full: u32) -> u32 {
        match self.place {
            Place::Digits(_, width) => u32::from(width),
            _ => full,
        }
    }

    pub fn shift_width(&self) -> i64 {
        match &self.place {
            Place::Digits(_, width) => i64::from(*width),
            _ => 16,
        }
    }

    pub fn annunciator(&self) -> bool {
        matches!(&self.place, Place::Bit((area, _)) if area == "F")
    }

    pub fn timer(&self) -> Option<(&str, TimedDevice)> {
        match &self.place {
            Place::Timer(raw, kind) => Some((raw, *kind)),
            _ => None,
        }
    }

    pub fn check_member_count(&self, count: u32) -> Result<()> {
        if let Place::MemberWordBlock(keys) = &self.place {
            if count == 0 || count as usize > keys.len() {
                return Err(format!("block_unresolved: {}", keys[0]));
            }
        }
        Ok(())
    }

    pub fn is_digit_group(&self) -> bool {
        matches!(self.place, Place::Digits(..))
    }

    /// BLKMOVB can span successive BOOL rows of one FB instance, or the bits
    /// of one declared word/double word. Stop at the same declaration boundary
    /// as the Python bit-block resolver, before touching any destination.
    pub fn declared_bit_cells(&self, labels: &gx3sim_ir::LabelShapes) -> Result<Option<Vec<Self>>> {
        let cells = match &self.place {
            Place::Label(key) => {
                let member = member_fields(key);
                let own = member.map_or(&**key, |(_, leaf)| leaf);
                let (table, first) = own
                    .strip_prefix("_lid/")
                    .and_then(|s| s.split_once('/'))
                    .ok_or("bit_block_unresolved")?;
                let first = first.parse::<i64>().map_err(|_| "bit_block_unresolved")?;
                if !labels.fb_tables.iter().any(|fb| fb == table) {
                    return Err(format!("bit_block_unresolved: {key}"));
                }
                (first..=i64::MAX).map(|row|format!("_lid/{table}/{row}"))
                    .take_while(|leaf|matches!(labels.declarations.get(leaf),Some((Some(1),dims)) if dims.is_empty()))
                    .map(|leaf|Self{place:Place::Label(match member{Some((owner,_))=>member_key(owner,&leaf),None=>leaf}.into()),code:Code::Bool}).collect()
            }
            Place::WordBit(word, first) => {
                let Place::Label(key) = &word.place else {
                    return Err("bit_block_unresolved".into());
                };
                let own = member_fields(key).map_or(&**key, |(_, leaf)| leaf);
                let bits = match labels.declarations.get(own) {
                    Some((Some(2 | 4), dims)) if dims.is_empty() => 16,
                    Some((Some(3 | 5), dims)) if dims.is_empty() => 32,
                    _ => return Err(format!("bit_block_unresolved: {key}")),
                };
                (*first..bits)
                    .map(|i| Self {
                        place: Place::WordBit(word.clone(), i),
                        code: Code::Bool,
                    })
                    .collect()
            }
            _ => return Ok(None),
        };
        Ok(Some(cells))
    }

    pub fn bit_span_at(&self, offset: u32) -> Result<Self> {
        match &self.place {
            Place::Bit((area, first)) if matches!(area.as_str(), "M" | "L") => {
                let address = first.checked_add(offset).ok_or("bit_block_unresolved")?;
                Ok(Self {
                    place: Place::Bit((area.clone(), address)),
                    code: Code::Bool,
                })
            }
            _ => Err("bit_block_unresolved: expected a decimal bit device".into()),
        }
    }

    pub fn word_at(&self, offset: u32) -> Result<Self> {
        if let Place::Timer(name, TimedDevice::Counter) = &self.place {
            let digits = name
                .strip_prefix('C')
                .ok_or("unsupported word block: expected a numbered counter")?;
            let first = digits
                .parse::<u32>()
                .map_err(|_| "unsupported word block: expected a numbered counter")?;
            if !matches!(self.code, Code::Word | Code::Unsigned16 | Code::Signed16) {
                return Err(
                    "unsupported word block: expected a 16-bit counter current value".into(),
                );
            }
            let number = first.checked_add(offset).ok_or("word address overflow")?;
            return Ok(Self {
                place: Place::Timer(format!("C{number}"), TimedDevice::Counter),
                code: self.code,
            });
        }
        if let Place::Buffer(buffer) = &self.place {
            return Ok(Self {
                place: Place::Buffer(buffer.word_at(offset)?),
                code: self.code,
            });
        }
        if let Place::MemberWordBlock(keys) = &self.place {
            let key = keys
                .get(offset as usize)
                .ok_or_else(|| format!("block_unresolved: {} at word {offset}", keys[0]))?;
            return Ok(Self {
                place: Place::Label(key.clone().into()),
                code: self.code,
            });
        }
        if let Place::Indirect(pointer, first) = &self.place {
            let offset = first.checked_add(offset).ok_or("word address overflow")?;
            return Ok(Self {
                place: Place::Indirect(pointer.clone(), offset),
                code: self.code,
            });
        }
        if let Place::Digits((area, number), 16) = &self.place {
            let first = offset
                .checked_mul(16)
                .and_then(|n| number.checked_add(n))
                .filter(|n| n.checked_add(15).is_some())
                .ok_or("digit group out of range")?;
            return Ok(Self {
                place: Place::Digits((area.clone(), first), 16),
                code: self.code,
            });
        }
        if let Place::Indexed {
            base: (area, number),
            register,
            word: true,
            long,
        } = &self.place
        {
            let address = number.checked_add(offset).ok_or("word address overflow")?;
            return Ok(Self {
                place: Place::Indexed {
                    base: (area.clone(), address),
                    register: *register,
                    word: true,
                    long: *long,
                },
                code: self.code,
            });
        }
        if let Place::ArrayWordBlock {
            label,
            first,
            length,
        } = &self.place
        {
            let index = i64::from(*first) + i64::from(offset);
            if offset >= *length || index > i64::from(i32::MAX) {
                return Err(format!("block_unresolved: {label} at word {offset}"));
            }
            let operand = element_key(label, index as i32);
            return Ok(Self {
                place: Place::Label(operand.into()),
                code: self.code,
            });
        }
        if let Place::Formal(index, base) = self.place {
            let offset = base
                .unwrap_or(0)
                .checked_add(offset)
                .ok_or("word address overflow")?;
            return Ok(Self {
                place: Place::Formal(index, Some(offset)),
                code: self.code,
            });
        }
        let Place::Word((area, number)) = &self.place else {
            return Err("unsupported word block: expected a CPU word device".into());
        };
        let address = number.checked_add(offset).ok_or("word address overflow")?;
        Ok(Self {
            place: Place::Word((area.clone(), address)),
            code: self.code,
        })
    }

    pub fn dword_array_block(
        raw: &str,
        code: Code,
        labels: &gx3sim_ir::LabelShapes,
    ) -> Result<Option<Self>> {
        let (label, element) = array_element(raw).map_or((raw, None), |(key, n)| (key, Some(n)));
        if !scalar_label_id(label) {
            return Ok(None);
        }
        let Some((Some(3 | 5), dims)) = labels.declarations.get(label) else {
            return Err(format!("block_unresolved: {raw}"));
        };
        let shape =
            WordArray::from_dimensions(dims).ok_or_else(|| format!("block_unresolved: {raw}"))?;
        let first = element.unwrap_or(shape.first);
        let offset = u32::try_from(i64::from(first) - i64::from(shape.first))
            .ok()
            .filter(|n| *n < shape.length)
            .ok_or_else(|| format!("block_unresolved: {raw}"))?;
        Ok(Some(Self {
            place: Place::ArrayWordBlock {
                label: label.into(),
                first,
                length: shape.length - offset,
            },
            code,
        }))
    }

    pub fn word_block(
        raw: &str,
        type_code: &str,
        target: bool,
        labels: &gx3sim_ir::LabelShapes,
    ) -> Result<Self> {
        if type_code == "Ar64" {
            return Err(format!("unsupported word block: {raw} as Ar64"));
        }
        let (label, element) =
            array_element(raw).map_or((raw, None), |(label, i)| (label, Some(i)));
        if let Some(shape) = WordArray::declared(label, labels) {
            let first = element.unwrap_or(shape.first);
            let offset = u32::try_from(i64::from(first) - i64::from(shape.first))
                .ok()
                .filter(|offset| *offset < shape.length)
                .ok_or_else(|| format!("block_unresolved: {raw}"))?;
            return Ok(Self {
                place: Place::ArrayWordBlock {
                    label: label.into(),
                    first,
                    length: shape.length - offset,
                },
                code: Code::parse(type_code)?,
            });
        }
        if let Some(keys) = member_word_block(raw, labels) {
            return Ok(Self {
                place: Place::MemberWordBlock(keys),
                code: Code::parse(type_code)?,
            });
        }
        let base = Self::for_ld(raw, type_code, target, labels)?;
        if !matches!(base.place, Place::IndexedElement(_)) {
            base.word_at(0)?;
        }
        Ok(base)
    }

    pub(crate) fn resolve_word_block(
        &self,
        memory: &Memory,
        count: u16,
    ) -> Result<std::borrow::Cow<'_, Self>> {
        if let Place::IndexedElement(element) = &self.place {
            if count != 0 && element.member.is_some() {
                return Err(format!("block_unresolved: {} member block", element.label));
            }
            if count != 0 {
                let first = element.current_index(memory)?;
                let remaining = element.count - (i64::from(first) - element.first);
                if i64::from(count) > remaining {
                    return Err(format!("block_unresolved: {} from {first}", element.label));
                }
                return Ok(std::borrow::Cow::Owned(Self {
                    place: Place::ArrayWordBlock {
                        label: element.label.clone(),
                        first,
                        length: u32::from(count),
                    },
                    code: self.code,
                }));
            }
        }
        Ok(std::borrow::Cow::Borrowed(self))
    }
}

fn fields(text: &str) -> Option<BTreeMap<&str, &str>> {
    let mut result = BTreeMap::new();
    for field in text.split(':') {
        let (key, value) = field.split_once('=')?;
        if result.insert(key, value).is_some() {
            return None;
        }
    }
    Some(result)
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) enum LabelValue {
    Bytes(Vec<u8>),
    Scalar(Scalar),
    Address(#[serde(with = "crate::checkpoint::addresses")] AddressRef),
    Unknown(UnwrittenValue),
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct UnwrittenValue {
    #[serde(with = "crate::checkpoint::sources")]
    source: Arc<str>,
    mask: u64,
    bits: u64,
}

impl UnwrittenValue {
    pub(crate) fn partial(source: String, mask: u64, bits: u64) -> Self {
        Self {
            source: source.into(),
            mask,
            bits,
        }
    }

    pub(crate) fn whole(source: impl Into<Arc<str>>) -> Self {
        Self {
            source: source.into(),
            mask: 0,
            bits: 0,
        }
    }
}

/// The first bytes in the memory of a STRING, those behind its text too. `None` is a byte that the trial does not
/// know. STRING_TO_DINT reads the most of them, 11.
pub(crate) type TextHead = [Option<u8>; 12];

/// The bytes that a text takes in the memory. NUL takes a word of its own after an even number of bytes.
fn closed_length(size: usize) -> usize {
    (size / 2 + 1) * 2
}

/// A text with its NUL, and `rest` in each byte behind them.
pub(crate) fn text_head(text: &[u8], rest: Option<u8>) -> TextHead {
    std::array::from_fn(|at| match text.get(at) {
        Some(byte) => Some(*byte),
        None if at < closed_length(text.len()) => Some(0),
        None => rest,
    })
}

/// The words of a STRING label that is assigned to a device, or the value of one that is not and what its memory
/// starts with.
#[derive(Debug, PartialEq)]
pub(crate) enum TextStorage {
    Words(Vec<TransferValue>),
    Label(LabelValue, TextHead),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum TransferValue {
    Scalar(Scalar),
    Address(AddressRef),
    Unknown(UnwrittenValue),
}

impl TransferValue {
    pub fn scalar(&self) -> Result<Scalar> {
        match self {
            Self::Scalar(v) => Ok(*v),
            Self::Address(_) => Err("type_mismatch: address used as number".into()),
            Self::Unknown(v) => Err(format!("indeterminate_value_used: {}", v.source)),
        }
    }
}

impl LabelValue {
    fn scalar(&self) -> Result<Scalar> {
        match self {
            Self::Scalar(value) => Ok(*value),
            Self::Bytes(_) => Err("type_mismatch: STRING used as number".into()),
            Self::Address(_) => Err("type_mismatch: address used as number".into()),
            Self::Unknown(v) => Err(format!("indeterminate_value_used: {}", v.source)),
        }
    }
}

#[derive(Eq, Ord, PartialEq, PartialOrd)]
enum StorageKey {
    Word(Device),
    Label(LabelRef),
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct LibraryDelay {
    pub start: f64,
    pub setting: f64,
    /// Earlier versions stopped the time while EN was off. The field only keeps the layout of saved states.
    pub paused_at: Option<f64>,
}

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Memory {
    words: DeviceBank<WordCell>,
    has_stored_address: bool,
    pub database: Option<Box<crate::ld::database::Runtime>>,
    pub sort_runtime: crate::ld::sort::Runtime,
    bits: DeviceBank<BitCell>,
    labels: LabelBank,
    /// What the memory of a STRING label without a device holds, where the bytes behind its text are not all 0. They
    /// are at the end of a checkpoint.
    #[serde(skip)]
    text_heads: BTreeMap<String, TextHead>,
    #[serde(skip)]
    pub(crate) label_device_aliases: BTreeMap<String, Device>,
    /// The declared bytes of the assigned labels of STRING.
    #[serde(skip)]
    pub(crate) assigned_string_sizes: BTreeMap<String, u32>,
    /// The declared bytes of the labels of STRING that end before the last byte of a `TextHead`.
    #[serde(skip)]
    pub(crate) short_strings: BTreeMap<String, u32>,
    /// The IR of an earlier version does not have `short_strings`.
    #[serde(skip)]
    pub(crate) string_sizes_unknown: bool,
    #[serde(skip)]
    pub(crate) label_bit_aliases: BTreeMap<String, (Device, u8)>,
    #[serde(skip)]
    declared_word_arrays: BTreeMap<String, WordArray>,
    #[serde(skip)]
    declared_real_arrays: BTreeMap<String, WordArray>,
    /// Arrays of bits and of multi-word values, for device assignments.
    #[serde(skip)]
    alias_arrays: BTreeMap<String, AliasArray>,
    #[serde(skip)]
    allocated_word_arrays: BTreeMap<String, WordArray>,
    #[serde(skip)]
    scalar_storage: BTreeMap<String, Code>,
    #[serde(skip)]
    long_real_scalars: BTreeSet<String>,
    #[serde(skip)]
    member_locations: BTreeMap<String, (i64, i64)>,
    #[serde(skip)]
    member_at: BTreeMap<(String, i64, i64), String>,
    #[serde(skip)]
    pub initial_labels: PreparedLabels,
    timers: BTreeMap<String, Timer>,
    annunciator_overflow: BTreeSet<u32>,
    pub stop_requested: bool,
    pub last_phase: Option<Arg>,
    pub timer_units_ms: Option<(f64, f64)>,
    pub long_timer_unit_ms: Option<f64>,
    pub sfc: crate::ld::sfc::State,
    #[serde(with = "crate::checkpoint::module_io")]
    pub(crate) module_io: Option<gx3sim_ir::module_io::Image>,
    pub library_delays: BTreeMap<String, LibraryDelay>,
    pub(crate) qdr: Option<(String, u32)>,
    pub(crate) watchdog_elapsed_ms: u64,
    pub(crate) standalone_pid: crate::ld::standalone_pid::Used,
    #[serde(skip)]
    pub(crate) redundancy: Option<crate::ld::redundancy::Endpoint>,
    // Banks in use are at the end of a checkpoint.
    #[serde(with = "crate::ld::cpu_pid::unused_banks")]
    pub(crate) cpu_pid: [crate::ld::cpu_pid::Bank; 2],
    pub now_ms: f64,
    /// When the scan before this one started.
    #[serde(skip)]
    pub(crate) previous_scan_ms: f64,
    pub(crate) hour_meter: BTreeMap<usize, (Option<f64>, f64)>,
    pub(crate) pulse_io: crate::ld::pulse_io::Runtime,
    pub(crate) sequence_clock: crate::ld::sequence_clock::Runtime,
    pub(crate) service: Option<Box<crate::ld::service::ServiceImage>>,
    pub(crate) ld_random_seed: Option<u32>,
    pub clock: Option<CpuClock>,
    pub units: UnitBuffers,
    #[serde(skip)]
    pub(crate) socket_calls: Vec<crate::ethernet_socket::Call>,
    #[serde(skip)]
    pub(crate) r08en_address_layout: bool,
    #[serde(skip)]
    fb_device_references: BTreeMap<String, (String, u32, u32)>,
    pub skip_operation_errors: bool,
    #[serde(skip)]
    pub(crate) skip_zero_only: bool,
    #[serde(skip)]
    pub(crate) operation_warnings: crate::OperationWarnings,
    #[serde(skip)]
    pub frame: Frame,
    pub interrupts_enabled: bool,
    pub control: crate::ld::control::Control,
    pub scan_number: usize,
    // False until the first scan starts. A checkpoint restores this from its committed END.
    #[serde(skip)]
    pub(crate) first_run_scan: bool,
    pub scj: BTreeMap<usize, (usize, bool, bool)>,
    pub send_attempts: usize,
    #[serde(skip)]
    functions: FunctionMemory,
}

#[derive(Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
struct Timer {
    /// When the coil of a timer last ran. A counter has no time.
    last_ms: Option<f64>,
    elapsed_ms: f64,
    current: u32,
    contact: bool,
    preset: bool,
    setting_unknown: bool,
    counter_on: bool,
}

impl Memory {
    /// Whether the label cell has been written.
    pub(crate) fn has_label(&self, name: &str) -> bool {
        self.labels.contains_key(name)
    }

    pub(crate) fn checkpoint_ready(&self) -> bool {
        self.redundancy.is_none() && self.frame.is_empty() && self.functions.is_idle()
    }

    pub(crate) fn install_label_slots(&mut self, slots: LabelSlots) {
        self.labels.install(slots);
    }

    pub(crate) fn restore_counter_aliases(&mut self) -> Result<()> {
        // Pre-normalization checkpoints may have either spelling, or both.
        for (key, value) in std::mem::take(&mut self.timers) {
            let name = unpad_counter(&key).unwrap_or(key);
            if let Some(previous) = self.timers.get(&name) {
                if previous != &value {
                    return Err(format!("conflicting saved states for counter {name}"));
                }
            } else {
                self.timers.insert(name, value);
            }
        }
        Ok(())
    }

    /// An earlier version kept an assigned STRING apart from its devices, where this one does not look.
    pub(crate) fn check_assigned_strings(&self, initial: &Self) -> Result<()> {
        if initial.assigned_string_sizes.is_empty() {
            return Ok(());
        }
        let apart = |key: &str| gx3sim_ir::alias::assigned(&initial.assigned_string_sizes, key).is_some();
        match self.labels.ordered().find(|(key, _)| apart(key)) {
            Some((key, _)) => Err(format!("checkpoint of an earlier version: the assigned STRING {key} is not in its devices")),
            None => Ok(()),
        }
    }

    pub(crate) fn restore_layout(&mut self, initial: Self) {
        self.assigned_string_sizes = initial.assigned_string_sizes;
        self.short_strings = initial.short_strings;
        self.string_sizes_unknown = initial.string_sizes_unknown;
        self.skip_zero_only = initial.skip_zero_only;
        self.install_label_slots(initial.labels.into_slots());
        self.label_device_aliases = initial.label_device_aliases;
        self.label_bit_aliases = initial.label_bit_aliases;
        self.declared_word_arrays = initial.declared_word_arrays;
        self.declared_real_arrays = initial.declared_real_arrays;
        self.alias_arrays = initial.alias_arrays;
        self.allocated_word_arrays = initial.allocated_word_arrays;
        self.scalar_storage = initial.scalar_storage;
        self.long_real_scalars = initial.long_real_scalars;
        self.member_locations = initial.member_locations;
        self.member_at = initial.member_at;
        self.initial_labels = initial.initial_labels;
        // A state saved by an earlier version has no file register setting. One that is saved stays as it was.
        if self.qdr.is_none() {
            self.qdr = initial.qdr;
        }
    }

    /// The number of the block that R names now.
    pub(crate) fn file_register_block(&self) -> u32 {
        self.words.locate("R", 0).map_or(0, |(_, start)| start / bank::BLOCK_WORDS)
    }

    /// RSET. The CPU stops with 3405H on a block outside the file of the CPU parameters.
    pub(crate) fn select_file_register_block(&mut self, block: i64) -> Result<()> {
        self.check_file_register_block(block)?;
        if block as u32 != self.file_register_block() {
            self.words.select_block(block as u32);
            self.words.insert("SD", FILE_REGISTER_BLOCK, (block as u16).into());
        }
        Ok(())
    }

    /// Go on in the block of a checkpoint. SD312 only shows the block, so a value written there stays.
    pub(crate) fn restore_file_register_block(&mut self, block: u32) -> Result<()> {
        self.check_file_register_block(block.into())?;
        self.words.select_block(block);
        Ok(())
    }

    fn check_file_register_block(&self, block: i64) -> Result<()> {
        if block != 0 {
            let words = self
                .qdr
                .as_ref()
                .map(|(_, words)| i64::from(*words))
                .filter(|words| *words > 0)
                .ok_or("file_register_configuration_unresolved")?;
            if block < 0 || block * i64::from(bank::BLOCK_WORDS) >= words {
                return Err(format!("file_register_block_range: {block}"));
            }
        }
        Ok(())
    }

    /// The cell of a word device, where R is the ZR of the selected block. The CPU stops with 2820H on a word outside
    /// that block or outside the file: R does not continue into the next block.
    pub(crate) fn device_cell<'a>(&self, area: &'a str, address: u32, words: u32) -> Result<(&'a str, u32)> {
        if !matches!(area, "R" | "ZR") {
            return Ok((area, address));
        }
        let last = address.checked_add(words.saturating_sub(1));
        let cell = last.and_then(|last| self.words.locate(area, last)).filter(|(_, last)| {
            self.qdr.as_ref().is_none_or(|(_, size)| *size == 0 || last < size)
        });
        match cell {
            Some(_) => Ok(self.words.locate(area, address).expect("the last word is in the block")),
            None => Err(format!("device_out_of_range: 2820H: {area}{address}")),
        }
    }

    pub fn with_function_scope<T>(
        &mut self,
        run: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        self.functions.push_scope();
        let result = run(self);
        self.functions.pop_scope();
        result
    }

    pub fn call_function(
        &mut self,
        layout: &Arc<FunctionLayout>,
        run: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<()> {
        self.functions.begin_call(layout);
        let result = self.with_function_scope(run);
        self.functions.end_call(result.is_ok());
        result
    }

    pub fn load_member_layout(&mut self, labels: &gx3sim_ir::LabelShapes) {
        for (leaf, shape) in &labels.declarations {
            if let Some(storage) = scalar_storage(shape) {
                self.scalar_storage.insert(leaf.clone(), storage);
            } else if alias_storage(shape) == Some(Code::Real64) {
                self.long_real_scalars.insert(leaf.clone());
            } else if let Some(array) = WordArray::from_shape(shape) {
                self.declared_word_arrays.insert(leaf.clone(), array);
            } else if let Some(array) = WordArray::real_from_shape(shape) {
                self.declared_real_arrays.insert(leaf.clone(), array);
            }
            if let Some(array) = alias_array(shape) {
                self.alias_arrays.insert(leaf.clone(), array);
            }
        }
        for (instance, member, register, first) in &labels.member_locations {
            let key = member_key(instance, member);
            if let Some(&shape) = self.declared_word_arrays.get(member) {
                self.allocated_word_arrays.insert(key, shape);
            } else {
                self.member_locations.insert(key, (*register, *first));
            }
        }
        for (instance, register, offset, member) in &labels.member_at {
            self.member_at
                .insert((instance.clone(), *register, *offset), member.clone());
        }
    }

    fn packed_array_elements(&self, key: &LabelRef, code: Code) -> Result<Option<[String; 2]>> {
        if key.slot().is_none() && code.double() && key.starts_with("A{a=l{id=I{") {
            if let Some((base, first)) = array_element(key) {
                if let Some(shape) = self.allocated_word_arrays.get(base) {
                    let offset = u32::try_from(i64::from(first) - i64::from(shape.first))
                        .map_err(|_| "block_unresolved")?;
                    let second = offset
                        .checked_add(1)
                        .and_then(|offset| shape.index(offset, Code::Word))
                        .ok_or_else(|| format!("block_unresolved: {key}"))?;
                    return Ok(Some([key.to_string(), element_key(base, second)]));
                }
            }
        }
        Ok(None)
    }

    fn indexed_arg(
        &self,
        base: &Device,
        register: (u32, bool),
        word: bool,
        code: Code,
    ) -> Result<Arg> {
        Self::indexed_at(base, self.index_register(register)?, word, code)
    }

    /// The offset in an index register: Z is INT, LZ is DINT.
    fn index_register(&self, (register, long): (u32, bool)) -> Result<i32> {
        if long {
            let low = long_register(register).ok_or("device_out_of_range")?;
            Ok(self.read_words(LONG_REGISTERS, low, true)?.number()? as i32)
        } else {
            Ok(i32::from(self.read_words("Z", register, false)?.number()? as i16))
        }
    }

    fn indexed_at(base: &Device, value: i32, word: bool, code: Code) -> Result<Arg> {
        let address = base
            .1
            .checked_add_signed(value)
            .filter(|addr| !code.double() || *addr != u32::MAX)
            .ok_or("device_out_of_range")?;
        let key = (base.0.clone(), address);
        Ok(Arg {
            place: if word {
                Place::Word(key)
            } else {
                Place::Bit(key)
            },
            code,
        })
    }

    fn read_words(&self, area: &str, address: u32, double: bool) -> Result<WordValue> {
        let empty = WordCell::default();
        self.device_cell(area, address, 1 + u32::from(double))?;
        if double {
            address.checked_add(1).ok_or("device_out_of_range")?;
            let (low, high) = self.words.adjacent(area, address);
            low.unwrap_or(&empty)
                .read(Some(high.unwrap_or(&empty)), area, address)
        } else {
            self.words
                .get(area, address)
                .unwrap_or(&empty)
                .read(None, area, address)
        }
    }

    fn indirect_arg(&self, pointer: &Arg, extra: u32, code: Code) -> Result<Arg> {
        let address = self.read_address(pointer)?.ok_or("pointer_not_address")?;
        self.address_target(&address, extra, code)
    }

    fn resolve_device_access(
        &self,
        arg: &Arg,
        access: AddressAccess,
        bit: Option<u8>,
    ) -> Result<Arg> {
        use crate::address_trace::{record, Resolution};
        let (target, kind, index_register, index_value) = match &arg.place {
            Place::Indexed {
                base,
                register,
                word,
                long,
            } => {
                let index = self.index_register((*register, *long));
                let mut index_value = None;
                let target = index.and_then(|value| {
                    index_value = Some(value);
                    Self::indexed_at(base, value, *word, arg.code)
                });
                (target, "indexed_device", Some(*register), index_value)
            }
            Place::Indirect(pointer, offset) => (
                self.indirect_arg(pointer, *offset, arg.code),
                "pointer",
                None,
                None,
            ),
            _ => return Ok(arg.clone()),
        };
        record(|| {
            let operand = match &arg.place {
                Place::Indirect(pointer, offset) => pointer.trace_target().map(|name| format!("@{name}+{offset}")),
                _ => arg.trace_target(),
            };
            Resolution {
                access,
                kind,
                operand,
                effective_address: target
                    .as_ref()
                    .ok()
                    .and_then(Arg::trace_target)
                    .map(|name| match bit {
                        Some(bit) => format!("{name}.{bit:X}"),
                        None => name,
                    }),
                error: target.as_ref().err().cloned(),
                mil_type: if bit.is_some() { "Abl" } else { arg.code.name() },
                index_register,
                index_value,
                word_bit: bit,
            }
        });
        target
    }

    pub fn resolve_word_address(&self, arg: &Arg) -> Result<Arg> {
        if matches!(arg.place, Place::Indirect(..) | Place::Indexed { word: true, .. }) {
            self.resolve_device_access(arg, AddressAccess::Resolve, None)
        } else {
            Ok(arg.clone())
        }
    }

    fn address_target(&self, address: &Address, extra: u32, code: Code) -> Result<Arg> {
        let offset = address
            .offset
            .checked_add(i64::from(extra))
            .and_then(|value| u32::try_from(value).ok())
            .ok_or_else(|| format!("address_out_of_range: {}+{}", address.base, address.offset))?;
        let member = member_fields(&address.base);
        let leaf = member.map_or(address.base.as_str(), |(_, leaf)| leaf);
        // The declaration locates elements inside a symbolic address. Only
        // allocated instances also pack wider values into adjacent words.
        if let Some(shape) = self.declared_word_arrays.get(leaf) {
            let index = shape
                .index(offset, code)
                .ok_or_else(|| format!("address_out_of_range: {}+{offset}", address.base))?;
            return Ok(Arg {
                place: Place::Label(element_key(&address.base, index).into()),
                code,
            });
        }
        if let Some(shape) = self.declared_real_arrays.get(leaf) {
            let invalid = || format!("address_out_of_range: {}+{offset}", address.base);
            let index = shape.index(offset / 2, Code::Word).ok_or_else(invalid)?;
            let element = element_key(&address.base, index);
            if matches!(code, Code::Word | Code::Signed16 | Code::Unsigned16)
                && self.member_locations.contains_key(&address.base)
            {
                return Ok(Self::scalar_word(
                    element,
                    Code::Real32,
                    (offset % 2) as u8,
                    code,
                ));
            }
            if !offset.is_multiple_of(2) || code == Code::Real64 {
                return Err(invalid());
            }
            return Ok(Arg {
                place: Place::Label(element.into()),
                code,
            });
        }
        if let Some(&storage) = self.scalar_storage.get(leaf) {
            if let Some((owner, _)) = member.filter(|_| !code.double() && code != Code::Bool) {
                if let Some(&(register, first)) = self.member_locations.get(&address.base) {
                    let target = first
                        .checked_add(i64::from(offset))
                        .ok_or("address_out_of_range")?;
                    for within in 0..2u8 {
                        let Some(start) = target.checked_sub(i64::from(within)) else {
                            continue;
                        };
                        let location = (owner.into(), register, start);
                        if let Some(next) = self.member_at.get(&location) {
                            if let Some(&storage) = self.scalar_storage.get(next) {
                                if within == 0 || storage.double() {
                                    return Ok(Self::scalar_word(
                                        member_key(owner, next),
                                        storage,
                                        within,
                                        code,
                                    ));
                                }
                            }
                        }
                    }
                } else if offset == 0 || offset == 1 && storage.double() {
                    return Ok(Self::scalar_word(
                        address.base.clone(),
                        storage,
                        offset as u8,
                        code,
                    ));
                }
            }
            if offset == 0 && (!code.double() || storage.double()) {
                return Ok(Arg {
                    place: Place::Label(address.base.clone().into()),
                    code,
                });
            }
            return Err(format!("address_out_of_range: {}+{offset}", address.base));
        }
        let mut start = Arg::parse(&address.base, "A16", false)?;
        start.code = code;
        start.word_at(offset)
    }

    fn scalar_word(member: String, storage: Code, within: u8, code: Code) -> Arg {
        let place = if storage.double() {
            Place::MemberWord {
                member,
                storage,
                shift: within * 16,
            }
        } else {
            Place::Label(member.into())
        };
        Arg { place, code }
    }

    pub fn validate_word_block(&self, base: &Arg, count: u32) -> Result<()> {
        base.check_member_count(count)?;
        if let Place::Indirect(pointer, first) = &base.place {
            let address = self.read_address(pointer)?.ok_or("pointer_not_address")?;
            for offset in 0..count {
                let offset = first.checked_add(offset).ok_or("address_out_of_range")?;
                self.address_target(&address, offset, Code::Word)?;
            }
        } else if count != 0 {
            base.word_at(count - 1)?;
        }
        Ok(())
    }

    pub fn block_word_arg(&self, base: &Arg, offset: u32) -> Result<Arg> {
        let word = base.word_at(offset)?;
        if let Place::Indirect(pointer, offset) = &word.place {
            return self.indirect_arg(pointer, *offset, Code::Word);
        }
        Ok(word)
    }

    pub fn block_real_arg(&self, base: &Arg, offset: u32) -> Result<Arg> {
        let mut word = self.block_word_arg(base, offset)?;
        word.code = Code::Real32;
        Ok(word)
    }

    pub fn block_unsigned32_arg(&self, base: &Arg, offset: u32) -> Result<Arg> {
        let mut word = self.block_word_arg(base, offset)?;
        word.code = Code::Unsigned32;
        Ok(word)
    }

    pub fn same_storage_cells(&self, left: &[Arg], right: &[Arg]) -> Result<bool> {
        if left.len() != right.len() {
            return Ok(false);
        }
        for (a, b) in left.iter().zip(right) {
            match (self.storage_key(a)?, self.storage_key(b)?) {
                (Some(a), Some(b)) if a == b => {}
                _ => return Ok(false),
            }
        }
        Ok(true)
    }

    pub fn validate_disjoint_words(&self, left: &[Arg], right: &[Arg]) -> Result<()> {
        let mut occupied = BTreeSet::new();
        for word in left {
            if let Some(key) = self.storage_key(word)? {
                occupied.insert(key);
            }
        }
        for word in right {
            if let Some(key) = self.storage_key(word)? {
                if occupied.contains(&key) {
                    return Err(format!("block_overlap: 2821H: {word:?}"));
                }
            }
        }
        Ok(())
    }

    pub fn validate_disjoint_bits(
        &self,
        left: &Arg,
        left_count: u32,
        right: &Arg,
        right_count: u32,
    ) -> Result<()> {
        if let (Place::Bit((left_area, start)), Place::Bit((right_area, end))) =
            (&left.place, &right.place)
        {
            if left_area == right_area
                && (*start as u64) < *end as u64 + right_count as u64
                && (*end as u64) < *start as u64 + left_count as u64
            {
                return Err("block_overlap: 2821H: bit spans overlap".into());
            }
        }
        Ok(())
    }

    pub fn read_block_real(&self, base: &Arg, offset: u32) -> Result<Real32> {
        self.read(&self.block_real_arg(base, offset)?)?.real()
    }

    /// Find INH eight words before a real-valued process tag MV.
    pub fn upper_tracking_flag(&self, mv: &Arg) -> Result<(Arg, Scalar)> {
        let target = (|| {
            let resolved = match &mv.place {
                Place::Indirect(pointer, offset) => {
                    self.indirect_arg(pointer, *offset, Code::Real32)?
                }
                _ => mv.clone(),
            };
            let place = match self.storage_key(&resolved)? {
                Some(StorageKey::Word((area, n))) => {
                    Place::Word((area, n.checked_sub(8).ok_or("address_out_of_range")?))
                }
                Some(StorageKey::Label(member)) => {
                    let (owner, _) = member_fields(&member).ok_or("unallocated upper loop")?;
                    let &(register, mv_location) = self
                        .member_locations
                        .get(&*member)
                        .ok_or("unallocated upper loop")?;
                    let location = (
                        owner.into(),
                        register,
                        mv_location.checked_sub(8).ok_or("address_out_of_range")?,
                    );
                    let leaf = self
                        .member_at
                        .get(&location)
                        .ok_or("unallocated upper loop")?;
                    Place::Label(member_key(owner, leaf).into())
                }
                None => return Err(String::from("unsupported upper-loop address")),
            };
            Ok(Arg {
                place,
                code: Code::Word,
            })
        })()
        .map_err(|reason| format!("process_tracking_upper_loop: {reason}"))?;
        let flags = self.read(&target)?.integer()? | 1 << 13;
        Ok((target, Scalar::Int(flags)))
    }

    fn device_alias(&self, arg: &Arg) -> Result<Option<Arg>> {
        let Place::Label(raw) = &arg.place else {
            return Ok(None);
        };
        let bit_of = |word: &Device, bit: u8| {
            if arg.code != Code::Bool {
                return Err(format!("type_mismatch: {raw} as {}", arg.code.name()));
            }
            let word = Arg { place: Place::Word(word.clone()), code: Code::Word };
            Ok(Some(Arg { place: Place::WordBit(Box::new(word), bit), code: arg.code }))
        };
        match raw.binding.as_deref() {
            Some(LabelBinding::Scalar { .. }) => return Ok(None),
            Some(LabelBinding::Bit(word, bit)) => return bit_of(word, *bit),
            Some(LabelBinding::Alias { device, storage }) => {
                let id = raw
                    .strip_prefix("l{id=")
                    .and_then(|s| s.strip_suffix('}'))
                    .unwrap_or(raw);
                let place = alias_place(id, device, arg.code, *storage)?;
                return Ok(Some(Arg {
                    place,
                    code: arg.code,
                }));
            }
            None => {}
        }
        let key = raw
            .strip_prefix("l{id=")
            .and_then(|key| key.strip_suffix('}'))
            .unwrap_or(raw);
        if let Some((device, storage)) = assigned_element(&self.label_device_aliases, key, |base, indexes| {
            if let Some(array) = self.declared_word_arrays.get(base) {
                let dims = [(i64::from(array.first), i64::from(array.length))];
                return Some((element_offset(&dims, indexes)?, None));
            }
            let (dims, storage) = self.alias_arrays.get(base)?;
            Some((element_offset(dims, indexes)?, *storage))
        }) {
            return Ok(Some(Arg { place: alias_place(key, &device, arg.code, storage)?, code: arg.code }));
        }
        let Some(device) = assigned_device(&self.label_device_aliases, key) else {
            return match gx3sim_ir::alias::assigned(&self.label_bit_aliases, key) {
                Some((word, bit)) => bit_of(word, *bit),
                None => Ok(None),
            };
        };
        let leaf = declared_id(key);
        let storage = self.scalar_storage.get(leaf).copied().or_else(|| {
            self.long_real_scalars.contains(leaf).then_some(Code::Real64)
        });
        let place = alias_place(key, device, arg.code, storage)?;
        Ok(Some(Arg {
            place,
            code: arg.code,
        }))
    }

    /// The device of a DWORD/DINT label assigned to a word device, if `arg` names one.
    fn double_word_alias(&self, arg: &Arg) -> Option<Device> {
        let Place::Label(raw) = &arg.place else {
            return None;
        };
        let (device, storage) = match raw.binding.as_deref() {
            Some(LabelBinding::Alias { device, storage }) => (device.clone(), *storage),
            Some(LabelBinding::Scalar { .. } | LabelBinding::Bit(..)) => return None,
            None => {
                let key = raw
                    .strip_prefix("l{id=")
                    .and_then(|key| key.strip_suffix('}'))
                    .unwrap_or(raw);
                let device = assigned_device(&self.label_device_aliases, key)?.clone();
                let leaf = declared_id(key);
                (device, self.scalar_storage.get(leaf).copied())
            }
        };
        (matches!(storage, Some(Code::Double | Code::Signed32))
            && matches!(device.0.as_str(), "D" | "W" | "R" | "ZR" | "SW" | "SD"))
        .then_some(device)
    }

    /// The storage of a bit selector and the bit within it. A bit of a DWORD/DINT label
    /// assigned to a device lies in its low word (0-15) or high word (16-31).
    fn word_bit_key(
        &self,
        word: &Arg,
        bit: u8,
        access: Option<AddressAccess>,
    ) -> Result<(Option<StorageKey>, u8)> {
        if let Some((area, start)) = self.double_word_alias(word) {
            if bit >= 32 {
                return Err(format!("word_bit_out_of_range: {bit}"));
            }
            let address = start
                .checked_add(u32::from(bit / 16))
                .ok_or_else(|| format!("word_bit_out_of_range: {bit}"))?;
            let (area, address) = self.device_cell(&area, address, 1)?;
            return Ok((Some(StorageKey::Word((area.into(), address))), bit % 16));
        }
        let key = match access {
            Some(access) if matches!(word.place, Place::Indexed { word: true, .. } | Place::Indirect(..)) => {
                self.storage_key(&self.resolve_device_access(word, access, Some(bit))?)?
            }
            _ => self.storage_key(word)?,
        };
        // Label bit selectors allow 32 bits, while a device word holds 16.
        if bit >= 16 && matches!(key, Some(StorageKey::Word(_))) {
            return Err(format!("word_bit_out_of_range: {bit}"));
        }
        Ok((key, bit))
    }

    /// The word that `arg` refers to now, whatever its index register or pointer becomes later.
    pub(crate) fn fixed_word(&self, arg: &Arg) -> Result<Arg> {
        let place = match self.storage_key(arg)? {
            Some(StorageKey::Word(key)) => Place::Word(key),
            Some(StorageKey::Label(key)) => Place::Label(key),
            None => return Ok(arg.clone()),
        };
        Ok(Arg { place, code: arg.code })
    }

    fn storage_key(&self, arg: &Arg) -> Result<Option<StorageKey>> {
        if let Some(device) = self.device_alias(arg)? {
            return self.storage_key(&device);
        }
        Ok(match &arg.place {
            Place::Word((area, address)) => {
                let (area, address) = self.device_cell(area, *address, word_count(arg.code))?;
                Some(StorageKey::Word((area.into(), address)))
            }
            Place::Label(key) => Some(StorageKey::Label(key.clone())),
            Place::IndexedElement(element) => {
                self.storage_key(&element.resolve(self, arg.code)?)?
            }
            Place::Indexed {
                base,
                register,
                word: true,
                long,
            } => self.storage_key(&self.indexed_arg(base, (*register, *long), true, arg.code)?)?,
            Place::Indirect(pointer, offset) => {
                self.storage_key(&self.indirect_arg(pointer, *offset, arg.code)?)?
            }
            Place::Formal(index, offset) => {
                self.storage_key(&self.actual(*index, arg.code, *offset)?)?
            }
            _ => None,
        })
    }

    pub fn read_address(&self, arg: &Arg) -> Result<Option<AddressRef>> {
        if !self.has_stored_address
            || !matches!(arg.code, Code::Double | Code::Unsigned32 | Code::Signed32)
        {
            return Ok(None);
        }
        match self.storage_key(arg)? {
            Some(StorageKey::Word((area, address))) => {
                match self.read_words(&area, address, true)? {
                    WordValue::Address(address) => Ok(Some(address)),
                    WordValue::Number(_) => Ok(None),
                }
            }
            Some(StorageKey::Label(key)) => match self.labels.get(&key) {
                Some((LabelValue::Address(address), _)) => {
                    self.functions.read(&key, arg.code.read_mask())?;
                    Ok(Some(Arc::clone(address)))
                }
                _ => Ok(None),
            },
            None => Ok(None),
        }
    }

    pub fn write_address(&mut self, arg: &Arg, address: &AddressRef) -> Result<()> {
        if !matches!(arg.code, Code::Double | Code::Unsigned32 | Code::Signed32) {
            return Err("address_target_unsupported".into());
        }
        match self.storage_key(arg)? {
            Some(StorageKey::Word(key)) => {
                let next = key.1.checked_add(1).ok_or("device_out_of_range")?;
                let [low, high] = WordCell::address_words(address);
                self.words.insert(&key.0, next, high);
                self.words.insert(&key.0, key.1, low);
            }
            Some(StorageKey::Label(key))
                if self.packed_array_elements(&key, arg.code)?.is_none() =>
            {
                self.functions.write(&key, u64::MAX);
                self.labels.insert(
                    &key,
                    (LabelValue::Address(Arc::clone(address)), Some(arg.code)),
                );
            }
            _ => return Err("address_target_unsupported".into()),
        }
        self.has_stored_address = true;
        Ok(())
    }

    pub fn store_address(&mut self, arg: &Arg, mut address: Address) -> Result<()> {
        // The address is that of the memory, so a later RSET does not move it.
        if let Some(number) = address.base.strip_prefix('R').and_then(|number| number.parse().ok()) {
            let (area, number) = self.device_cell("R", number, 1)?;
            address.base = format!("{area}{number}").into();
        }
        self.write_address(arg, &Arc::new(address))
    }

    pub fn transfer(&mut self, source: &Arg, dest: &Arg) -> Result<()> {
        if let Some(address) = self.read_address(source)? {
            return self.write_address(dest, &address);
        }
        self.write(dest, self.read(source)?)
    }

    pub(crate) fn skip_operation_error(
        &mut self,
        error: &str,
        describe: impl FnOnce() -> String,
    ) -> bool {
        if !self.skip_operation_errors {
            return false;
        }
        // Nested FB calls prefix an instruction location to the error.
        let Some(code) = error.split(": ").find_map(|kind| {
            Some(match kind {
                "division_by_zero" | "process_division_by_zero" => 0x3400,
                "gray_code_out_of_range"
                | "cpu_conversion_out_of_range"
                | "cpu_bcd_conversion_range" => 0x3401,
                "cpu_real_operand_invalid" => 0x3402,
                "cpu_real_result_overflow" => 0x3403,
                "cpu_real_domain"
                | "cpu_bcd_operand_invalid"
                | "shift_block_range"
                | "file_register_block_range"
                | "band_bounds_inverted" => 0x3405,
                _ => return None,
            })
        }) else {
            return false;
        };
        if self.skip_zero_only && code != 0x3400 {
            return false;
        }
        self.bits.insert("SM", 0, true.into());
        self.bits.insert("SM", 1, true.into());
        self.words.insert("SD", 0, code.into());
        self.operation_warnings.count = self.operation_warnings.count.saturating_add(1);
        if self.operation_warnings.first.is_none() {
            self.operation_warnings.first = Some(describe());
        }
        true
    }

    pub fn tick_clock(&mut self, elapsed_ms: f64) -> Result<()> {
        self.clock
            .as_mut()
            .ok_or("clock_unavailable")?
            .tick(elapsed_ms)
    }

    pub fn clock_fields(&self) -> Result<[i32; 7]> {
        self.clock
            .as_ref()
            .map(CpuClock::read)
            .ok_or_else(|| "clock_unavailable".into())
    }

    pub fn clock_milliseconds(&self) -> Result<i64> {
        self.clock
            .as_ref()
            .map(CpuClock::milliseconds)
            .ok_or_else(|| "clock_unavailable".into())
    }

    pub fn timing_image(&self, timer: &str) -> (u32, bool, bool) {
        self.timers
            .get(timer)
            .map(|s| (s.current, s.contact, s.counter_on))
            .unwrap_or_default()
    }

    pub fn set_timing_image(&mut self, timer: &str, current: u32, contact: bool, coil: bool) {
        let state = self.timers.entry(timer.into()).or_default();
        state.current = current;
        state.contact = contact;
        state.counter_on = coil;
    }

    /// END processing of the iQ-R clock relays. SM210 ON sets the clock from SD210-SD216
    /// (year, month, day, hour, minute, second, weekday as BIN), turns SM211 ON when the
    /// value is rejected and OFF when it is accepted, and turns SM210 OFF. Then, while
    /// SM213 is ON, the clock is copied into SD210-SD216 at every END. A set therefore
    /// lands before the copy of the same END.
    pub(crate) fn clock_end_processing(&mut self) {
        if self.clock.is_none() {
            return;
        }
        let on = |bits: &DeviceBank<BitCell>, number| matches!(bits.get("SM", number), Some(BitCell::Known(true)));
        if on(&self.bits, 210) {
            let words: [i32; 7] = std::array::from_fn(|offset| {
                self.link_value(&("SD".into(), 210 + offset as u32), false)
                    .map_or(-1, i32::from)
            });
            let rejected = self.clock.as_mut().is_some_and(|clock| clock.write(words).is_err());
            self.bits.insert("SM", 210, false.into());
            self.bits.insert("SM", 211, rejected.into());
        }
        if on(&self.bits, 213) {
            if let Some(clock) = &self.clock {
                for (offset, value) in clock.read().into_iter().enumerate() {
                    self.words.insert("SD", 210 + offset as u32, WordCell::Number(value as u16));
                }
            }
        }
    }

    pub(crate) fn apply_end_devices(&mut self) -> Result<()> {
        self.clock_end_processing();
        crate::ld::sequence_clock::Runtime::finish(self)?;
        crate::ld::service::ServiceImage::finish(self)?;
        crate::ld::database::Runtime::finish(self)?;
        crate::ld::sort::Runtime::finish(self)
    }

    pub fn clock_transfer(&mut self, read: bool, words: &[Arg; 7]) -> Result<()> {
        if read {
            let values = self.clock.as_ref().ok_or("clock_unavailable")?.read();
            for (word, value) in words.iter().zip(values) {
                self.write(word, Scalar::Int(i64::from(value)))?;
            }
        } else {
            let mut values = [0; 7];
            for (word, value) in words.iter().zip(&mut values) {
                *value = self.read(word)?.integer()? as i32;
            }
            self.clock
                .as_mut()
                .ok_or("clock_unavailable")?
                .write(values)?;
        }
        Ok(())
    }

    pub fn timer_coil(
        &mut self,
        raw: &str,
        kind: TimedDevice,
        on: bool,
        setting: i64,
        high: bool,
    ) -> Result<(u32, bool)> {
        self.timer_coil_initial(raw, kind, on, setting, high, None)
    }

    /// `block` is the fixed unit and the initial value of a `TIMER_…_FB_M` or
    /// `COUNTER_FB_M`.
    ///
    /// All but the long timers count the pulses that run through the whole CPU: each scan
    /// that runs the coil while it is on, the first one too, adds the pulses since the scan
    /// before it. Those of a scan that jumps over the coil are lost.
    pub fn timer_coil_initial(
        &mut self,
        raw: &str,
        kind: TimedDevice,
        on: bool,
        setting: i64,
        high: bool,
        block: Option<(Option<f64>, i64)>,
    ) -> Result<(u32, bool)> {
        let (fixed_unit, initial) = block.unwrap_or_default();
        if kind.counter() && initial > 0 && !self.timers.contains_key(raw) {
            self.timers.entry(raw.to_owned()).or_default().current = initial as u32;
        }
        if (kind.counter() || kind.long()) && high {
            return Err(format!("high_speed_not_timer: {raw}"));
        }
        if !(0..=if kind.long() {
            i64::from(u32::MAX)
        } else {
            32767
        })
            .contains(&setting)
        {
            return Err(format!("timer_setting_range: {setting}"));
        }
        if kind.counter() {
            let setting = setting.max(1) as u32;
            let state = self.timers.entry(raw.to_owned()).or_default();
            // Once the setting is reached, the contact stays ON and nothing is counted until a reset, whatever the
            // setting is and whatever a program writes to the value. Before that, only a pulse compares: a value written at
            // or over the setting counts once more first. A value from before a restart is compared at once.
            state.contact = if state.preset { state.current >= setting } else { state.contact };
            if on && !state.counter_on && !state.contact {
                // The value of a counter has 16 bits without a sign: 65535 (written as -1) counts to 0, with the contact ON.
                let counted = state.current.checked_add(1)
                    .ok_or_else(|| format!("counter_limit: {raw} is at the largest value, and what the CPU counts next is not known"))?;
                state.contact = counted >= setting;
                state.current = if kind.long() { counted } else { counted & 0xFFFF };
            }
            state.counter_on = on;
            state.preset = false;
            return Ok((state.current, state.contact));
        }
        if !on && !kind.retained() {
            self.timers.remove(raw);
            return Ok((0, false));
        }
        let state = self.timers.entry(raw.to_owned()).or_default();
        if !on && !state.counter_on {
            return Ok((state.current, state.contact));
        }
        let unit_ms = if fixed_unit.is_some() {
            fixed_unit
        } else if kind.long() {
            self.long_timer_unit_ms
                .filter(|v| (0.001..=1000.0).contains(v))
        } else {
            self.timer_units_ms
                .map(|(lo, hi)| if high { hi } else { lo })
        }
        .filter(|v| v.is_finite() && *v > 0.0)
        .ok_or_else(|| format!("timer_unit_unknown: {raw}"))?;
        let whole = |ms: f64| {
            ((ms * 1000.0).round_ties_even() / (unit_ms * 1000.0).round_ties_even()).floor()
        };
        // Once the setting is reached, another one changes neither the value nor the contact.
        let (ticks, reached) = if kind.long() {
            if let Some(previous) = state.last_ms.filter(|_| state.counter_on) {
                state.elapsed_ms += self.now_ms - previous;
            } else if state.preset {
                state.elapsed_ms = f64::from(state.current) * unit_ms;
            } else if !kind.retained() || state.last_ms.is_none() {
                state.elapsed_ms = 0.0;
            }
            (whole(state.elapsed_ms), state.contact && !state.preset)
        } else {
            if state.last_ms.is_none() && !state.preset {
                state.current = initial.max(0) as u32;
                state.contact = false;
            }
            let reached = state.contact && !state.preset;
            // A second run in the same scan adds the same pulses again.
            let pulses = if on && !reached {
                (whole(self.now_ms) - whole(self.previous_scan_ms)).max(0.0)
            } else {
                0.0
            };
            (f64::from(state.current) + pulses, reached)
        };
        state.counter_on = on;
        state.last_ms = Some(self.now_ms);
        state.preset = false;
        if !reached {
            state.current = ticks.min(setting as f64) as u32;
        }
        state.contact = reached || state.current as i64 >= setting;
        Ok((state.current, state.contact))
    }

    pub fn load_cells(&mut self, state: &gx3sim_ir::InitialState) -> Result<()> {
        // The IR loader has validated the device areas and run bounds. A numeric
        // address here is already decoded, including for hexadecimal device areas.
        // R names the words of block 0, where the trial starts. They are the same memory as ZR.
        let run = |name: &'static str| state.words.iter().filter(move |(area, ..)| area == name);
        let block = |(_, start, values): &(String, u32, Vec<u16>)| {
            FILE_REGISTER_BLOCK.checked_sub(*start).and_then(|at| values.get(at as usize)).copied()
        };
        if run("SD").filter_map(block).any(|block| block != 0) {
            return Err("initial_file_register_block: SD312 is not 0, and the trial starts in block 0".into());
        }
        for (area, start, values) in run("R").chain(run("ZR")) {
            let words = u32::try_from(values.len()).map_err(|_| "initial memory address overflow")?;
            self.device_cell(area, *start, words)?;
        }
        fn load<T: Copy, Cell: From<T> + Clone>(
            table: &mut DeviceBank<Cell>,
            runs: &[gx3sim_ir::Run<T>],
        ) -> Result<()> {
            for (area, start, values) in runs {
                for (offset, value) in values.iter().enumerate() {
                    let address = u32::try_from(offset)
                        .ok()
                        .and_then(|n| start.checked_add(n))
                        .ok_or("initial memory address overflow")?;
                    table.insert(area, address, (*value).into());
                }
            }
            Ok(())
        }
        let (file, others): (Vec<_>, Vec<_>) = state.words.iter().cloned().partition(|(area, ..)| area == "R");
        load(&mut self.words, &file)?;
        for (area, start, values) in others.iter().filter(|(area, ..)| area == "ZR") {
            for (address, value) in (*start..).zip(values) {
                if matches!(self.words.get(area, address), Some(WordCell::Number(word)) if word != value) {
                    return Err(format!("initial_file_register: R{address} and ZR{address} are one word with two values"));
                }
            }
        }
        load(&mut self.words, &others)?;
        load(&mut self.bits, &state.bits)
    }

    pub(crate) fn retain_latched_devices(
        &mut self,
        previous: &Self,
        ranges: &[gx3sim_ir::LatchRange],
    ) {
        let retained = |area, address| {
            // The latch relays need no range.
            area == "L" || ranges.iter().any(|range| {
                range.area == area && range.start <= address && u64::from(address) < range.end
            })
        };
        for ((area, address), value) in previous.bits.iter() {
            if retained(area, address) {
                self.bits.insert(area, address, value.clone());
            }
        }
        for ((area, address), value) in previous.words.iter() {
            if retained(area, address) {
                self.words.insert(area, address, value.clone());
            }
        }
        self.has_stored_address |= previous.has_stored_address;
    }

    /// Go on from the previous clock, the carry below one second included.
    pub(crate) fn retain_clock(&mut self, previous: &Self) {
        self.clock.clone_from(&previous.clock);
    }

    /// Carry forward every cell of these labels, their elements and members included.
    pub(crate) fn retain_labels(&mut self, previous: &Self, labels: &[gx3sim_ir::LabelKey]) {
        if labels.is_empty() {
            return;
        }
        let retained: BTreeSet<(&str, i64)> =
            labels.iter().map(|(table, row)| (table.as_str(), *row)).collect();
        for (name, cell) in previous.labels.ordered() {
            // An instance itself has no such class: its members carry it, at any depth.
            if label_ids(name).any(|id| retained.contains(&id)) {
                self.labels.insert(&name.as_str().into(), cell.clone());
                match previous.text_heads.get(name) {
                    Some(head) => self.text_heads.insert(name.clone(), *head),
                    None => self.text_heads.remove(name),
                };
            }
        }
        for (name, state) in &previous.timers {
            if label_ids(name).any(|id| retained.contains(&id)) {
                // The coil state stays too: a counter whose input is still ON does not count
                // again, and a timer goes on from its current value.
                self.timers.insert(
                    name.clone(),
                    Timer {
                        current: state.current,
                        contact: state.contact,
                        counter_on: state.counter_on,
                        preset: true,
                        ..Timer::default()
                    },
                );
            }
        }
    }

    pub fn load_timer_presets(&mut self, state: &gx3sim_ir::InitialState) -> Result<()> {
        use gx3sim_ir::TimerSetting;

        for (raw, current, setting) in &state.timers {
            let setting = match setting {
                Some(TimerSetting::Constant(value)) => Some(*value),
                Some(TimerSetting::Operand(raw, code)) => {
                    let arg = Arg::parse(raw, code, false)?;
                    match self.read(&arg)? {
                        Scalar::Int(value) => Some(value),
                        _ => None,
                    }
                }
                None => None,
            };
            self.timers.insert(
                raw.clone(),
                Timer {
                    current: u32::from(*current),
                    contact: setting.is_some_and(|v| i64::from(*current) >= v.max(0)),
                    preset: true,
                    setting_unknown: setting.is_none(),
                    ..Timer::default()
                },
            );
        }
        Ok(())
    }

    fn actual(&self, index: usize, code: Code, offset: Option<u32>) -> Result<Arg> {
        let arg = self
            .frame
            .get(index)
            .ok_or_else(|| format!("function_device_unbound: {index}"))?
            .operand(code)?;
        match offset {
            Some(n) => arg.word_at(n),
            None => Ok(arg.clone()),
        }
    }

    pub fn stop_cpu(&mut self) {
        self.stop_requested = true;
        self.bits.fill_existing("Y", false.into());
    }

    pub fn output_bit(&mut self, arg: &Arg, on: bool, reset: bool) -> Result<()> {
        // A label assigned to a device is that device, annunciators (F) included.
        if let Some(device) = self.device_alias(arg)? {
            return self.output_bit(&device, on, reset);
        }
        let Place::Bit((area, number)) = &arg.place else {
            return self.write(arg, Scalar::Bool(on));
        };
        if area != "F" {
            return self.write(arg, Scalar::Bool(on));
        }
        let previous = self.read(arg)?.bit()?;
        self.write(arg, Scalar::Bool(on))?;
        if !on {
            self.annunciator_overflow.remove(number);
        }
        if !reset && (!on || previous) {
            return Ok(());
        }
        let sd = |index| Arg::parse(&format!("SD{index}"), "A16", false);
        let count = self.read(&sd(63)?)?.integer()?;
        if !(0..=16).contains(&count) {
            return Err(format!("annunciator_table_count: {count}"));
        }
        let mut numbers = (0..count)
            .map(|i| Ok(self.read(&sd(64 + i)?)?.integer()? as u32))
            .collect::<Result<Vec<_>>>()?;
        if reset {
            let Some(index) = numbers.iter().position(|n| n == number) else {
                return Ok(());
            };
            numbers.remove(index);
            if let Some(replacement) = self.annunciator_overflow.pop_first() {
                numbers.push(replacement);
            }
        } else if numbers.contains(number) {
            return Ok(());
        } else if count == 16 {
            self.annunciator_overflow.insert(*number);
            return Ok(());
        } else {
            numbers.push(*number);
        }
        for i in 0..numbers.len().max(count as usize) {
            self.write(
                &sd(64 + i as i64)?,
                Scalar::Int(i64::from(*numbers.get(i).unwrap_or(&0))),
            )?;
        }
        self.write(
            &sd(62)?,
            Scalar::Int(i64::from(*numbers.first().unwrap_or(&0))),
        )?;
        self.write(&sd(63)?, Scalar::Int(numbers.len() as i64))?;
        self.write(
            &Arg::parse("SM62", "Abl", true)?,
            Scalar::Bool(!numbers.is_empty()),
        )
    }

    pub fn sequence_bit(&mut self, arg: &Arg, direct: bool) -> Result<()> {
        match &arg.place {
            Place::Bit((area, _)) if direct && area == "DY" => {
                self.write(arg, Scalar::Bool(true))?;
                self.write(arg, Scalar::Bool(false))
            }
            Place::Bit((area, n)) if !direct && *n > 0 => {
                let source = Arg {
                    place: Place::Bit((area.clone(), n - 1)),
                    code: Code::Bool,
                };
                self.write(arg, self.read(&source)?)?;
                self.write(&source, Scalar::Bool(false))
            }
            _ => Err(if direct {
                "direct_output_unresolved"
            } else {
                "bit_predecessor_unresolved"
            }
            .into()),
        }
    }

    pub fn reset_annunciator(&mut self) -> Result<()> {
        if self.read(&Arg::parse("SM62", "Abl", false)?)?.bit()? {
            self.annunciator_overflow.clear();
            for n in 62..80 {
                self.words.insert("SD", n, WordCell::default());
            }
        }
        Ok(())
    }

    pub fn read(&self, arg: &Arg) -> Result<Scalar> {
        if let Some(device) = self.device_alias(arg)? {
            return self.read(&device);
        }
        let value = match &arg.place {
            Place::IndexedElement(element) => return self.read(&element.resolve(self, arg.code)?),
            Place::Indexed { .. } | Place::Indirect(..) => {
                return self.read(&self.resolve_device_access(arg, AddressAccess::Read, None)?);
            }
            Place::ArrayWordBlock { label, .. } => {
                return Err(format!("block_requires_element: {label}"));
            }
            Place::MemberWordBlock(keys) => {
                return Err(format!("block_requires_element: {}", keys[0]));
            }
            Place::Formal(index, offset) => {
                return self.read(&self.actual(*index, arg.code, *offset)?);
            }
            Place::Constant(value) => *value,
            Place::Buffer(buffer) => {
                let value = buffer.read(self, arg.code.double())?;
                if arg.code == Code::Real32 {
                    Scalar::Float(Real32::from_bits(value.integer()? as u32)?)
                } else {
                    value
                }
            }
            Place::Bit(key) => Scalar::Bool(device_bit(
                &self.bits,
                key,
                self.now_ms,
                self.first_run_scan,
            )?),
            Place::WordBit(word, bit) => match self.word_bit_key(word, *bit, Some(AddressAccess::Read))? {
                (Some(StorageKey::Word(key)), bit) => {
                    let empty = WordCell::default();
                    let cell = self.words.get(&key.0, key.1).unwrap_or(&empty);
                    Scalar::Bool(cell.read_bit(bit, &key.0, key.1)?)
                }
                (Some(StorageKey::Label(key)), _) => {
                    self.functions.read(&key, 1 << bit)?;
                    if let Some((LabelValue::Unknown(value), _)) = self.labels.get(&key) {
                        if value.mask & (1 << bit) != 0 {
                            return Ok(Scalar::Bool(value.bits & (1 << bit) != 0));
                        }
                    }
                    let value = self
                        .labels
                        .get(&key)
                        .map_or(Ok(Scalar::Int(0)), |cell| cell.0.scalar())?;
                    Scalar::Bool((value.integer()? >> bit) & 1 != 0)
                }
                (None, _) => Scalar::Bool((self.read(word)?.integer()? >> bit) & 1 != 0),
            },
            Place::Digits((area, address), width) => {
                let mut value = 0;
                for bit in 0..*width {
                    let part = Arg {
                        place: Place::Bit((area.clone(), address + u32::from(bit))),
                        code: Code::Bool,
                    };
                    value |= i64::from(self.read(&part)?.bit()?) << bit;
                }
                Scalar::Int(value)
            }
            Place::Word((area, address)) if arg.code == Code::Real64 => {
                let mut bits = 0u64;
                for index in 0..4 {
                    let word = self
                        .read_words(
                            area,
                            address.checked_add(index).ok_or("device_out_of_range")?,
                            false,
                        )?
                        .number()?;
                    bits |= u64::from(word) << (index * 16);
                }
                Scalar::LongReal(f64::from_bits(bits))
            }
            Place::Word((area, address)) => {
                let value = self
                    .read_words(area, *address, arg.code.double())?
                    .number()?;
                if arg.code == Code::Real32 {
                    Scalar::Float(Real32::from_bits(value)?)
                } else {
                    Scalar::Int(i64::from(value))
                }
            }
            Place::MemberWord {
                member,
                storage,
                shift,
            } => {
                let full = Arg {
                    place: Place::Label(member.clone().into()),
                    code: *storage,
                };
                let pattern = self.read(&full)?.word_pattern()?;
                Scalar::Int((pattern >> shift) & 0xffff)
            }
            Place::Label(key) => {
                if let Some([low, high]) = self.packed_array_elements(key, arg.code)? {
                    let word = |key: String| {
                        self.read(&Arg {
                            place: Place::Label(key.into()),
                            code: Code::Word,
                        })?
                        .integer()
                    };
                    let value = word(low)? | (word(high)? << 16);
                    if arg.code == Code::Real32 {
                        Scalar::Float(Real32::from_bits(value as u32)?)
                    } else {
                        Scalar::Int(value)
                    }
                } else {
                    self.functions.read(key, arg.code.read_mask())?;
                    match self
                        .labels
                        .get(key)
                        .map(|cell| cell.0.scalar())
                        .transpose()?
                    {
                        Some(Scalar::Float(value))
                            if matches!(
                                arg.code,
                                Code::Double | Code::Unsigned32 | Code::Signed32
                            ) =>
                        {
                            Scalar::Int(i64::from(value.bits()))
                        }
                        Some(value) => value,
                        None => match key.binding.as_deref() {
                            Some(LabelBinding::Scalar { code, initial, .. })
                                if *code == arg.code =>
                            {
                                *initial
                            }
                            _ => self
                                .initial_labels
                                .resolve(key, arg.code)
                                .unwrap_or(Scalar::Int(0)),
                        },
                    }
                }
            }
            Place::TimerCoil(raw) => Scalar::Bool(self.timers.get(raw).is_some_and(|s| s.counter_on)),
            Place::Timer(raw, _) => {
                let state = self.timers.get(raw);
                if arg.code == Code::Bool {
                    if state.is_some_and(|s| s.preset && s.setting_unknown) {
                        return Err(format!(
                            "indeterminate_value_used: timer_contact_unset:{raw}"
                        ));
                    }
                    Scalar::Bool(state.is_some_and(|s| s.contact))
                } else {
                    Scalar::Int(state.map_or(0, |s| i64::from(s.current)))
                }
            }
        };
        arg.code.normalize(value)
    }

    /// A plain transfer can carry an unwritten FC output or one of its bits.
    /// Arithmetic and conditions require a scalar and use read().
    pub fn read_transfer(&self, arg: &Arg) -> Result<TransferValue> {
        if let Some(device) = self.device_alias(arg)? {
            return self.read_transfer(&device);
        }
        match &arg.place {
            Place::Bit(key) if system_relay(&key.0, key.1).is_none() => {
                if let Some(BitCell::Unknown(source)) = self.bits.get(&key.0, key.1) {
                    return Ok(TransferValue::Unknown(UnwrittenValue::whole(
                        source.clone(),
                    )));
                }
            }
            Place::IndexedElement(element) => {
                return self.read_transfer(&element.resolve(self, arg.code)?);
            }
            Place::Indexed { .. } | Place::Indirect(..) => {
                return self.read_transfer(&self.resolve_device_access(arg, AddressAccess::Read, None)?);
            }
            Place::MemberWord {
                member,
                storage: Code::Double,
                shift,
            } => {
                let whole = Arg {
                    place: Place::Label(member.clone().into()),
                    code: Code::Double,
                };
                if let TransferValue::Unknown(mut value) = self.read_transfer(&whole)? {
                    value.mask = (value.mask >> shift) & u64::from(u16::MAX);
                    value.bits = (value.bits >> shift) & value.mask;
                    return Ok(if value.mask == u64::from(u16::MAX) {
                        TransferValue::Scalar(Scalar::Int(value.bits as i64))
                    } else {
                        TransferValue::Unknown(value)
                    });
                }
            }
            _ => {}
        }
        if let Place::WordBit(base, bit) = &arg.place {
            if let (Some(StorageKey::Label(key)), _) = self.word_bit_key(base, *bit, None)? {
                let flag = 1 << bit;
                if self.functions.unwritten(&key, flag).is_some() {
                    let source = format!("M{{b=l{{id={key}}}:m=c{{s=Dots:v={bit}}}}}");
                    return Ok(TransferValue::Unknown(UnwrittenValue::whole(source)));
                }
                if let Some((LabelValue::Unknown(value), _)) = self.labels.get(&key) {
                    if value.mask == 0 {
                        return Ok(TransferValue::Unknown(value.clone()));
                    }
                    if value.mask & flag == 0 {
                        return Ok(TransferValue::Unknown(UnwrittenValue::whole(format!(
                            "{}.{bit:X}",
                            value.source
                        ))));
                    }
                    return Ok(TransferValue::Scalar(Scalar::Bool(value.bits & flag != 0)));
                }
            }
        }
        if let Place::Label(key) = &arg.place {
            if let Some(mask) = self.functions.unwritten(key, arg.code.read_mask()) {
                let mask = if key.starts_with("_lid/")
                    && matches!(
                        arg.code,
                        Code::Word
                            | Code::Double
                            | Code::Signed16
                            | Code::Signed32
                            | Code::Unsigned16
                            | Code::Unsigned32
                    ) {
                    mask
                } else {
                    0
                };
                let bits = if mask == 0 {
                    0
                } else {
                    let stored = self.labels.get(key).ok_or("missing written FC bits")?;
                    stored.0.scalar()?.integer()? as u64 & mask
                };
                return Ok(TransferValue::Unknown(UnwrittenValue {
                    source: Arc::from(&**key),
                    mask,
                    bits,
                }));
            }
            if let Some((LabelValue::Unknown(value), _)) = self.labels.get(key) {
                return Ok(TransferValue::Unknown(value.clone()));
            }
        }
        if let Place::Word(key) = &arg.place {
            let count = if arg.code == Code::Real64 {
                4
            } else if arg.code.double() {
                2
            } else {
                1
            };
            for offset in 0..count {
                if let Some(WordCell::UnknownPiece { source, .. }) = self.words.get(
                    &key.0,
                    key.1.checked_add(offset).ok_or("device_index_overflow")?,
                ) {
                    return Ok(TransferValue::Unknown(UnwrittenValue::whole(
                        source.clone(),
                    )));
                }
            }
            if !arg.code.double() {
                if let Some(WordCell::PartialOutput { source, mask, bits }) =
                    self.words.get(&key.0, key.1)
                {
                    return Ok(TransferValue::Unknown(UnwrittenValue {
                        source: source.clone(),
                        mask: u64::from(*mask),
                        bits: u64::from(*bits),
                    }));
                }
            }
        }
        if let Some(address) = self.read_address(arg)? {
            return Ok(TransferValue::Address(address));
        }
        Ok(TransferValue::Scalar(self.read(arg)?))
    }

    pub fn write_transfer(&mut self, arg: &Arg, value: TransferValue) -> Result<()> {
        if let (Code::Text, TransferValue::Unknown(unknown)) = (arg.code, &value) {
            // Each word of it: a later short text leaves those behind its NUL as they are.
            if let Some(size) = self.assigned_string_size(arg)? {
                for offset in 0..=size / 2 {
                    let word = self.text_word(arg, offset)?.ok_or("STRING label required")?;
                    self.write_transfer(&word, TransferValue::Unknown(unknown.clone()))?;
                }
                return Ok(());
            }
        }
        if let Some(device) = self.device_alias(arg)? {
            return self.write_transfer(&device, value);
        }
        let value = match value {
            TransferValue::Scalar(value) => return self.write(arg, value),
            TransferValue::Address(address) => return self.write_address(arg, &address),
            TransferValue::Unknown(value) => value,
        };
        crate::fc_trace::observe_circuit_write(
            self,
            || arg.trace_target(),
            |mem| crate::fc_trace::Reading::new(0, Some(arg.code), mem.read(arg)),
            |mem| mem.write_unknown(arg, value),
        )
    }

    fn write_unknown(&mut self, arg: &Arg, value: UnwrittenValue) -> Result<()> {
        match &arg.place {
            Place::Bit(key) if system_relay(&key.0, key.1).is_none() && value.mask == 0 => {
                self.bits
                    .insert(&key.0, key.1, BitCell::Unknown(value.source));
            }
            Place::IndexedElement(element) => {
                return self.write_transfer(
                    &element.resolve(self, arg.code)?,
                    TransferValue::Unknown(value),
                );
            }
            Place::Indexed { .. } | Place::Indirect(..) => {
                return self.write_transfer(
                    &self.resolve_device_access(arg, AddressAccess::Write, None)?,
                    TransferValue::Unknown(value),
                );
            }
            Place::Label(key) => {
                self.functions.write(key, u64::MAX);
                self.labels
                    .insert(key, (LabelValue::Unknown(value), Some(arg.code)));
            }
            Place::Word((area, address)) if value.mask == 0 => {
                let count: u8 = if arg.code == Code::Real64 {
                    4
                } else if arg.code.double() {
                    2
                } else {
                    1
                };
                address
                    .checked_add(u32::from(count) - 1)
                    .ok_or("device_index_overflow")?;
                self.device_cell(area, *address, u32::from(count))?;
                for index in 0..count {
                    self.words.insert(
                        area,
                        address + u32::from(index),
                        WordCell::UnknownPiece {
                            source: value.source.clone(),
                            index,
                            count,
                        },
                    );
                }
            }
            Place::Word(key)
                if matches!(arg.code, Code::Word | Code::Signed16 | Code::Unsigned16) =>
            {
                self.device_cell(&key.0, key.1, 1)?;
                self.words.insert(
                    &key.0,
                    key.1,
                    WordCell::PartialOutput {
                        source: value.source,
                        mask: value.mask as u16,
                        bits: value.bits as u16,
                    },
                );
            }
            _ => {
                return Err(format!(
                    "indeterminate_transfer_unobserved: {}",
                    value.source
                ));
            }
        }
        Ok(())
    }

    pub fn write(&mut self, arg: &Arg, value: Scalar) -> Result<()> {
        if let Some(device) = self.device_alias(arg)? {
            return self.write(&device, value);
        }
        let normalized = arg.code.normalize(value)?;
        match &arg.place {
            Place::IndexedElement(element) => {
                return self.write(&element.resolve(self, arg.code)?, normalized);
            }
            Place::Indexed { .. } | Place::Indirect(..) => {
                return self.write(
                    &self.resolve_device_access(arg, AddressAccess::Write, None)?,
                    normalized,
                );
            }
            _ => {}
        }
        crate::fc_trace::observe_circuit_write(
            self,
            || arg.trace_target(),
            |mem| crate::fc_trace::Reading::new(0, Some(arg.code), mem.read(arg)),
            |mem| mem.write_scalar_at(arg, value, normalized),
        )
    }

    fn write_scalar_at(&mut self, arg: &Arg, value: Scalar, normalized: Scalar) -> Result<()> {
        match &arg.place {
            Place::IndexedElement(_) | Place::Indexed { .. } | Place::Indirect(..) => {
                unreachable!("indexed write resolved before scalar storage")
            }
            Place::ArrayWordBlock { label, .. } => {
                return Err(format!("block_requires_element: {label}"));
            }
            Place::MemberWordBlock(keys) => {
                return Err(format!("block_requires_element: {}", keys[0]));
            }
            Place::Bit((area, address)) if system_relay(area, *address).is_some() => {
                return Err(format!("special_relay_write: {area}{address}"));
            }
            Place::Bit(key) => {
                self.bits.insert(&key.0, key.1, normalized.bit()?.into());
            }
            Place::WordBit(word, bit) => {
                let on = normalized.bit()?;
                match self.word_bit_key(word, *bit, Some(AddressAccess::Write))? {
                    (Some(StorageKey::Word(key)), bit) => self
                        .words
                        .get_or_insert(&key.0, key.1, WordCell::default)
                        .write_bit(bit, on),
                    (Some(StorageKey::Label(key)), _) => {
                        let value = self.labels.word_value_mut(&key);
                        *value = LabelValue::Scalar(Scalar::Int(
                            (value.scalar()?.integer()? & !(1 << bit)) | (i64::from(on) << bit),
                        ));
                        self.functions.write(&key, 1 << bit);
                    }
                    (None, _) => {
                        let before = self.read(word)?.integer()?;
                        self.write(
                            word,
                            Scalar::Int((before & !(1 << bit)) | (i64::from(on) << bit)),
                        )?;
                    }
                }
            }
            Place::Digits((area, address), width) => {
                let pattern = normalized.integer()?;
                check_writable_bit_range(area, *address..=*address + u32::from(*width - 1))?;
                for bit in 0..*width {
                    let part = Arg {
                        place: Place::Bit((area.clone(), address + u32::from(bit))),
                        code: Code::Bool,
                    };
                    self.write(&part, Scalar::Bool((pattern >> bit) & 1 != 0))?;
                }
            }
            Place::Word((area, address)) if arg.code == Code::Real64 => {
                let bits = normalized.long_real()?.to_bits();
                address.checked_add(3).ok_or("device_out_of_range")?;
                self.device_cell(area, *address, 4)?;
                for index in 0..4 {
                    self.words.insert(
                        area,
                        address + index,
                        ((bits >> (16 * index)) as u16).into(),
                    );
                }
            }
            Place::Word(key) => {
                let n = normalized.word_pattern()?;
                self.device_cell(&key.0, key.1, word_count(arg.code))?;
                if arg.code.double() {
                    let next = key.1.checked_add(1).ok_or("device_out_of_range")?;
                    self.words.insert(&key.0, next, ((n >> 16) as u16).into());
                }
                self.words.insert(&key.0, key.1, (n as u16).into());
            }
            Place::MemberWord {
                member,
                storage,
                shift,
            } => {
                let full = Arg {
                    place: Place::Label(member.clone().into()),
                    code: *storage,
                };
                let before = self.read(&full)?.word_pattern()?;
                let incoming = normalized.integer()? & 0xffff;
                let pattern = (before & !(0xffff << shift)) | (incoming << shift);
                let value = if *storage == Code::Real32 {
                    Scalar::Float(Real32::from_bits(pattern as u32)?)
                } else {
                    Scalar::Int(pattern)
                };
                self.write(&full, value)?;
            }
            Place::Label(key) => {
                if let Some([low, high]) = self.packed_array_elements(key, arg.code)? {
                    let pattern = normalized.word_pattern()?;
                    self.functions.write(&low, 0xffff);
                    self.functions.write(&high, 0xffff);
                    self.labels.insert(
                        &low.into(),
                        (
                            LabelValue::Scalar(Scalar::Int(pattern & 0xffff)),
                            Some(Code::Word),
                        ),
                    );
                    self.labels.insert(
                        &high.into(),
                        (
                            LabelValue::Scalar(Scalar::Int((pattern >> 16) & 0xffff)),
                            Some(Code::Word),
                        ),
                    );
                } else {
                    self.labels
                        .insert(key, (LabelValue::Scalar(normalized), Some(arg.code)));
                    self.functions.write(key, u64::MAX);
                }
            }
            Place::Constant(_) => return Err("constant_target".into()),
            Place::TimerCoil(raw) => return Err(format!("unsupported write to a timer or counter coil: {raw}")),
            Place::Formal(index, offset) => {
                return self.write(&self.actual(*index, arg.code, *offset)?, value);
            }
            Place::Buffer(buffer) => {
                let value = if arg.code == Code::Real32 {
                    Scalar::Int(normalized.word_pattern()?)
                } else {
                    normalized
                };
                buffer.write(self, arg.code.double(), value)?;
            }
            Place::Timer(raw, kind) => {
                if kind.counter() {
                    let state = self.timers.entry(raw.clone()).or_default();
                    match normalized {
                        Scalar::Bool(false) => {
                            *state = Timer {
                                counter_on: state.counter_on,
                                ..Timer::default()
                            };
                        }
                        Scalar::Int(value) if !kind.long() && arg.code.single_word() => state.current = value as u16 as u32,
                        Scalar::Int(value) if kind.long() && arg.code.double() => state.current = value as u32,
                        _ => return Err(format!("timer_write: {raw}")),
                    }
                } else if normalized == Scalar::Bool(false) {
                    self.timers.remove(raw);
                } else if let (TimedDevice::Timer, Scalar::Int(value), true) = (*kind, &normalized, arg.code.single_word()) {
                    // The next run of the coil goes on from the value. One at or over the setting becomes the setting there.
                    match self.timers.get_mut(raw) {
                        Some(state) if state.counter_on || *value == 0 => state.current = *value as u16 as u32,
                        None if *value == 0 => {}
                        // What another value does there is not known. A value that the run starts from has a state too.
                        _ => return Err(format!("timer_write: {raw} while its coil is OFF")),
                    }
                } else {
                    return Err(format!("timer_write: {raw}"));
                }
            }
        }
        Ok(())
    }

    /// The words of a STRING label that is assigned to a device.
    fn text_word(&self, arg: &Arg, offset: usize) -> Result<Option<Arg>> {
        let Some(Arg { place: Place::Word((area, first)), .. }) = self.device_alias(arg)? else {
            return Ok(None);
        };
        let address = u32::try_from(offset).ok().and_then(|n| first.checked_add(n)).ok_or("device_out_of_range")?;
        Ok(Some(Arg { place: Place::Word((area, address)), code: Code::Word }))
    }

    /// The declared size of a STRING label that is assigned to a device.
    fn assigned_string_size(&self, arg: &Arg) -> Result<Option<usize>> {
        if self.text_word(arg, 0)?.is_none() {
            return Ok(None);
        }
        let Place::Label(key) = &arg.place else {
            return Err("STRING label required".into());
        };
        let size = gx3sim_ir::alias::assigned(&self.assigned_string_sizes, key).ok_or("size of an assigned STRING is unknown")?;
        Ok(Some(*size as usize))
    }

    /// What a STRING label holds, to tell whether it changes. Its words need not be a text, and a value that is not
    /// known is no error.
    pub(crate) fn text_storage(&self, arg: &Arg) -> Result<TextStorage> {
        if let Some(size) = self.assigned_string_size(arg)? {
            let words = (0..=size / 2).map(|offset| {
                let word = self.text_word(arg, offset)?.ok_or("STRING label required")?;
                self.read_transfer(&word)
            });
            return Ok(TextStorage::Words(words.collect::<Result<_>>()?));
        }
        let Place::Label(key) = &arg.place else {
            return Err("STRING label required".into());
        };
        let value = self.labels.get(key).map_or(LabelValue::Bytes(Vec::new()), |(value, _)| value.clone());
        let head = if matches!(value, LabelValue::Bytes(_)) { self.stored_text_head(arg)?.1 } else { TextHead::default() };
        Ok(TextStorage::Label(value, head))
    }

    pub fn read_text(&self, arg: &Arg) -> Result<Vec<u8>> {
        if let Some(size) = self.assigned_string_size(arg)? {
            let mut text = Vec::new();
            for offset in 0..=size / 2 {
                let word = self.text_word(arg, offset)?.ok_or("STRING label required")?;
                for byte in (self.read(&word)?.integer()? as u16).to_le_bytes() {
                    if byte == 0 {
                        return Ok(text);
                    }
                    if text.len() == size {
                        return Err("string_not_terminated: no NUL within the declared size".into());
                    }
                    text.push(byte);
                }
            }
            return Err("string_not_terminated: no NUL within the declared size".into());
        }
        let Place::Label(key) = &arg.place else {
            return Err("STRING label required".into());
        };
        match self.labels.get(key) {
            Some((LabelValue::Bytes(value), Some(Code::Text))) => Ok(value.clone()),
            Some((LabelValue::Unknown(value), _)) => {
                Err(format!("indeterminate_value_used: {}", value.source))
            }
            None => Ok(Vec::new()),
            _ => Err(format!("type_mismatch: {key} as Ass")),
        }
    }

    /// The memory that a STRING label starts with, whatever its text leaves of it. Behind its declared size lies
    /// another label, which is not known here.
    pub(crate) fn read_text_head(&self, arg: &Arg) -> Result<TextHead> {
        if let Some(size) = self.assigned_string_size(arg)? {
            let mut head = TextHead::default();
            for (offset, bytes) in head.chunks_exact_mut(2).enumerate().take(size / 2 + 1) {
                let word = self.text_word(arg, offset)?.ok_or("STRING label required")?;
                if let Ok(value) = self.read(&word).and_then(|value| value.integer()) {
                    bytes.copy_from_slice(&(value as u16).to_le_bytes().map(Some));
                }
            }
            return Ok(head);
        }
        let Place::Label(key) = &arg.place else {
            return Err("STRING label required".into());
        };
        let (text, mut head) = self.stored_text_head(arg)?;
        if self.string_sizes_unknown {
            return Ok(text_head(&text, None));
        }
        let short = || self.short_strings.get(&label_ids(key.name()).last().map(|(table, row)| format!("_lid/{table}/{row}"))?);
        if let Some(size) = (!self.short_strings.is_empty()).then(short).flatten() {
            head.iter_mut().skip(closed_length(*size as usize)).for_each(|byte| *byte = None);
        }
        Ok(head)
    }

    /// The text of a STRING label without a device and what is kept of its memory, as if it were long enough.
    fn stored_text_head(&self, arg: &Arg) -> Result<(Vec<u8>, TextHead)> {
        let text = self.read_text(arg)?;
        let kept = match &arg.place {
            Place::Label(key) => self.text_heads.get(key.name()).copied(),
            _ => None,
        };
        let head = kept.unwrap_or_else(|| text_head(&text, Some(0)));
        Ok((text, head))
    }

    /// The words that a STRING label of this size takes, as far as the trial knows them.
    pub(crate) fn text_words(&self, arg: &Arg, capacity: usize) -> Result<Vec<Option<u16>>> {
        let mut words = vec![None; capacity / 2 + 1];
        if self.assigned_string_size(arg)?.is_some() {
            for (offset, known) in words.iter_mut().enumerate() {
                let word = self.text_word(arg, offset)?.ok_or("STRING label required")?;
                *known = self.read(&word).and_then(|value| value.integer()).ok().map(|value| value as u16);
            }
        } else {
            for (known, bytes) in words.iter_mut().zip(self.stored_text_head(arg)?.1.chunks_exact(2)) {
                *known = bytes[0].zip(bytes[1]).map(|(low, high)| u16::from_le_bytes([low, high]));
            }
        }
        Ok(words)
    }

    /// The saved program copied the label from one with these words, in a way that need not stop at NUL. Behind the
    /// NUL only what both had alike is known then. In a device that is the whole word, with the NUL if it is there.
    pub(crate) fn settle_behind_text(&mut self, arg: &Arg, source: &[Option<u16>]) -> Result<()> {
        let text = self.read_text(arg)?;
        let now = self.text_words(arg, 2 * source.len().saturating_sub(1))?;
        let differs = |at: &usize| now[*at].is_none() || now[*at] != source[*at];
        if self.assigned_string_size(arg)?.is_some() {
            for offset in (text.len() / 2..source.len()).filter(differs) {
                let word = self.text_word(arg, offset)?.ok_or("STRING label required")?;
                self.write_transfer(&word, TransferValue::Unknown(UnwrittenValue::whole("behind the NUL of a copied STRING")))?;
            }
        } else if let Place::Label(key) = &arg.place {
            let mut head = self.stored_text_head(arg)?.1;
            for at in text.len() + 1..head.len().min(2 * source.len()) {
                if differs(&(at / 2)) {
                    head[at] = None;
                }
            }
            self.keep_text_head(key.name().to_owned(), head);
        }
        Ok(())
    }

    fn keep_text_head(&mut self, key: String, head: TextHead) {
        let behind = head.iter().skip_while(|byte| !matches!(byte, Some(0)));
        if behind.clone().all(|byte| *byte == Some(0)) {
            self.text_heads.remove(&key);
        } else {
            self.text_heads.insert(key, head);
        }
    }

    /// For a checkpoint, if there is a text that a later version could not tell from one of an earlier version.
    pub(crate) fn saved_text_heads(&self) -> Option<&BTreeMap<String, TextHead>> {
        self.labels.ordered().any(|(_, (value, _))| matches!(value, LabelValue::Bytes(_))).then_some(&self.text_heads)
    }

    /// An earlier version did not save what lies behind a text.
    pub(crate) fn restore_text_heads(&mut self, saved: Option<BTreeMap<String, TextHead>>) {
        self.text_heads = saved.unwrap_or_else(|| {
            let texts = self.labels.ordered().filter_map(|(key, (value, _))| match value {
                LabelValue::Bytes(text) => Some((key.clone(), text_head(text, None))),
                _ => None,
            });
            texts.collect()
        });
    }

    pub fn copy_text_with_limit(&mut self, from: &Arg, to: &Arg, capacity: usize) -> Result<()> {
        let Place::Label(key) = &from.place else {
            return Err("STRING label required".into());
        };
        let unassigned = self.text_word(from, 0)?.is_none() && self.text_word(to, 0)?.is_none();
        if let Some((LabelValue::Unknown(value), Some(Code::Text))) = self.labels.get(key).filter(|_| unassigned) {
            return self.write_transfer(to, TransferValue::Unknown(value.clone()));
        }
        let value = self.read_text(from)?;
        self.write_text_with_limit(to, value, capacity)
    }

    pub fn write_text_with_limit(&mut self, arg: &Arg, bytes: Vec<u8>, capacity: usize) -> Result<()> {
        let assigned = self.assigned_string_size(arg)?;
        let Place::Label(key) = &arg.place else {
            return Err("STRING label required".into());
        };
        if bytes.len() > assigned.map_or(capacity, |size| size.min(capacity)) {
            return Err(format!("string_too_long: {key}"));
        }
        if bytes.contains(&0) {
            return Err("type_mismatch: NUL in STRING".into());
        }
        if assigned.is_some() {
            // Up to the word with NUL. The words behind it stay.
            for offset in 0..=bytes.len() / 2 {
                let byte = |at: usize| bytes.get(at).copied().unwrap_or(0);
                let word = u16::from_le_bytes([byte(2 * offset), byte(2 * offset + 1)]);
                let target = self.text_word(arg, offset)?.ok_or("STRING label required")?;
                self.write(&target, Scalar::Int(word.into()))?;
            }
            return Ok(());
        }
        let before = match self.labels.get(key) {
            None => [Some(0); 12],
            Some((LabelValue::Bytes(text), _)) => {
                self.text_heads.get(key.name()).copied().unwrap_or_else(|| text_head(text, Some(0)))
            }
            Some(_) => TextHead::default(),
        };
        // Up to the word with NUL, as above.
        let mut head = text_head(&bytes, None);
        let closed = closed_length(bytes.len()).min(head.len());
        head[closed..].copy_from_slice(&before[closed..]);
        self.keep_text_head(key.name().to_owned(), head);
        self.labels
            .insert(key, (LabelValue::Bytes(bytes), Some(Code::Text)));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The words are those that the CPU simulator of GX Works3 showed for 'AbCdE'.
    #[test]
    fn a_string_label_with_a_device_lies_in_its_words() {
        let mut memory = Memory::default();
        memory.label_device_aliases.insert("_lid/1/1".into(), ("D".into(), 1500));
        memory.assigned_string_sizes.insert("_lid/1/1".into(), 10);
        let text = |raw| Arg::parse(raw, "Ass", true).unwrap();
        let word = |n: u32| Arg::parse(&format!("D{n}"), "A16u", true).unwrap();
        let words = |memory: &Memory| (1500..1504).map(|n| memory.read(&word(n)).unwrap().integer().unwrap()).collect::<Vec<_>>();
        let assigned = text("l{id=_lid/1/1}");
        memory.write(&word(1503), Scalar::Int(7)).unwrap();
        memory.write_text_with_limit(&assigned, b"AbCdE".to_vec(), 10).unwrap();
        assert_eq!(words(&memory), [25153, 25667, 69, 7]);
        assert_eq!(memory.read_text(&assigned).unwrap(), b"AbCdE");
        // NUL takes a word of its own after an even number of bytes.
        memory.write_text_with_limit(&assigned, b"Ab".to_vec(), 10).unwrap();
        assert_eq!(words(&memory), [25153, 0, 69, 7]);
        // What the program writes into the devices is the text.
        memory.write(&word(1500), Scalar::Int(0x0058)).unwrap();
        let plain = text("l{id=_lid/1/2}");
        memory.copy_text_with_limit(&assigned, &plain, 10).unwrap();
        assert_eq!(memory.read_text(&plain).unwrap(), b"X");
        assert!(memory.write_text_with_limit(&assigned, vec![b'a'; 11], 10).unwrap_err().starts_with("string_too_long"));
        // The size holds even if the caller allows more, and the word behind the label stays.
        memory.write(&word(1506), Scalar::Int(7)).unwrap();
        assert!(memory.write_text_with_limit(&assigned, vec![b'a'; 11], 255).unwrap_err().starts_with("string_too_long"));
        memory.write_text_with_limit(&assigned, vec![b'a'; 10], 255).unwrap();
        assert_eq!(memory.read_text(&assigned).unwrap(), [b'a'; 10]);
        assert_eq!([1505, 1506].map(|n| memory.read(&word(n)).unwrap()), [Scalar::Int(0), Scalar::Int(7)]);
        // A program that writes the devices can take the NUL away.
        memory.write(&word(1505), Scalar::Int(0x41)).unwrap();
        assert!(memory.read_text(&assigned).unwrap_err().starts_with("string_not_terminated"));
        assert!(memory.copy_text_with_limit(&assigned, &plain, 255).is_err());
        assert_eq!(memory.read_text(&plain).unwrap(), b"X");
        // An odd size ends within a word.
        memory.assigned_string_sizes.insert("_lid/1/1".into(), 5);
        memory.write(&word(1503), Scalar::Int(7)).unwrap();
        memory.write_text_with_limit(&assigned, b"AbCdE".to_vec(), 255).unwrap();
        assert_eq!(words(&memory), [25153, 25667, 69, 7]);
        memory.write(&word(1502), Scalar::Int(0x4545)).unwrap();
        assert!(memory.read_text(&assigned).unwrap_err().starts_with("string_not_terminated"));
        // The last words of the address space.
        memory.label_device_aliases.insert("_lid/1/1".into(), ("D".into(), u32::MAX - 2));
        memory.write_text_with_limit(&assigned, b"AbCdE".to_vec(), 255).unwrap();
        assert_eq!(memory.read_text(&assigned).unwrap(), b"AbCdE");
    }

    /// GX Works3: after '   555' the memory of '12' is '12', two NUL and '55'.
    #[test]
    fn a_short_text_leaves_what_an_earlier_one_wrote_behind_it() {
        let mut memory = Memory::default();
        let [text, small, fresh] = ["l{id=_lid/1/1}", "l{id=_lid/1/2}", "l{id=_lid/1/3}"].map(|raw| Arg::parse(raw, "Ass", true).unwrap());
        let head = |memory: &Memory, arg: &Arg| memory.read_text_head(arg).unwrap();
        let known = |bytes: &[u8]| -> TextHead { std::array::from_fn(|at| Some(bytes.get(at).copied().unwrap_or(0))) };
        assert_eq!(head(&memory, &fresh), known(b""));
        for (value, expected) in [(&b"   555"[..], &b"   555"[..]), (b"12", b"12\0\x0055"), (b"123", b"123\x0055"), (b"", b"\0\x003\x0055")] {
            memory.write_text_with_limit(&text, value.to_vec(), 32).unwrap();
            assert_eq!(head(&memory, &text), known(expected), "{value:?}");
            assert_eq!(memory.read_text(&text).unwrap(), value);
        }
        // Another label lies behind the words of STRING[2], before the first write too, and whatever limit the writer has.
        memory.short_strings.insert("_lid/1/2".into(), 2);
        let element = Arg::parse(&element_key("_lid/1/2", 3), "Ass", true).unwrap();
        for label in [&small, &element] {
            assert_eq!(head(&memory, label)[..5], [Some(0), Some(0), Some(0), Some(0), None]);
            for limit in [2, 255] {
                memory.write_text_with_limit(label, b"12".to_vec(), limit).unwrap();
                assert_eq!(head(&memory, label), text_head(b"12", None));
            }
        }
        // What a value that is not known leaves is not known.
        memory.write_transfer(&text, TransferValue::Unknown(UnwrittenValue::whole("EN"))).unwrap();
        memory.write_text_with_limit(&text, b"12".to_vec(), 32).unwrap();
        assert_eq!(head(&memory, &text), text_head(b"12", None));
        memory.write_text_with_limit(&text, b"            ".to_vec(), 32).unwrap();
        memory.write_text_with_limit(&text, b"12".to_vec(), 32).unwrap();
        assert_eq!(head(&memory, &text), known(b"12\0\0        "));
        // With a device the words are the memory.
        memory.label_device_aliases.insert("_lid/1/3".into(), ("D".into(), 250));
        memory.assigned_string_sizes.insert("_lid/1/3".into(), 8);
        memory.write_text_with_limit(&fresh, b"   555".to_vec(), 8).unwrap();
        memory.write_text_with_limit(&fresh, b"12".to_vec(), 8).unwrap();
        assert_eq!(head(&memory, &fresh)[..10], known(b"12\0\x0055")[..10]);
        assert_eq!(head(&memory, &fresh)[10..], [None, None]);
        // The words in front are read without the NUL, and without one that is not known.
        let word = |n: u32| Arg::parse(&format!("D{n}"), "A16u", true).unwrap();
        (250..255).for_each(|n| memory.write(&word(n), Scalar::Int(0x3131)).unwrap());
        memory.write_transfer(&word(253), TransferValue::Unknown(UnwrittenValue::whole("EN"))).unwrap();
        assert!(memory.read_text(&fresh).is_err());
        let one = Some(b'1');
        assert_eq!(head(&memory, &fresh), [one, one, one, one, one, one, None, None, one, one, None, None]);
        // A state of an earlier version does not say what lies behind a text.
        let saved = memory.saved_text_heads().cloned();
        assert!(saved.is_some());
        memory.restore_text_heads(saved);
        assert_eq!(head(&memory, &text), known(b"12\0\0        "));
        memory.restore_text_heads(None);
        assert_eq!(head(&memory, &text), text_head(b"12", None));
    }

    /// After a value that is not known, a short text has nothing known behind it, with a device too.
    #[test]
    fn an_unknown_string_is_unknown_in_all_its_words() {
        let mut memory = Memory::default();
        memory.label_device_aliases.insert("_lid/1/1".into(), ("D".into(), 100));
        memory.assigned_string_sizes.insert("_lid/1/1".into(), 10);
        let text = Arg::parse("l{id=_lid/1/1}", "Ass", true).unwrap();
        let behind = Arg::parse("D106", "A16u", true).unwrap();
        memory.write(&behind, Scalar::Int(7)).unwrap();
        memory.write_text_with_limit(&text, b"   5555555".to_vec(), 10).unwrap();
        memory.write_transfer(&text, TransferValue::Unknown(UnwrittenValue::whole("EN"))).unwrap();
        assert_eq!(memory.read_text(&text), Err("indeterminate_value_used: EN".into()));
        assert_eq!(memory.read_text_head(&text).unwrap(), TextHead::default());
        assert_eq!(memory.read(&behind).unwrap(), Scalar::Int(7));
        memory.write_text_with_limit(&text, b"12".to_vec(), 10).unwrap();
        assert_eq!(memory.read_text(&text).unwrap(), b"12");
        assert_eq!(memory.read_text_head(&text).unwrap(), text_head(b"12", None));
    }

    /// The program can write a byte into the word of the NUL.
    #[test]
    fn a_copied_array_takes_the_byte_beside_the_nul_as_unknown() {
        for beside in [0, 0x35] {
            let mut memory = Memory::default();
            for (label, device) in [("_lid/1/1", 100), ("_lid/1/2", 200)] {
                memory.label_device_aliases.insert(label.into(), ("D".into(), device));
                memory.assigned_string_sizes.insert(label.into(), 10);
            }
            let [source, assigned, plain] = ["l{id=_lid/1/1}", "l{id=_lid/1/2}", "l{id=_lid/1/3}"].map(|raw| Arg::parse(raw, "Ass", true).unwrap());
            for (n, value) in [(100, 0x3231), (101, beside << 8)].into_iter().chain((102..106).chain(200..206).map(|n| (n, 0))) {
                memory.write(&Arg::parse(&format!("D{n}"), "A16u", true).unwrap(), Scalar::Int(value)).unwrap();
            }
            let words = memory.text_words(&source, 10).unwrap();
            for target in [&assigned, &plain] {
                memory.write_text_with_limit(target, b"12".to_vec(), 10).unwrap();
                memory.settle_behind_text(target, &words).unwrap();
            }
            let known = (beside == 0).then_some(0);
            assert_eq!(memory.read_text_head(&plain).unwrap(), std::array::from_fn(|at| if at == 3 { known } else { text_head(b"12", Some(0))[at] }));
            assert_eq!(memory.read_text(&plain).unwrap(), b"12");
            assert_eq!(memory.read_text_head(&assigned).unwrap()[..6], [Some(b'1'), Some(b'2'), known, known, Some(0), Some(0)]);
            assert_eq!(memory.read_text(&assigned).is_ok(), beside == 0);
        }
    }

    /// The IR of an earlier version does not say which STRING is short, so nothing behind a text is known.
    #[test]
    fn an_earlier_ir_gives_no_bytes_behind_a_text() {
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/relay.json");
        let mut doc = gx3sim_ir::read_ir(fixture).unwrap();
        assert!(doc.short_strings.is_none());
        let text = Arg::parse("l{id=_lid/91/1}", "Ass", true).unwrap();
        for (short, rest) in [(None, None), (Some(BTreeMap::new()), Some(0)), (Some([("_lid/91/1".to_owned(), 2)].into()), None)] {
            doc.short_strings = short;
            let mut cpu = crate::Engine::new(&doc).unwrap();
            cpu.scan().unwrap();
            // A restored state follows the IR as well.
            let mut restored = crate::Engine::import_end(&doc, &cpu.export_end().unwrap()).unwrap();
            for memory in [&mut cpu.state.memory, &mut restored.state.memory] {
                let head = |memory: &Memory| memory.read_text_head(&text).unwrap();
                // Of an empty text the NUL has one word, and '12' has another for it.
                assert_eq!((head(memory)[1], head(memory)[4]), (Some(0), rest));
                for (value, limit) in [(&b"12"[..], 2), (b"12", 255)] {
                    memory.write_text_with_limit(&text, value.to_vec(), limit).unwrap();
                    assert_eq!(head(memory), text_head(b"12", rest));
                }
            }
        }
    }

    /// An array of STRING is copied whole or up to each NUL: only what both had alike is known behind the text.
    #[test]
    fn a_copied_array_leaves_only_common_words_behind_its_texts() {
        for assigned in [false, true] {
            let mut memory = Memory::default();
            let [source, target] = ["l{id=_lid/1/1}", "l{id=_lid/1/2}"].map(|raw| Arg::parse(raw, "Ass", true).unwrap());
            if assigned {
                memory.label_device_aliases.insert("_lid/1/2".into(), ("D".into(), 100));
                memory.assigned_string_sizes.insert("_lid/1/2".into(), 10);
            }
            let write = |memory: &mut Memory, arg: &Arg, text: &[u8]| memory.write_text_with_limit(arg, text.to_vec(), 10).unwrap();
            if assigned {
                write(&mut memory, &target, b"          ");
            }
            for (earlier, rest) in [(&b"   666"[..], [None, None]), (b"   555", [Some(b'5'); 2])] {
                for (arg, text) in [(&source, &b"   555"[..]), (&source, b"12"), (&target, earlier)] {
                    write(&mut memory, arg, text);
                }
                let words = memory.text_words(&source, 10).unwrap();
                write(&mut memory, &target, b"12");
                let before = memory.text_storage(&target).unwrap();
                memory.settle_behind_text(&target, &words).unwrap();
                assert_eq!(memory.read_text(&target).unwrap(), b"12");
                assert_eq!(memory.read_text_head(&target).unwrap()[4..6], rest, "{assigned}");
                // Another argument of the call would see the difference.
                if rest[0].is_none() {
                    assert_ne!(memory.text_storage(&target).unwrap(), before);
                }
            }
        }
    }

    #[test]
    fn a_checkpoint_keeps_the_numbers_of_the_places() {
        let number = |place: &Place| bincode::serialize(place).unwrap()[..4].to_vec();
        assert_eq!(number(&Place::Label("_lid/1/1".into())), [9, 0, 0, 0]);
        assert_eq!(number(&Place::Timer("T0".into(), TimedDevice::Timer)), [11, 0, 0, 0]);
        assert_eq!(number(&Place::Formal(0, None)), [13, 0, 0, 0]);
        assert_eq!(number(&Place::Constant(Scalar::Int(0))), [14, 0, 0, 0]);
        assert_eq!(number(&Place::TimerCoil("T0".into())), [15, 0, 0, 0]);
    }

    #[test]
    fn a_checkpoint_with_an_assigned_string_apart_from_its_devices_is_refused() {
        let mut initial = Memory::default();
        let mut saved = Memory::default();
        let text = Arg::parse("l{id=_lid/1/1}", "Ass", true).unwrap();
        saved.write_text_with_limit(&text, b"A".to_vec(), 10).unwrap();
        assert!(saved.check_assigned_strings(&initial).is_ok());
        initial.label_device_aliases.insert("_lid/1/1".into(), ("D".into(), 1500));
        initial.assigned_string_sizes.insert("_lid/1/1".into(), 10);
        assert!(saved.check_assigned_strings(&initial).unwrap_err().starts_with("checkpoint of an earlier version"));
        assert!(Memory::default().check_assigned_strings(&initial).is_ok());
    }

    #[test]
    fn a_saved_word_device_is_matched_by_its_address() {
        for (saved, name, same) in [
            ("d{s=D:a=50:vt=nn}", "D50", true),
            ("d{s=W:a=26:vt=nn}", "W1A", true),
            ("d{s=D:a=50:vt=nn}", "D51", false),
            ("d{s=D:a=50:vt=nn}", "W50", false),
            ("d{s=M:a=50:vt=nn}", "M50", false),
            ("l{id=_lid/1/2}", "D50", false),
        ] {
            assert_eq!(super::is_saved_word(saved, name), same, "{saved} {name}");
        }
    }

    #[test]
    fn disabled_fun_results_keep_piece_identity_and_survive_partial_overwrites() {
        let mut mem = Memory::default();
        let arg = |raw, code| Arg::parse(raw, code, true).unwrap();
        let unknown = |reason| TransferValue::Unknown(UnwrittenValue::whole(reason));
        mem.write_transfer(&arg("D10", "Ar32"), unknown("MUX selector out of range"))
            .unwrap();
        let high = mem.read_transfer(&arg("D11", "A16")).unwrap();
        mem.write_transfer(&arg("D12", "A16"), high).unwrap();
        let bit = arg("M10", "Abl");
        mem.write_transfer(&bit, unknown("WORD_TO_BOOL_E EN is FALSE"))
            .unwrap();
        assert!(mem.read(&bit).is_err());
        assert!(!mem.device_snapshot().bit(&("M".into(), 10)));
        assert_eq!(mem.device_snapshot().word(&("D".into(), 10)).unwrap(), 0);
        // DeviceMemory.end_digest over these same typed writes and transfers.
        assert_eq!(
            mem.digest(),
            "c635bee5f7cd8dc4de557216b373f1faf6753ab2d21becc4425d1c16e71d27a7"
        );
        mem.write(
            &arg("M{b=d{s=D:a=10:vt=nn}:m=c{s=Dots:v=1}}", "Abl"),
            Scalar::Bool(true),
        )
        .unwrap();
        mem.write(&bit, Scalar::Bool(false)).unwrap();
        assert_eq!(
            mem.digest(),
            "4c75dae843f76aeb6ef34360026d317c0fc004ff95828bc825e9fef64c860b24"
        );
    }

    #[test]
    fn plain_transfers_preserve_written_output_bits_and_the_unknown_source() {
        let mut memory = Memory::default();
        let arg = |raw: &str, code: &str| Arg::parse(raw, code, true).unwrap();
        let bit = |raw, number| {
            arg(
                &format!("M{{b=l{{id={raw}}}:m=c{{s=Dots:v={number}}}}}"),
                "Abl",
            )
        };
        let layout = Arc::new(FunctionLayout::new("10", &[]));
        memory
            .with_function_scope(|memory| {
                memory.call_function(&layout, |memory| {
                    memory.write(&bit("_lid/10/4", 4), Scalar::Bool(true))
                })?;
                let partial = memory.read_transfer(&arg("_lid/10/4", "A16"))?;
                memory.write_transfer(&arg("_lid/20/1", "A16"), partial.clone())?;
                memory.write_transfer(&arg("D21", "A16"), partial)?;
                assert_eq!(memory.read(&bit("_lid/20/1", 4))?, Scalar::Bool(true));
                assert!(memory.read(&bit("_lid/20/1", 11)).is_err());
                let unknown_bit = memory.read_transfer(&bit("_lid/20/1", 11))?;
                memory.write_transfer(&arg("_lid/20/2", "Abl"), unknown_bit)?;
                Ok(())
            })
            .unwrap();
        // Python DeviceMemory.end_digest for these same label/device writes.
        assert_eq!(
            memory.digest(),
            "0fea314d78b453d7feaa0963640b837bb8641336c3eb2b0fb1536b2954cc5504"
        );
        for number in (0..16).filter(|n| *n != 4) {
            assert!(memory.read(&arg("D21", "A16")).is_err());
            let raw = format!("M{{b=d{{s=D:a=21:vt=nn}}:m=c{{s=Dots:v={number}}}}}");
            memory
                .write(&arg(&raw, "Abl"), Scalar::Bool(false))
                .unwrap();
        }
        assert_eq!(memory.read(&arg("D21", "A16")).unwrap(), Scalar::Int(16));
    }

    #[test]
    fn scalar_member_blocks_stop_at_a_different_type_or_a_missing_row() {
        let labels = gx3sim_ir::LabelShapes {
            declarations: [
                ("_lid/30/-1".into(), (Some(2), vec![])),
                ("_lid/30/1".into(), (Some(2), vec![])),
                ("_lid/30/2".into(), (Some(2), vec![])),
                ("_lid/30/3".into(), (Some(4), vec![])),
                ("_lid/30/5".into(), (Some(4), vec![])),
                ("_lid/90/1".into(), (Some(2), vec![])),
            ]
            .into(),
            fb_tables: vec!["30".into()],
            member_locations: vec![],
            member_at: vec![],
        };
        let owner = member_key("_lid/10/3", "_lid/20/7");
        let mut memory = Memory::default();
        for (first, second) in [
            ("_lid/30/1".into(), "_lid/30/2".into()),
            (
                member_key(&owner, "_lid/30/1"),
                member_key(&owner, "_lid/30/2"),
            ),
        ] {
            let block = Arg::word_block(&first, "A16", true, &labels).unwrap();
            assert!(block.check_member_count(0).is_err());
            assert!(block.check_member_count(2).is_ok());
            memory
                .write(&block.word_at(1).unwrap(), Scalar::Int(123))
                .unwrap();
            assert_eq!(memory.labels[&second].0.scalar().unwrap(), Scalar::Int(123));
            assert!(block.word_at(2).is_err());
        }
        let gap = Arg::word_block("_lid/30/3", "A16", false, &labels).unwrap();
        assert!(gap.word_at(1).is_err());
        for raw in ["_lid/30/-1", "_lid/90/1"] {
            assert!(Arg::word_block(raw, "A16", false, &labels).is_err());
        }
    }

    #[test]
    fn structures_in_arrays_inside_structures_are_separate_cells_in_st_only() {
        let labels: gx3sim_ir::LabelShapes = serde_json::from_value(serde_json::json!({
            "declarations": {}, "fb_tables": [], "member_locations": [], "member_at": []
        }))
        .unwrap();
        let at = |base: &str, i: i32| format!("A{{a={base}:i=[c{{s=K_1:v={i}:t={i}:si=s}}]}}");
        let member = |base: &str, id: &str| format!("I{{b={base}:m=pl{{id={id}}}}}");
        // STORE[i].TRACK[j].PX, and Kept[j].PX of two instances of an FB.
        let track = |i, j| member(&at(&member(&at("l{id=_lid/1/1}", i), "_lid/20/6"), j), "_lid/30/1");
        let kept = |unit: i32, j| {
            let own = member_key(&format!("_lid/1/{unit}"), "_lid/40/4");
            member(&at(&format!("l{{id={own}}}"), j), "_lid/30/1")
        };
        let cells = [track(0, 1), track(0, 2), track(1, 1), track(1, 2), kept(8, 0), kept(8, 1), kept(9, 0)];
        let mut memory = Memory::default();
        for (value, raw) in (1..).zip(&cells) {
            memory.write(&Arg::parse(raw, "A16s", true).unwrap(), Scalar::Int(value)).unwrap();
        }
        for (value, raw) in (1..).zip(&cells) {
            assert_eq!(memory.read(&Arg::parse(raw, "A16s", false).unwrap()).unwrap(), Scalar::Int(value), "{raw}");
            assert!(Arg::for_ld(raw, "A16s", false, &labels).is_err(), "{raw}");
        }
        // An index that is not a constant has no cell of its own.
        let moving = track(1, 2).replace("c{s=K_1:v=2:t=2:si=s}", "l{id=_lid/1/2}");
        assert!(Arg::parse(&moving, "A16s", false).is_err());
    }

    /// `Inst.Item.ID`, `Inst.Item.SLOT[1]` and `Inst.List[1].ID` of a caller are the cells that the body of the FB writes.
    #[test]
    fn a_structure_in_an_fb_instance_has_the_same_cells_inside_and_outside() {
        let own = "I{b=l{id=_lid/10/1}:m=l{id=_lid/20/2}}";
        let element = |base: &str| format!("A{{a={base}:i=[c{{s=K_1:v=1:t=1:si=s}}]}}");
        let member = |base: &str| format!("I{{b={base}:m=pl{{id=_lid/30/1}}}}");
        let paths: [fn(&dyn Fn(&str) -> String, &dyn Fn(&str) -> String, &str) -> String; 5] = [
            |_, element, base| element(base),
            |member, _, base| member(base),
            |member, _, base| member(&member(base)),
            |member, element, base| element(&member(base)),
            |member, element, base| member(&element(base)),
        ];
        for path in paths {
            let cell = |base: &str| {
                let raw = path(&member, &element, base);
                Arg::parse(&raw, "A16s", false).unwrap().label_name().unwrap().to_owned()
            };
            assert_eq!(cell(own), cell(&format!("l{{id={own}}}")));
            assert!(cell(own).contains("l{id=I{"));
        }
        // The member of a structure that is no FB stays as it is.
        let plain = member(&member("l{id=_lid/10/1}"));
        assert_eq!(member_name(&plain), plain);
    }

    /// GX Works3 saves `MOV Inst.Nums[2] D503` of a ladder with the member itself as the base. Its CPU simulator showed
    /// the value that the body of the FB gave to the element of that instance.
    #[test]
    fn a_ladder_reads_a_constant_element_of_an_array_in_an_fb_instance() {
        let labels: gx3sim_ir::LabelShapes = serde_json::from_value(serde_json::json!({
            "declarations": {
                "_lid/20/1": [4, [[0, 3]]], "_lid/20/2": [5, [[-1, 3]]], "_lid/20/3": [6, [[0, 3]]],
                "_lid/20/4": [4, [[0, 2], [0, 2]]], "_lid/20/5": [99, [[0, 3]]], "_lid/20/6": [1, [[0, 3]]]
            },
            "fb_tables": [], "member_locations": [], "member_at": []
        }))
        .unwrap();
        let at = |i: i32| format!("c{{s=K_1:v={i}:t={i}:si=s}}");
        let own = |unit: i32, row: i32| format!("I{{b=l{{id=_lid/10/{unit}}}:m=l{{id=_lid/20/{row}}}}}");
        let outside = |unit, row, index: &str| format!("A{{a={}:i=[{index}]}}", own(unit, row));
        let body = |unit, row, i| format!("A{{a=l{{id={}}}:i=[{}]}}", own(unit, row), at(i));
        let mut memory = Memory::default();
        for (unit, value) in [(1, 41), (2, 42)] {
            memory.write(&Arg::parse(&body(unit, 1, 2), "A16s", true).unwrap(), Scalar::Int(value)).unwrap();
            memory.write(&Arg::parse(&body(unit, 2, -1), "A32s", true).unwrap(), Scalar::Int(value + 70_000)).unwrap();
        }
        for (unit, value) in [(1, 41), (2, 42)] {
            for code in ["A16", "A16s", "A16u"] {
                let nums = Arg::for_ld(&outside(unit, 1, &at(2)), code, false, &labels).unwrap();
                assert_eq!(memory.read(&nums), Ok(Scalar::Int(value)), "{code}");
            }
            let longs = Arg::for_ld(&outside(unit, 2, &at(-1)), "A32s", false, &labels).unwrap();
            assert_eq!(memory.read(&longs), Ok(Scalar::Int(value + 70_000)));
        }
        assert!(Arg::for_ld(&outside(1, 3, &at(1)), "Ar32", false, &labels).is_ok());
        let two = format!("{}:{}", at(0), at(1));
        for (row, index, code, target) in [
            (1, at(2), "A16s", true),
            (1, at(3), "A16s", false),
            (1, at(-1), "A16s", false),
            (1, at(1), "A32s", false),
            (1, at(1), "Ar32", false),
            (2, at(0), "A16s", false),
            (3, at(1), "A32", false),
            (1, "l{id=_lid/10/9}".to_owned(), "A16s", false),
            (1, "d{s=Z:a=1:vt=nn}".to_owned(), "A16s", false),
            (4, two, "A16s", false),
            (5, at(1), "A16s", false),
        ] {
            let raw = outside(1, row, &index);
            let error = Arg::for_ld(&raw, code, target, &labels).err().unwrap_or_else(|| panic!("accepted {raw} {code}"));
            assert!(error.starts_with("unsupported LD label shape"), "{error}");
        }
        // A block that starts at the element is another form.
        assert!(Arg::word_block(&outside(1, 1, &at(1)), "A16", false, &labels).is_err());
    }

    #[test]
    fn nested_own_members_preserve_the_complete_owner_path() {
        let mut memory = Memory::default();
        for (top, value) in [(1, 1.25), (2, 2.5)] {
            let child = member_key(&format!("_lid/10/{top}"), "_lid/20/3");
            let raw = member_key(&child, "_lid/30/1");
            assert_eq!(member_fields(&raw), Some((child.as_str(), "_lid/30/1")));
            assert!(
                member_fields(&raw.replace(":m=l{id=_lid/30/1", ":m=pl{id=_lid/30/1")).is_none()
            );
            let real = Arg::parse(&raw, "Ar64", true).unwrap();
            memory.write(&real, Scalar::LongReal(value)).unwrap();
        }
        for (top, value) in [(1, 1.25), (2, 2.5)] {
            let child = member_key(&format!("_lid/10/{top}"), "_lid/20/3");
            let real = Arg::parse(&member_key(&child, "_lid/30/1"), "Ar64", false).unwrap();
            assert_eq!(memory.read(&real).unwrap(), Scalar::LongReal(value));
        }
    }

    #[test]
    fn a_low_word_transfer_keeps_only_known_bits_in_that_word() {
        let key = "_lid/10/1";
        let mut memory = Memory::default();
        let source = Arg::parse(key, "A32", true).unwrap();
        memory
            .write_transfer(
                &source,
                TransferValue::Unknown(UnwrittenValue {
                    source: key.into(),
                    mask: 0x10006,
                    bits: 0x10002,
                }),
            )
            .unwrap();
        let low = Memory::scalar_word(key.into(), Code::Double, 0, Code::Word);
        assert_eq!(
            memory.read_transfer(&low).unwrap(),
            TransferValue::Unknown(UnwrittenValue {
                source: key.into(),
                mask: 0x0006,
                bits: 0x0002,
            })
        );
    }

    #[test]
    fn bool_array_member_cells_keep_their_owner_member_and_declared_index() {
        let labels = gx3sim_ir::LabelShapes {
            declarations: ["_lid/20/4", "_lid/20/5"]
                .map(|key| (key.into(), (Some(1), vec![(-1, 2)])))
                .into(),
            fb_tables: vec![],
            member_locations: vec![],
            member_at: vec![],
        };
        let raw = |owner, member, i| {
            let base = format!("I{{b=l{{id=_lid/10/{owner}}}:m=pl{{id=_lid/20/{member}}}}}");
            format!("A{{a={base}:i=[c{{s=K_1:v={i}:t={i}:si=s}}]}}")
        };
        let mut memory = Memory::default();
        let written = raw(1, 4, -1);
        memory
            .write(
                &Arg::for_ld(&written, "Abl", true, &labels).unwrap(),
                Scalar::Bool(true),
            )
            .unwrap();
        for (key, value) in [
            (written.clone(), true),
            (raw(2, 4, -1), false),
            (raw(1, 5, -1), false),
            (raw(1, 4, 0), false),
        ] {
            let arg = Arg::for_ld(&key, "Abl", false, &labels).unwrap();
            assert_eq!(memory.read(&arg).unwrap(), Scalar::Bool(value));
        }
        assert!(Arg::for_ld(&written, "A16", false, &labels).is_err());
        for key in [
            raw(1, 4, -2),
            raw(1, 4, 1),
            raw(1, 6, 0),
            written.replace("t=-1", "t=1"),
        ] {
            assert!(Arg::for_ld(&key, "Abl", false, &labels).is_err());
        }
    }

    #[test]
    fn z_indexed_bool_array_selects_the_declared_element_on_each_access() {
        let base = "_lid/30/14";
        let labels = gx3sim_ir::LabelShapes {
            declarations: [(base.into(), (Some(1), vec![(-1, 3)]))].into(),
            fb_tables: vec![],
            member_locations: vec![],
            member_at: vec![],
        };
        let raw = format!("A{{a=l{{id={base}}}:i=[d{{s=Z:a=0:vt=nn}}]}}");
        let indexed = Arg::for_ld(&raw, "Abl", true, &labels).unwrap();
        let mut mem = Memory::default();
        let z = Arg::parse("Z0", "A16s", true).unwrap();
        mem.write(&indexed, Scalar::Bool(true)).unwrap();
        mem.write(&z, Scalar::Int(-1)).unwrap();
        assert_eq!(mem.read(&indexed).unwrap(), Scalar::Bool(false));
        let first = Arg::parse(&element_key(base, 0), "Abl", false).unwrap();
        assert_eq!(mem.read(&first).unwrap(), Scalar::Bool(true));
        let lower = Arg::parse(&element_key(base, -1), "Abl", true).unwrap();
        mem.write(&lower, Scalar::Bool(true)).unwrap();
        assert_eq!(mem.read(&indexed).unwrap(), Scalar::Bool(true));
        mem.write(&z, Scalar::Int(2)).unwrap();
        assert!(mem
            .write(&indexed, Scalar::Bool(false))
            .unwrap_err()
            .contains("address_out_of_range"));
        assert_eq!(mem.read(&first).unwrap(), Scalar::Bool(true));
        assert!(Arg::for_ld(&raw, "A16", false, &labels).is_err());
        assert!(Arg::for_ld(&raw.replace("s=Z:", "s=D:"), "Abl", false, &labels).is_err());
    }

    #[test]
    fn structure_array_members_share_cells_between_constant_and_z_indexes() {
        let store = "_lid/50/1";
        let labels = gx3sim_ir::LabelShapes {
            declarations: [
                (store.into(), (Some(99), vec![(0, 3)])),
                ("_lid/60/1".into(), (Some(4), vec![])),
                ("_lid/60/2".into(), (Some(1), vec![])),
                ("_lid/60/3".into(), (Some(5), vec![])),
            ]
            .into(),
            fb_tables: vec![],
            member_locations: vec![],
            member_at: vec![],
        };
        let member = |index: &str, leaf: u8| {
            format!("I{{b=A{{a=l{{id={store}}}:i=[{index}]}}:m=pl{{id=_lid/60/{leaf}}}}}")
        };
        let constant = |i: i16| format!("c{{s=K_1:v={i}:t={i}:si=s}}");
        let z0 = "d{s=Z:a=0:vt=nn}";
        let id1 = Arg::for_ld(&member(&constant(1), 1), "A16s", true, &labels).unwrap();
        let id2 = Arg::for_ld(&member(&constant(2), 1), "A16s", false, &labels).unwrap();
        let id_z = Arg::for_ld(&member(z0, 1), "A16s", true, &labels).unwrap();
        let z = Arg::parse("Z0", "A16s", true).unwrap();
        let mut mem = Memory::default();
        mem.write(&id1, Scalar::Int(123)).unwrap();
        mem.write(&z, Scalar::Int(1)).unwrap();
        assert_eq!(mem.read(&id_z).unwrap(), Scalar::Int(123));
        mem.write(&z, Scalar::Int(2)).unwrap();
        mem.write(&id_z, Scalar::Int(456)).unwrap();
        assert_eq!(mem.read(&id2).unwrap(), Scalar::Int(456));
        assert_eq!(mem.read(&id1).unwrap(), Scalar::Int(123));
        mem.write(&z, Scalar::Int(3)).unwrap();
        assert!(mem.read(&id_z).unwrap_err().contains("address_out_of_range"));

        let count = Arg::for_ld(&member(&constant(0), 3), "A32s", true, &labels).unwrap();
        mem.write(&count, Scalar::Int(70000)).unwrap();
        assert_eq!(mem.read(&count).unwrap(), Scalar::Int(70000));
        let flag = Arg::for_ld(&member(&constant(2), 2), "Abl", true, &labels).unwrap();
        mem.write(&flag, Scalar::Bool(true)).unwrap();
        assert_eq!(mem.read(&flag).unwrap(), Scalar::Bool(true));
        assert!(Arg::for_ld(&member(&z0.replace("s=Z:", "s=D:"), 1), "A16s", false, &labels).is_err());
    }

    #[test]
    fn a_constant_lreal_member_array_element_parses_as_a_label_cell() {
        // CarrierData.LR: LREAL[0..3]; SLMP and trial inputs reach STORE[1].LR[2] through parse.
        let raw = "A{a=I{b=A{a=l{id=_lid/50/1}:i=[c{s=K_1:v=1:t=1:si=s}]}:m=pl{id=_lid/60/5}}:i=[c{s=K_1:v=2:t=2:si=s}]}";
        let arg = Arg::parse(raw, "Ar64", true).unwrap();
        assert!(matches!(&arg.place, Place::Label(_)));
        let mut memory = Memory::default();
        memory.write(&arg, Scalar::LongReal(2.5)).unwrap();
        assert_eq!(memory.read(&arg), Ok(Scalar::LongReal(2.5)));
    }

    #[test]
    fn structure_member_array_elements_share_cells_between_constant_and_z_indexes() {
        // STORE: CarrierData[0..2]; CarrierData.ID: INT; CarrierData.ARR: INT[0..3].
        let store = "_lid/50/1";
        let labels = gx3sim_ir::LabelShapes {
            declarations: [
                (store.into(), (Some(99), vec![(0, 3)])),
                ("_lid/60/1".into(), (Some(4), vec![])),
                ("_lid/60/4".into(), (Some(4), vec![(0, 4)])),
            ]
            .into(),
            fb_tables: vec![],
            member_locations: vec![],
            member_at: vec![],
        };
        // GX Works3 saves STORE[i].ARR[j] as the member access wrapped in an array access.
        let element = |outer: &str, member: u8, inner: &str| {
            format!(
                "A{{a=I{{b=A{{a=l{{id={store}}}:i=[{outer}]}}:m=pl{{id=_lid/60/{member}}}}}:i=[{inner}]}}"
            )
        };
        let k = |i: i16| format!("c{{s=K_1:v={i}:t={i}:si=s}}");
        let (z0, z1) = ("d{s=Z:a=0:vt=nn}", "d{s=Z:a=1:vt=nn}");
        let arg = |outer: &str, inner: &str| {
            Arg::for_ld(&element(outer, 4, inner), "A16s", true, &labels).unwrap()
        };
        let mut mem = Memory::default();
        let set = |mem: &mut Memory, register: &str, value: i64| {
            mem.write(&Arg::parse(register, "A16s", true).unwrap(), Scalar::Int(value)).unwrap();
        };

        // Constant indexes on both levels: one named label cell, the same through parse.
        let constant = arg(&k(1), &k(2));
        assert_eq!(constant.label_name(), Some(element(&k(1), 4, &k(2)).as_str()));
        mem.write(&constant, Scalar::Int(41)).unwrap();
        let parsed = Arg::parse(&element(&k(1), 4, &k(2)), "A16s", false).unwrap();
        assert_eq!(mem.read(&parsed).unwrap(), Scalar::Int(41));

        // Z on the structure array: STORE[Z0].ARR[1] with Z0=2.
        set(&mut mem, "Z0", 2);
        mem.write(&arg(z0, &k(1)), Scalar::Int(42)).unwrap();
        assert_eq!(mem.read(&arg(&k(2), &k(1))).unwrap(), Scalar::Int(42));
        // Z on the member array: STORE[0].ARR[Z1] with Z1=3.
        set(&mut mem, "Z1", 3);
        mem.write(&arg(&k(0), z1), Scalar::Int(43)).unwrap();
        assert_eq!(mem.read(&arg(&k(0), &k(3))).unwrap(), Scalar::Int(43));
        // Z on both levels.
        set(&mut mem, "Z0", 1);
        set(&mut mem, "Z1", 2);
        assert_eq!(mem.read(&arg(z0, z1)).unwrap(), Scalar::Int(41));
        // The member array and a scalar member of the same element stay apart.
        let id = Arg::for_ld(
            &format!("I{{b=A{{a=l{{id={store}}}:i=[{}]}}:m=pl{{id=_lid/60/1}}}}", k(1)),
            "A16s",
            true,
            &labels,
        )
        .unwrap();
        mem.write(&id, Scalar::Int(7)).unwrap();
        assert_eq!(mem.read(&constant).unwrap(), Scalar::Int(41));
        assert_eq!(mem.read(&arg(&k(1), &k(3))).unwrap(), Scalar::Int(0));

        // An index register out of either declared range fails like any indexed element.
        for (register, value, outer, inner) in
            [("Z1", 4, k(0), z1.to_owned()), ("Z1", -1, k(0), z1.to_owned()), ("Z0", 3, z0.to_owned(), k(1))]
        {
            set(&mut mem, register, value);
            let error = mem.read(&arg(&outer, &inner)).unwrap_err();
            assert!(error.contains("address_out_of_range"), "{error}");
            assert!(mem.write(&arg(&outer, &inner), Scalar::Int(1)).is_err());
        }

        // Only Z registers index, only declared one-dimensional array members are indexed.
        let d0 = z0.replace("s=Z:", "s=D:");
        assert!(Arg::for_ld(&element(&k(0), 4, &d0), "A16s", false, &labels).is_err());
        assert!(Arg::for_ld(&element(&d0, 4, &k(0)), "A16s", false, &labels).is_err());
        assert!(Arg::for_ld(&element(&k(0), 1, &k(0)), "A16s", false, &labels).is_err());
        assert!(Arg::for_ld(&element(&k(0), 9, &k(0)), "A16s", false, &labels).is_err());
    }

    #[test]
    fn member_indexed_array_cells_follow_the_current_index_of_each_instance() {
        let index_leaf = "_lid/30/1";
        let labels = gx3sim_ir::LabelShapes {
            declarations: [
                (index_leaf.into(), (Some(4), vec![])),
                ("_lid/30/3".into(), (Some(5), vec![(-1, 3)])),
                ("_lid/30/4".into(), (Some(6), vec![(-1, 3)])),
                ("_lid/30/5".into(), (Some(1), vec![(-1, 3)])),
            ]
            .into(),
            fb_tables: vec!["30".into()],
            member_locations: vec![],
            member_at: vec![],
        };
        let first = "_lid/10/1";
        let second = "_lid/10/2";
        let mut mem = Memory::default();
        let index = |owner| Arg::parse(&member_key(owner, index_leaf), "A16s", true).unwrap();
        for (member, code, value) in [
            ("_lid/30/3", "A32", Scalar::Int(7)),
            (
                "_lid/30/4",
                "Ar32",
                Scalar::Float(Real32::new(2.5).unwrap()),
            ),
            ("_lid/30/5", "Abl", Scalar::Bool(true)),
        ] {
            let own = format!("A{{a=l{{id={member}}}:i=[l{{id={index_leaf}}}]}}");
            let bind = |owner| crate::fb::bind_operand(&own, "30", owner).unwrap();
            let a = Arg::for_ld(&bind(first), code, true, &labels).unwrap();
            let b = Arg::for_ld(&bind(second), code, true, &labels).unwrap();
            let array = member_key(first, member);
            let fixed = |i| Arg::for_ld(&element_key(&array, i), code, true, &labels).unwrap();
            mem.write(&index(first), Scalar::Int(-1)).unwrap();
            mem.write(&index(second), Scalar::Int(-1)).unwrap();
            mem.write(&a, value).unwrap();
            assert_eq!(mem.read(&fixed(-1)).unwrap(), value);
            assert_ne!(mem.read(&b).unwrap(), value);

            mem.write(&index(first), Scalar::Int(1)).unwrap();
            assert_ne!(mem.read(&a).unwrap(), value);
            let partial = TransferValue::Unknown(UnwrittenValue {
                source: "unwritten".into(),
                mask: 0xf,
                bits: 7,
            });
            mem.write_transfer(&a, partial.clone()).unwrap();
            assert_eq!(mem.read_transfer(&fixed(1)).unwrap(), partial);
            assert_eq!(mem.read_transfer(&a).unwrap(), partial);
            mem.write(&fixed(1), value).unwrap();
            assert_eq!(mem.read(&a).unwrap(), value);

            for outside in [-2, 2] {
                mem.write(&index(first), Scalar::Int(outside)).unwrap();
                let reason = format!("address_out_of_range: {array}[{outside}]");
                assert_eq!(mem.read_transfer(&a).unwrap_err(), reason);
                assert_eq!(mem.write(&a, value).unwrap_err(), reason);
            }
            assert_eq!(mem.read(&fixed(-1)).unwrap(), value);
            let mixed = bind(first).replace(
                &member_key(first, index_leaf),
                &member_key(second, index_leaf),
            );
            assert!(Arg::for_ld(&mixed, code, false, &labels).is_err());
            assert!(Arg::for_ld(&bind(first), "A16", false, &labels).is_err());
        }
    }

    #[test]
    fn signed_dword_member_index_does_not_wrap_at_word_width() {
        let labels = gx3sim_ir::LabelShapes {
            declarations: [
                ("_lid/30/13".into(), (Some(5), vec![])),
                ("_lid/30/16".into(), (Some(2), vec![(0, 2)])),
            ]
            .into(),
            fb_tables: vec![],
            member_locations: vec![],
            member_at: vec![],
        };
        let owner = "_lid/10/1";
        let index = member_key(owner, "_lid/30/13");
        let array = member_key(owner, "_lid/30/16");
        let operand = format!("A{{a=l{{id={array}}}:i=[l{{id={index}}}]}}");
        let dynamic = Arg::for_ld(&operand, "A16", true, &labels).unwrap();
        let fixed = Arg::for_ld(&element_key(&array, 1), "A16", false, &labels).unwrap();
        let index = Arg::parse(&index, "A32s", true).unwrap();
        let mut memory = Memory::default();
        memory.write(&index, Scalar::Int(1)).unwrap();
        memory.write(&dynamic, Scalar::Int(17)).unwrap();
        assert_eq!(memory.read(&fixed).unwrap(), Scalar::Int(17));
        let block = Arg::word_block(&operand, "A16", false, &labels).unwrap();
        let resolved = block.resolve_word_block(&memory, 1).unwrap();
        assert_eq!(
            memory.read(&resolved.word_at(0).unwrap()).unwrap(),
            Scalar::Int(17)
        );
        assert!(block.resolve_word_block(&memory, 2).is_err());
        memory.write(&index, Scalar::Int(65537)).unwrap();
        assert!(memory.read(&dynamic).unwrap_err().contains("[65537]"));
    }

    #[test]
    fn address_trace_records_the_pointer_destination_without_changing_memory() {
        let mut memory = Memory::default();
        let pointer = Arg::parse("R2", "A32", true).unwrap();
        let operand = Arg::parse(
            "M{b=M{b=d{s=R:a=2:vt=nn}:m=d{s=Zs:a=0:vt=nn}}:m=c{s=Ats:v=0}}",
            "A16s",
            true,
        ).unwrap();
        memory.store_address(&pointer, Address { base: "D100".into(), offset: 3 }).unwrap();
        let (value, trace) = crate::address_trace::collect(|| {
            memory.write(&operand, Scalar::Int(42)).unwrap();
            memory.read(&operand).unwrap()
        });
        // The pointer can stand without an index too.
        for (raw, plain) in [("M{b=d{s=R:a=2:vt=nn}:m=c{s=Ats:v=0}}", true), ("M{b=d{s=Z:a=2:vt=nn}:m=c{s=Ats:v=0}}", false), ("M{b=d{s=M:a=2:vt=nn}:m=c{s=Ats:v=0}}", false)] {
            let read = Arg::parse(raw, "A16s", false).and_then(|operand| memory.read(&operand));
            assert_eq!(read.is_ok(), plain, "{raw}");
            assert!(!plain || read == Ok(Scalar::Int(42)));
        }
        assert_eq!(value, Scalar::Int(42));
        assert_eq!(memory.read(&Arg::parse("D103", "A16s", false).unwrap()), Ok(value));
        let trace = serde_json::to_value(trace).unwrap();
        let events = trace["events"].as_array().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["access"], "write");
        assert_eq!(events[1]["access"], "read");
        for event in events {
            assert_eq!(event["kind"], "pointer");
            assert_eq!(event["operand"], "@R2Z0+0");
            assert_eq!(event["effective_address"], "D103");
        }
    }

    #[test]
    fn symbolic_word_array_addresses_use_the_declaration_and_pack_only_allocated_members() {
        let leaf = "_lid/30/14";
        let direct = "_lid/10/1";
        let nested = member_key("_lid/10/2", "_lid/20/1");
        let labels = gx3sim_ir::LabelShapes {
            declarations: [(leaf.into(), (Some(2), vec![(-2, 4)]))].into(),
            fb_tables: vec!["30".into()],
            member_locations: vec![(direct.into(), leaf.into(), 1, 20)],
            member_at: vec![],
        };
        let mut mem = Memory::default();
        mem.load_member_layout(&labels);
        let pointer = Arg::parse("R2", "A32", true).unwrap();
        let indirect = Arg::word_block(
            "M{b=M{b=d{s=R:a=2:vt=nn}:m=d{s=Zs:a=0:vt=nn}}:m=c{s=Ats:v=0}}",
            "A16",
            true,
            &labels,
        )
        .unwrap();
        let real = Real32::new(1.5).unwrap();
        for (owner, allocated) in [(direct, true), (nested.as_str(), false)] {
            let base = member_key(owner, leaf);
            let address = Arg::address_source(&element_key(&base, 0), &labels).unwrap();
            assert_eq!(address.base, base);
            assert_eq!(address.offset, 2);
            assert!(mem.address_target(&address, 1, Code::Real32).is_err());
            mem.store_address(&pointer, Arg::address_source(&base, &labels).unwrap())
                .unwrap();
            let output = mem.block_real_arg(&indirect, 2).unwrap();
            mem.write(&output, Scalar::Float(real)).unwrap();
            assert_eq!(mem.read_block_real(&indirect, 2).unwrap(), real);
            let block = Arg::word_block(&base, "A16", false, &labels).unwrap();
            assert_eq!(mem.read_block_real(&block, 2).unwrap(), real);
            let low = element_key(&base, 0);
            let high = element_key(&base, 1);
            if allocated {
                assert_eq!(
                    mem.labels[&low],
                    (LabelValue::Scalar(Scalar::Int(0)), Some(Code::Word))
                );
                assert_eq!(
                    mem.labels[&high],
                    (LabelValue::Scalar(Scalar::Int(0x3fc0)), Some(Code::Word))
                );
            } else {
                assert_eq!(
                    mem.labels[&low],
                    (LabelValue::Scalar(Scalar::Float(real)), Some(Code::Real32))
                );
                assert!(!mem.labels.contains_key(&high));
            }
        }
    }

    #[test]
    fn nested_word_array_scalar_and_block_share_first_element() {
        let leaf = "_lid/30/14";
        let owner = member_key("_lid/10/2", "_lid/20/1");
        let array = member_key(&owner, leaf);
        let labels = gx3sim_ir::LabelShapes {
            declarations: [(leaf.into(), (Some(2), vec![(-2, 5)]))].into(),
            fb_tables: vec!["30".into()],
            member_locations: vec![],
            member_at: vec![],
        };
        let scalar = Arg::for_ld(&array, "A16", true, &labels).unwrap();
        let block = Arg::word_block(&array, "A16", false, &labels).unwrap();
        let mut memory = Memory::default();
        memory.load_member_layout(&labels);
        memory.write(&scalar, Scalar::Int(2)).unwrap();
        assert_eq!(memory.read(&block.word_at(0).unwrap()), Ok(Scalar::Int(2)));
        assert_eq!(memory.read(&block.word_at(1).unwrap()), Ok(Scalar::Int(0)));
    }

    #[test]
    fn address_trace_records_an_unset_pointer_and_its_later_resolution() {
        let pointer = Arg::parse("R10", "A32", true).unwrap();
        let indirect = Arg {
            place: Place::Indirect(Box::new(pointer.clone()), 2),
            code: Code::Word,
        };
        let mut memory = Memory::default();
        let (result, trace) = crate::address_trace::collect(|| memory.read(&indirect));
        assert_eq!(result.unwrap_err(), "pointer_not_address");
        let trace = serde_json::to_value(trace).unwrap();
        let event = &trace["events"][0];
        assert_eq!(event["kind"], "pointer");
        assert_eq!(event["operand"], "@R10+2");
        assert!(event["effective_address"].is_null());
        assert_eq!(event["error"], "pointer_not_address");

        memory
            .store_address(&pointer, Address { base: "D100".into(), offset: 4 })
            .unwrap();
        let (result, trace) = crate::address_trace::collect(|| memory.read(&indirect));
        assert_eq!(result.unwrap(), Scalar::Int(0));
        let trace = serde_json::to_value(trace).unwrap();
        let event = &trace["events"][0];
        assert_eq!(event["effective_address"], "D106");
        assert!(event.get("error").is_none());
    }

    #[test]
    fn symbolic_address_roundtrips_through_a_nested_scalar_label() {
        let member = member_key(&member_key("_lid/10/1", "_lid/20/2"), "_lid/30/5");
        let label = Arg::parse(&member, "A32", true).unwrap();
        let narrow = Arg::parse(&member, "A16", true).unwrap();
        let bit = Arg::parse(&format!("M{{b={member}:m=c{{s=Dots:v=0}}}}"), "Abl", true).unwrap();
        let source = Arg::parse("R10", "A32", false).unwrap();
        let target = Arg::parse("R12", "A32s", true).unwrap();
        let mut memory = Memory::default();
        memory
            .store_address(
                &source,
                Address {
                    base: "D100".into(),
                    offset: 4,
                },
            )
            .unwrap();
        memory.transfer(&source, &label).unwrap();
        let held = memory.read_transfer(&label).unwrap();
        memory.write_transfer(&target, held).unwrap();
        let original = memory.read_address(&source).unwrap().unwrap();
        assert!(Arc::ptr_eq(
            &original,
            &memory.read_address(&target).unwrap().unwrap()
        ));
        assert!(memory.read(&narrow).is_err());
        assert!(memory.read(&bit).is_err());
        assert!(memory.write(&bit, Scalar::Bool(true)).is_err());
        // Python DeviceMemory.end_digest() for ZR10 -> member -> ZR12 (R10 and R12 in block 0),
        // then after writing 7 to the same label as A16.
        assert_eq!(
            memory.digest(),
            "c0eeaa8120e72ffc948315639d45208b4966ef9b0a76f7c4ff8b4ca7fb8b010a"
        );
        memory.write(&narrow, Scalar::Int(7)).unwrap();
        assert!(memory.read_address(&label).unwrap().is_none());
        assert_eq!(memory.read(&label).unwrap(), Scalar::Int(7));
        assert_eq!(
            memory.digest(),
            "2d831ac1b7b505c262b978dfbb40f71096f4acb91a7236b1ba9eba31dff2da71"
        );
    }

    #[test]
    fn lreal_scalar_labels_preserve_binary64_and_reject_nonfinite_writes() {
        let mut mem = Memory::default();
        let label = Arg::parse("_lid/1/1", "Ar64", true).unwrap();
        assert_eq!(mem.read(&label).unwrap().long_real().unwrap(), 0.0);
        let value = Scalar::LongReal(1.0000000000000002);
        mem.write(&label, value).unwrap();
        assert_eq!(mem.read(&label).unwrap(), value);
        for invalid in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(mem.write(&label, Scalar::LongReal(invalid)).is_err());
        }
        // DeviceMemory.end_digest() after writing the same LREAL label.
        assert_eq!(
            mem.digest(),
            "631c959fa28d462af6e31677850f0f0807ccf70de001dfddb74f6f93e0bbc67e"
        );
        for raw in ["D0", "d{s=D:a=4:vt=lr}"] {
            let addr = Arg::parse(raw, "Ar64", true).unwrap();
            mem.write(&addr, value).unwrap();
            assert_eq!(mem.read(&addr).unwrap(), value);
        }
        for raw in [
            "D4294967293",
            "M{b=d{s=D:a=1:vt=nn}:m=d{s=Zs:a=0:vt=nn}}",
            "B{b=d{s=Us:a=14:vt=nn}:e=d{s=G:a=42:vt=nn}}",
        ] {
            for target in [false, true] {
                assert!(Arg::parse(raw, "Ar64", target).is_err());
            }
        }
    }

    #[test]
    fn word_bit_writes_preserve_the_existing_label_type() {
        let array = "I{b=l{id=_lid/1/1}:m=l{id=_lid/2/3}}";
        let key = element_key(array, 6);
        let flag = Arg::parse(&format!("M{{b={key}:m=c{{s=Dots:v=1}}}}"), "Abl", true).unwrap();
        let word = Arg::parse(&key, "A16s", true).unwrap();
        let mut memory = Memory::default();
        memory.write(&flag, Scalar::Bool(true)).unwrap();
        assert_eq!(
            memory.labels[&key],
            (LabelValue::Scalar(Scalar::Int(2)), None)
        );
        memory.write(&word, Scalar::Int(-1)).unwrap();
        memory.write(&flag, Scalar::Bool(false)).unwrap();
        assert_eq!(
            memory.labels[&key],
            (LabelValue::Scalar(Scalar::Int(-3)), Some(Code::Signed16))
        );
        assert!(!memory.read(&flag).unwrap().bit().unwrap());
        let wrapped = Arg::parse("M{b=l{id=_lid/2/1}:m=c{s=Dots:v=20}}", "Abl", true).unwrap();
        memory.write(&wrapped, Scalar::Bool(true)).unwrap();
        assert_eq!(
            memory.labels["_lid/2/1"],
            (LabelValue::Scalar(Scalar::Int(1 << 20)), None)
        );
    }

    #[test]
    fn retained_and_long_coils_follow_the_captured_sequence() {
        use TimedDevice::*;
        let mut memory = Memory {
            timer_units_ms: Some((10.0, 5.0)),
            long_timer_unit_ms: Some(5.0),
            ..Memory::default()
        };
        let targets = [
            ("ST0", Retentive),
            ("ST1", Retentive),
            ("LT0", LongTimer),
            ("LST0", LongRetentive),
            ("LC0", LongCounter),
        ];
        for (time, power, counts) in [
            (0.0, false, [0, 0, 0, 0, 0]),
            (10.0, true, [1, 2, 0, 0, 1]),
            (20.0, true, [2, 4, 2, 2, 1]),
            (30.0, false, [2, 4, 0, 4, 1]),
            (95.0, false, [2, 4, 0, 4, 1]),
            (100.0, true, [3, 5, 0, 4, 2]),
            (120.0, true, [5, 5, 4, 5, 2]),
        ] {
            memory.previous_scan_ms = memory.now_ms;
            memory.now_ms = time;
            for ((device, kind), expected) in targets.into_iter().zip(counts) {
                let (value, done) = memory
                    .timer_coil(device, kind, power, 5, device == "ST1")
                    .unwrap();
                assert_eq!(
                    (value, done),
                    (expected, expected >= 5),
                    "{device} at {time}"
                );
            }
        }
        memory.now_ms = 400_000.0;
        assert_eq!(
            memory
                .timer_coil("LT0", LongTimer, true, 100_000, false)
                .unwrap(),
            (79_980, false)
        );
    }

    #[test]
    fn timer_tracks_scan_time_and_setting_and_clears_on_off() {
        let mut memory = Memory {
            timer_units_ms: Some((10.0, 0.1)),
            ..Memory::default()
        };
        let current = Arg {
            place: Place::Timer("T0".into(), TimedDevice::Timer),
            code: Code::Word,
        };
        let contact = Arg {
            place: Place::Timer("T0".into(), TimedDevice::Timer),
            code: Code::Bool,
        };
        let initial_digest = memory.digest();
        for (now, on, setting, high, expected_value, done) in [
            (5.0, true, 2, false, 0, false),
            (15.0, true, 2, false, 1, false),
            (25.0, true, 2, false, 2, true),
            (35.0, true, 9, false, 2, true), // a setting raised after it was reached
            (39.9, false, 2, false, 0, false),
            (40.0, true, 20, true, 1, false),
            (41.0, true, 20, true, 11, false), // 1 ms / 100 us
            (42.0, true, 0, true, 0, true),
        ] {
            memory.previous_scan_ms = memory.now_ms;
            memory.now_ms = now;
            memory
                .timer_coil("T0", TimedDevice::Timer, on, setting, high)
                .unwrap();
            assert_eq!(memory.read(&current).unwrap(), Scalar::Int(expected_value));
            assert_eq!(memory.read(&contact).unwrap(), Scalar::Bool(done));
        }
        assert_eq!(memory.digest(), initial_digest);
        memory.write(&contact, Scalar::Bool(false)).unwrap();
        assert_eq!(memory.read(&contact).unwrap(), Scalar::Bool(false));
        assert!(memory
            .timer_coil("T0", TimedDevice::Timer, false, 32768, false)
            .is_err());
    }

    #[test]
    fn a_timer_loses_the_pulses_of_the_scans_that_jump_over_it() {
        let mut memory = Memory {
            timer_units_ms: Some((100.0, 10.0)),
            ..Memory::default()
        };
        for (now, runs, count) in [(20.0, 1, 2), (50.0, 0, 2), (90.0, 0, 2), (110.0, 1, 4), (130.0, 2, 8)] {
            memory.previous_scan_ms = memory.now_ms;
            memory.now_ms = now;
            for _ in 0..runs {
                memory.timer_coil("T0", TimedDevice::Timer, true, 1000, true).unwrap();
            }
            assert_eq!(memory.timing_image("T0").0, count, "at {now} ms");
        }
    }

    #[test]
    fn counter_spellings_share_the_current_value_and_contact() {
        let labels = gx3sim_ir::LabelShapes {
            declarations: Default::default(),
            fb_tables: vec![],
            member_locations: vec![],
            member_at: vec![],
        };
        let mut mem = Memory::default();
        for (padded, plain) in [("C00", "C0"), ("C008", "C8")] {
            let current = Arg::for_ld(padded, "A16", true, &labels).unwrap();
            mem.write(&current, Scalar::Int(7)).unwrap();
            let block = Arg::word_block(plain, "A16", true, &labels).unwrap();
            assert_eq!(mem.read(&block).unwrap(), Scalar::Int(7));
            mem.write(&block, Scalar::Int(3)).unwrap();
            assert_eq!(mem.read(&current).unwrap(), Scalar::Int(3));

            let contact = Arg::for_ld(padded, "Abl", false, &labels).unwrap();
            let (key, kind) = contact.timer().unwrap();
            mem.timer_coil(key, kind, true, 4, false).unwrap();
            assert_eq!(mem.timing_image(plain), (4, true, true));
            assert_eq!(mem.read(&contact).unwrap(), Scalar::Bool(true));
        }
    }

    #[test]
    fn fmov_clears_only_the_selected_counter_current_values() {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/block.json.gz");
        let mut ir = gx3sim_ir::read_ir(path).unwrap();
        let fill = ir
            .rows
            .iter_mut()
            .flat_map(|row| &mut row.instructions)
            .find(|inst| inst.operation == "FMOV")
            .unwrap();
        fill.operands[0].operand = "c{s=K_1:v=0:si=s}".into();
        fill.operands[1].operand = "C008".into();
        fill.operands[2].operand = "c{s=K_1:v=4:si=s}".into();

        let mut engine = crate::Engine::new(&ir).unwrap();
        for number in 7..=12 {
            engine
                .state
                .memory
                .timer_coil(&format!("C{number}"), TimedDevice::Counter, true, 1, false)
                .unwrap();
        }
        engine.scan().unwrap();
        for number in 7..=12 {
            let state = &engine.state.memory.timers[&format!("C{number}")];
            let expected = u32::from(number == 7 || number == 12);
            assert_eq!(state.current, expected, "C{number}");
            assert!(state.contact && state.counter_on, "C{number}");
        }
    }

    /// The CPU simulator of GX Works3 shows the same after the setting of a done timer or counter goes down and up, except
    /// for LST0, which has not been compared.
    #[test]
    fn another_setting_changes_nothing_once_a_timer_or_counter_is_done() {
        use TimedDevice::*;
        for (name, kind) in [
            ("T0", Timer), ("ST0", Retentive), ("C0", Counter), ("LT0", LongTimer), ("LST0", LongRetentive), ("LC0", LongCounter),
        ] {
            let mut memory =
                Memory { timer_units_ms: Some((100.0, 10.0)), long_timer_unit_ms: Some(100.0), ..Memory::default() };
            for scan in 0..40 {
                memory.previous_scan_ms = memory.now_ms;
                memory.now_ms += 100.0;
                // A long timer counts from the scan that turned its coil on.
                let first = usize::from(!kind.long() || kind.counter());
                let count = scan + first;
                let setting = [10, 5, 30, 30][count.saturating_sub(1) / 10];
                // A counter counts each scan here.
                if kind.counter() {
                    memory.timer_coil(name, kind, false, setting, false).unwrap();
                }
                memory.timer_coil(name, kind, true, setting, false).unwrap();
                let expected = count.min(10) as u32;
                assert_eq!(memory.timing_image(name), (expected, expected == 10, true), "{name}, scan {scan}");
            }
            memory.timer_coil(name, kind, false, 30, false).unwrap();
            let kept = !matches!(kind, Timer | LongTimer);
            assert_eq!(memory.timing_image(name), (if kept { 10 } else { 0 }, kept, false), "{name}");
        }
    }

    /// The CPU simulator of GX Works3 shows 2 and ON after CN20 := 2 on a counter that is done at 5, and the same after one
    /// more pulse. A value of 0 does the same. tools/check_ld_counter_writes.mjs compares whole runs.
    #[test]
    fn a_done_counter_stays_done_when_its_value_is_written() {
        let current = Arg::parse("d{s=CN:a=20:vt=nn}", "A16", true).unwrap();
        for value in [2, 0] {
            let mut memory = Memory::default();
            let pulse = |memory: &mut Memory| {
                for on in [true, false] {
                    memory.timer_coil("C20", TimedDevice::Counter, on, 5, false).unwrap();
                }
                memory.timing_image("C20")
            };
            // Before the end the written value counts on.
            memory.write(&current, Scalar::Int(3)).unwrap();
            assert_eq!(pulse(&mut memory), (4, false, false));
            assert_eq!(pulse(&mut memory), (5, true, false));
            memory.write(&current, Scalar::Int(value)).unwrap();
            for _ in 0..2 {
                assert_eq!(pulse(&mut memory), (value as u32, true, false));
            }
            let contact = Arg { place: Place::Timer("C20".into(), TimedDevice::Counter), code: Code::Bool };
            memory.write(&contact, Scalar::Bool(false)).unwrap();
            assert_eq!(pulse(&mut memory), (1, false, false));
        }
    }

    /// The CPU simulator of GX Works3 shows these values (R08EN).
    #[test]
    fn a_counter_counts_without_a_sign_and_keeps_what_is_written() {
        for (setting, value, counted) in
            [(5, -1, 0), (5, -32768, -32767), (5, 32767, -32768), (32767, 32767, -32768)]
        {
            let mut memory = Memory::default();
            let current = Arg::parse("d{s=CN:a=20:vt=nn}", "A16s", true).unwrap();
            let coil = |memory: &mut Memory, on| memory.timer_coil("C20", TimedDevice::Counter, on, setting, false).unwrap().1;
            assert!(!coil(&mut memory, true));
            coil(&mut memory, false);
            memory.write(&current, Scalar::Int(value)).unwrap();
            assert!(!coil(&mut memory, false));
            assert_eq!(memory.read(&current), Ok(Scalar::Int(value)));
            for _ in 0..2 {
                assert!(coil(&mut memory, true), "{value}");
                assert_eq!(memory.read(&current), Ok(Scalar::Int(counted)), "{value}");
                coil(&mut memory, false);
            }
        }
        let long = |code| Arg { place: Place::Timer("LC21".into(), TimedDevice::LongCounter), code };
        let mut memory = Memory::default();
        memory.write(&long(Code::Double), Scalar::Int(5)).unwrap();
        assert!(!memory.timer_coil("LC21", TimedDevice::LongCounter, false, 5, false).unwrap().1);
        assert_eq!(memory.timer_coil("LC21", TimedDevice::LongCounter, true, 5, false), Ok((6, true)));
        memory.write(&long(Code::Double), Scalar::Int(0)).unwrap();
        assert_eq!(memory.timer_coil("LC21", TimedDevice::LongCounter, true, 5, false), Ok((0, true)));
        // What the CPU counts after the largest value is not known.
        let mut memory = Memory::default();
        memory.write(&long(Code::Double), Scalar::Int(-1)).unwrap();
        let pulse = memory.timer_coil("LC21", TimedDevice::LongCounter, true, 5, false);
        assert!(pulse.unwrap_err().starts_with("counter_limit: LC21"));
        assert_eq!(memory.timing_image("LC21"), (u32::MAX, false, false));
        assert!(memory.write(&long(Code::Word), Scalar::Int(0)).is_err());
    }

    /// The CPU simulator of GX Works3 shows these values (R08EN).
    #[test]
    fn a_timer_goes_on_from_a_written_value() {
        let kind = TimedDevice::Timer;
        let current = Arg { place: Place::Timer("T42".into(), kind), code: Code::Word };
        let run = |memory: &mut Memory, seconds: f64, setting| {
            memory.previous_scan_ms = memory.now_ms;
            memory.now_ms += seconds * 1000.0;
            memory.timer_coil("T42", kind, true, setting, false).unwrap()
        };
        // 1 s after the start of a timer of 10 s, then a scan, then 2 s.
        for (value, next, later) in [(0, (0, false), (20, false)), (50, (50, false), (70, false)), (100, (100, true), (100, true)),
            (200, (100, true), (100, true)), (-1, (100, true), (100, true))]
        {
            let mut memory = Memory { timer_units_ms: Some((100.0, 10.0)), ..Memory::default() };
            assert_eq!(run(&mut memory, 1.0, 100), (10, false));
            memory.write(&current, Scalar::Int(value)).unwrap();
            assert_eq!(run(&mut memory, 0.0, 100), next, "{value}");
            assert_eq!(run(&mut memory, 2.0, 100), later, "{value}");
        }
        // After the end the value stays as written, with the contact ON.
        for value in [0, 9] {
            let mut memory = Memory { timer_units_ms: Some((100.0, 10.0)), ..Memory::default() };
            assert_eq!(run(&mut memory, 1.0, 3), (3, true));
            memory.write(&current, Scalar::Int(value)).unwrap();
            assert_eq!(run(&mut memory, 2.0, 3), (value as u32, true));
            // The coil goes OFF. Only 0 is known there.
            memory.timer_coil("T42", kind, false, 3, false).unwrap();
            memory.write(&current, Scalar::Int(0)).unwrap();
            assert!(memory.write(&current, Scalar::Int(1)).unwrap_err().starts_with("timer_write: T42"));
            assert_eq!(memory.timing_image("T42"), (0, false, false));
        }
        // The same for a value that the run starts from, until the coil has run.
        let setting = Some(gx3sim_ir::TimerSetting::Constant(100));
        let state = gx3sim_ir::InitialState { words: vec![], bits: vec![], labels: None, timers: vec![("T42".into(), 30, setting)] };
        let mut memory = Memory { timer_units_ms: Some((100.0, 10.0)), ..Memory::default() };
        memory.load_timer_presets(&state).unwrap();
        assert!(memory.write(&current, Scalar::Int(50)).unwrap_err().starts_with("timer_write: T42"));
        assert_eq!(memory.timing_image("T42"), (30, false, false));
        memory.write(&current, Scalar::Int(0)).unwrap();
        assert_eq!(run(&mut memory, 0.0, 100), (0, false));
        memory.write(&current, Scalar::Int(50)).unwrap();
        assert_eq!(run(&mut memory, 0.0, 100), (50, false));
        for kind in [TimedDevice::Retentive, TimedDevice::LongTimer, TimedDevice::LongRetentive] {
            let code = if kind.long() { Code::Double } else { Code::Word };
            let arg = Arg { place: Place::Timer("X".into(), kind), code };
            assert!(Memory::default().write(&arg, Scalar::Int(0)).is_err());
        }
    }

    #[test]
    fn devices_of_timers_and_counters_are_read_and_only_cn_is_written() {
        let mut memory = Memory::default();
        memory.set_timing_image("T100", 7, true, true);
        memory.set_timing_image("C0", 3, false, true);
        let device = |area: &str, number| format!("d{{s={area}:a={number}:vt=nn}}");
        let read = |raw: &str, code: &str| Arg::parse(raw, code, false).and_then(|arg| memory.read(&arg));
        assert_eq!(read(&device("TS", 100), "Abl"), Ok(Scalar::Bool(true)));
        assert_eq!(read(&device("TN", 100), "A16"), Ok(Scalar::Int(7)));
        assert_eq!(read(&device("CS", 0), "Abl"), Ok(Scalar::Bool(false)));
        assert_eq!(read(&device("CN", 0), "A16s"), Ok(Scalar::Int(3)));
        for (area, code) in [("TS", "A16"), ("TN", "Abl"), ("TN", "A32"), ("TC", "Abl"), ("CC", "Abl"), ("STN", "A16")] {
            assert!(read(&device(area, 0), code).is_err(), "{area} as {code}");
        }
        assert!(Arg::parse(&device("CN", 0), "A16", true).is_ok());
        assert!(Arg::parse(&device("CN", 0), "A32", true).is_err());
        assert!(Arg::parse(&device("TN", 0), "A16", true).is_err());
        assert!(Arg::parse(&device("TS", 0), "Abl", true).is_err());
        let labels = gx3sim_ir::LabelShapes::default();
        assert_eq!(Arg::coil_owner(&device("TC", 100), &labels), Ok("T100".into()));
        assert_eq!(Arg::coil_owner(&device("CC", 0), &labels), Ok("C0".into()));
        assert!(Arg::coil_owner(&device("TS", 100), &labels).is_err());
        assert!(Arg::coil_owner("_lid/1/1", &labels).is_err());
    }

    #[test]
    fn counter_reset_preserves_coil_and_a_written_value_is_compared_on_the_next_pulse() {
        let kind = TimedDevice::Counter;
        let current = Arg {
            place: Place::Timer("C0".into(), kind),
            code: Code::Word,
        };
        let contact = Arg {
            place: Place::Timer("C0".into(), kind),
            code: Code::Bool,
        };
        let mut memory = Memory::default();
        memory.timer_coil("C0", kind, true, 0, false).unwrap();
        assert_eq!(memory.read(&current).unwrap(), Scalar::Int(1));
        assert_eq!(memory.read(&contact).unwrap(), Scalar::Bool(true));
        memory.write(&contact, Scalar::Bool(false)).unwrap();
        memory.timer_coil("C0", kind, true, 2, false).unwrap();
        assert_eq!(memory.read(&current).unwrap(), Scalar::Int(0));
        memory.write(&current, Scalar::Int(2)).unwrap();
        assert_eq!(memory.read(&contact).unwrap(), Scalar::Bool(false));
        memory.timer_coil("C0", kind, false, 2, false).unwrap();
        assert_eq!(memory.read(&contact).unwrap(), Scalar::Bool(false));
        memory.timer_coil("C0", kind, true, 2, false).unwrap();
        assert_eq!(memory.timing_image("C0"), (3, true, true));
    }

    #[test]
    fn clock_relays_set_and_read_the_cpu_clock_at_end() {
        let mut memory = Memory {
            clock: Some(CpuClock::new([2026, 11, 26, 12, 0, 0, 4]).unwrap()),
            ..Memory::default()
        };
        let sd = |memory: &Memory| -> Vec<u16> {
            (210..217).map(|n| memory.link_value(&("SD".into(), n), false).unwrap()).collect()
        };
        let sm = |memory: &Memory, n| memory.link_value(&("SM".into(), n), true).unwrap();
        let set = |memory: &mut Memory, words: [u16; 7], relays: &[u32]| {
            for (offset, word) in words.into_iter().enumerate() {
                memory.words.insert("SD", 210 + offset as u32, WordCell::Number(word));
            }
            for &relay in relays {
                memory.bits.insert("SM", relay, true.into());
            }
        };

        // SM213 OFF: SD210-SD216 keep whatever was there.
        memory.clock_end_processing();
        assert_eq!(sd(&memory), [0; 7]);

        // SM210 with SM213: the new clock lands first and the copy shows it in the same END.
        set(&mut memory, [2030, 1, 2, 3, 4, 5, 3], &[210, 213]);
        memory.clock_end_processing();
        assert_eq!((sm(&memory, 210), sm(&memory, 211)), (0, 0));
        assert_eq!(sd(&memory), [2030, 1, 2, 3, 4, 5, 3]);
        memory.tick_clock(61_000.0).unwrap();
        memory.clock_end_processing();
        assert_eq!(sd(&memory), [2030, 1, 2, 3, 5, 6, 3]);
        assert_eq!(memory.clock_fields().unwrap(), [2030, 1, 2, 3, 5, 6, 3]);

        // A date outside the calendar or a wrong weekday is refused with SM211, clock unchanged.
        memory.bits.insert("SM", 213, false.into());
        for words in [[2030, 2, 30, 0, 0, 0, 6], [2030, 13, 1, 0, 0, 0, 0], [2030, 1, 2, 3, 4, 5, 4]] {
            set(&mut memory, words, &[210]);
            memory.clock_end_processing();
            assert_eq!((sm(&memory, 210), sm(&memory, 211)), (0, 1), "{words:?}");
            assert_eq!(memory.clock_fields().unwrap(), [2030, 1, 2, 3, 5, 6, 3]);
        }
        // The next accepted set turns SM211 OFF again.
        set(&mut memory, [2031, 6, 7, 8, 9, 10, 6], &[210]);
        memory.clock_end_processing();
        assert_eq!((sm(&memory, 210), sm(&memory, 211)), (0, 0));
        assert_eq!(memory.clock_fields().unwrap(), [2031, 6, 7, 8, 9, 10, 6]);
    }

    #[test]
    fn special_relays_are_read_only_in_plain_and_mil_spelling() {
        let mut memory = Memory::default();
        for (raw, expected) in [
            ("SM400", true),
            ("d{s=SM:a=401:vt=nn}", false),
            ("SM402", false),
            ("SM403", true),
            ("SM409", false),
            ("SM410", false),
            ("SM411", false),
            ("d{s=SM:a=412:vt=nn}", false),
            ("SM413", false),
        ] {
            assert!(Arg::parse(raw, "Abl", true)
                .unwrap_err()
                .contains("special_relay_write"));
            let arg = Arg::parse(raw, "Abl", false).unwrap();
            assert!(memory.write(&arg, Scalar::Bool(!expected)).is_err());
            assert_eq!(memory.read(&arg).unwrap(), Scalar::Bool(expected));
        }
        // K1SM407 spans writable 407/408 and protected 409/410.
        let group = "M{b=d{s=SM:a=407:vt=nn}:m=c{s=Ks:v=1}}";
        assert!(Arg::parse(group, "A16", true)
            .unwrap_err()
            .contains("SM409"));
        let group = Arg::parse(group, "A16", false).unwrap();
        assert!(memory
            .write(&group, Scalar::Int(15))
            .unwrap_err()
            .contains("SM409"));
        assert_eq!(memory.read(&group).unwrap(), Scalar::Int(0));
    }

    #[test]
    fn scalar_aliases_and_stored_zero_match_python_digest() {
        let mut memory = Memory::default();
        for (raw, code, value) in [
            ("D10", "A32", Scalar::Int(0xfffe8000)),
            ("D2", "A16", Scalar::Int(0)),
            ("SWF", "A16", Scalar::Int(4)),
            ("_lid/12/-1", "A16s", Scalar::Int(-5)),
            ("X0A", "Abl", Scalar::Bool(true)),
            ("B1", "Abl", Scalar::Bool(false)),
        ] {
            memory
                .write(&Arg::parse(raw, code, true).unwrap(), value)
                .unwrap();
        }
        for (raw, code, expected) in [
            ("D10", "A16s", Scalar::Int(-32768)),
            ("D11", "A16s", Scalar::Int(-2)),
            ("d{s=X:a=10:vt=nn}", "Abl", Scalar::Bool(true)),
            ("_lid/12/-1", "A16u", Scalar::Int(65531)),
        ] {
            assert_eq!(
                memory.read(&Arg::parse(raw, code, false).unwrap()).unwrap(),
                expected
            );
        }
        // DeviceMemory.end_digest() after the same six writes.
        assert_eq!(
            memory.digest(),
            "fd6d9c81f76f6a350776e7acfa41c9ea82cf910c3147ea61a8d6b6f1165fa038"
        );
    }

    #[test]
    fn assigned_labels_share_device_memory_inputs_and_snapshots() {
        let mut memory = Memory::default();
        let word_id = "_lid/5029598792347377494/1";
        let bit_id = "_lid/10/2";
        let word_key = ("W".to_owned(), 0x1100);
        let bit_key = ("B".to_owned(), 0x12ab);
        memory.label_device_aliases = BTreeMap::from([
            (word_id.into(), word_key.clone()),
            (bit_id.into(), bit_key.clone()),
        ]);
        let arg = |raw: &str, code: &str| Arg::parse(raw, code, true).unwrap();
        let word = arg("W1100", "A16u");
        let label = arg(word_id, "A16s");
        let wrapped = arg(&format!("l{{id={word_id}}}"), "A16");
        let bit = arg("B12AB", "Abl");
        let flag = arg(bit_id, "Abl");
        memory.write(&label, Scalar::Int(-2)).unwrap();
        memory.write(&bit, Scalar::Bool(true)).unwrap();
        assert_eq!(memory.read(&word), Ok(Scalar::Int(65534)));
        assert_eq!(memory.read(&wrapped), Ok(Scalar::Int(65534)));
        assert_eq!(memory.read(&flag), Ok(Scalar::Bool(true)));

        let label_bit = |n| {
            arg(
                &format!("M{{b=l{{id={word_id}}}:m=c{{s=Dots:v={n}}}}}"),
                "Abl",
            )
        };
        memory.write(&label_bit(0), Scalar::Bool(true)).unwrap();
        assert_eq!(memory.read(&label), Ok(Scalar::Int(-1)));
        assert_eq!(memory.device_snapshot().word(&word_key), Ok(65535));
        assert!(memory.device_snapshot().bit(&bit_key));
        let mut direct = Memory::default();
        direct.write(&word, Scalar::Int(65535)).unwrap();
        direct.write(&bit, Scalar::Bool(true)).unwrap();
        assert_eq!(memory.digest(), direct.digest());
        assert_eq!(
            memory.held_devices(&label_bit(0)),
            Some(("W".into(), 0x1100, 0x1100))
        );
        assert_eq!(memory.held_devices(&wrapped), memory.held_devices(&word));
        assert_eq!(memory.held_devices(&flag), memory.held_devices(&bit));
        let mil_bit = "M{b=d{s=W:a=4352:vt=nn}:m=c{s=Dots:v=0}}";
        assert_eq!(
            memory.input_slot(&arg(mil_bit, "Abl"), mil_bit).unwrap(),
            "W1100.0"
        );
        assert_eq!(memory.input_slot(&label_bit(0), "").unwrap(), "W1100.0");
        assert_eq!(memory.input_slot(&label, word_id).unwrap(), "W1100");
        assert_eq!(direct.input_slot(&label, word_id).unwrap(), word_id);
        assert!(memory.read(&label_bit(16)).is_err());
        assert!(memory.write(&label_bit(31), Scalar::Bool(true)).is_err());
        for (id, code) in [(word_id, "Abl"), (word_id, "A32"), (bit_id, "A16")] {
            let invalid = arg(id, code);
            assert!(memory.read_transfer(&invalid).is_err());
            assert!(memory.write(&invalid, Scalar::Int(1)).is_err());
        }
        assert_eq!(direct.read(&label), Ok(Scalar::Int(0)));
        assert_eq!(
            memory.read(&arg(&element_key(word_id, 0), "A16")),
            Ok(Scalar::Int(0))
        );
        assert_eq!(
            memory.read(&arg(&member_key("_lid/20/1", word_id), "A16")),
            Ok(Scalar::Int(0))
        );
        assert_eq!(memory.digest(), direct.digest());
    }

    #[test]
    fn assigned_real_uses_two_words_and_releases_on_either_word() {
        let mut memory = Memory::default();
        let id = "_lid/12/3";
        let low = ("W".into(), 0x1100);
        let high = ("W".into(), 0x1101);
        memory.label_device_aliases.insert(id.into(), low.clone());
        memory.scalar_storage.insert(id.into(), Code::Real32);
        let label = Arg::parse(id, "Ar32", true).unwrap();
        let physical = Arg::parse("W1100", "Ar32", true).unwrap();
        let value = Scalar::Float(Real32::from_bits(0xc1bb_a76d).unwrap());
        memory.write(&label, value).unwrap();
        assert_eq!(memory.read(&physical), Ok(value));
        assert_eq!(memory.device_snapshot().word(&low), Ok(0xa76d));
        assert_eq!(memory.device_snapshot().word(&high), Ok(0xc1bb));
        let low_word = Arg::parse("W1100", "A16", true).unwrap();
        let high_word = Arg::parse("W1101", "A16", true).unwrap();
        memory.write(&high_word, Scalar::Int(0x41bb)).unwrap();
        assert_eq!(
            memory.read(&label),
            Ok(Scalar::Float(Real32::from_bits(0x41bb_a76d).unwrap()))
        );
        assert_eq!(
            memory.held_devices(&label),
            Some(("W".into(), 0x1100, 0x1101))
        );
        assert_eq!(
            memory.input_slot(&label, id),
            memory.input_slot(&physical, "W1100")
        );
        assert_ne!(
            memory.input_slot(&label, id),
            memory.input_slot(&low_word, "W1100")
        );
        assert!(memory.read(&Arg::parse(id, "A16", false).unwrap()).is_err());
        assert!(memory.labels.is_empty());
    }

    #[test]
    fn a_label_assigned_to_an_annunciator_keeps_the_annunciator_table() {
        // GX Works3 global label BOOL -> F5, driven by OUT/SET/RST through the label.
        let flag = "_lid/9/5";
        let shapes = gx3sim_ir::LabelShapes {
            declarations: BTreeMap::from([(flag.into(), (Some(1), vec![]))]),
            fb_tables: vec![],
            member_locations: vec![],
            member_at: vec![],
        };
        let mut through_label = Memory::default();
        through_label.label_device_aliases = BTreeMap::from([(flag.into(), ("F".into(), 5))]);
        through_label.load_member_layout(&shapes);
        let mut direct = Memory::default();
        let arg = |raw: &str| Arg::parse(raw, "Abl", true).unwrap();
        let table = |memory: &Memory| {
            ["SM62", "SD62", "SD63", "SD64"]
                .map(|name| {
                    let code = if name.starts_with("SM") { "Abl" } else { "A16" };
                    memory.read(&Arg::parse(name, code, false).unwrap()).unwrap()
                })
                .to_vec()
        };
        through_label.output_bit(&arg(flag), true, false).unwrap();
        direct.output_bit(&arg("F5"), true, false).unwrap();
        assert_eq!(table(&through_label), table(&direct));
        assert_eq!(table(&direct)[2], Scalar::Int(1), "one annunciator in the table");
        through_label.output_bit(&arg(flag), false, true).unwrap();
        direct.output_bit(&arg("F5"), false, true).unwrap();
        assert_eq!(table(&through_label), table(&direct));
        assert_eq!(table(&direct)[2], Scalar::Int(0), "the reset removed it");
    }

    #[test]
    fn bit_selectors_on_an_assigned_dint_reach_its_low_and_high_words() {
        for area in ["D", "SD"] {
            check_bit_selectors_on_an_assigned_dint(area);
        }
    }

    fn check_bit_selectors_on_an_assigned_dint(area: &str) {
        // GX Works3 global label DINT -> D300 (SD300), read and written as DINTLABEL.n.
        let mut memory = Memory::default();
        let dint = "_lid/9/2";
        memory.label_device_aliases = BTreeMap::from([(dint.into(), (area.into(), 300))]);
        memory.load_member_layout(&gx3sim_ir::LabelShapes {
            declarations: BTreeMap::from([(dint.into(), (Some(5), vec![]))]),
            fb_tables: vec![],
            member_locations: vec![],
            member_at: vec![],
        });
        let arg = |raw: &str, code: &str| Arg::parse(raw, code, true).unwrap();
        let bit = |n: u8| arg(&format!("M{{b=l{{id={dint}}}:m=c{{s=Dots:v={n}}}}}"), "Abl");
        for n in [0, 15, 16, 31] {
            memory.write(&bit(n), Scalar::Bool(true)).unwrap();
        }
        assert_eq!(memory.device_snapshot().word(&(area.into(), 300)), Ok(0x8001));
        assert_eq!(memory.device_snapshot().word(&(area.into(), 301)), Ok(0x8001));
        assert_eq!(memory.read(&arg(dint, "A32u")), Ok(Scalar::Int(0x8001_8001)));
        memory.write(&arg(&format!("{area}301"), "A16u"), Scalar::Int(4)).unwrap();
        assert_eq!(memory.read(&bit(18)), Ok(Scalar::Bool(true)));
        assert_eq!(memory.read(&bit(16)), Ok(Scalar::Bool(false)));
        assert_eq!(memory.read(&bit(0)), Ok(Scalar::Bool(true)));

        // A trial input on DINTLABEL.17 is held on D301 bit 1, and its slot names it so.
        assert_eq!(memory.held_devices(&bit(17)), Some((area.into(), 301, 301)));
        assert_eq!(memory.input_slot(&bit(17), "DINTLABEL.17").unwrap(), format!("{area}301.1"));
        assert_eq!(memory.input_slot(&bit(3), "DINTLABEL.3").unwrap(), format!("{area}300.3"));
    }

    #[test]
    fn r_is_the_zr_of_the_selected_block() {
        // Read from the CPU simulator of GX Works3 1.130 (R08ENCPU, a file of 64K words).
        let mut memory = Memory { qdr: Some(("3:FILEREG".into(), 65536)), ..Default::default() };
        let arg = |raw: &str, code: &str| Arg::parse(raw, code, true).unwrap();
        let word = |memory: &Memory, raw: &str| memory.read(&arg(raw, "A16")).unwrap();
        memory.write(&arg("ZR0", "A16"), Scalar::Int(4369)).unwrap();
        memory.write(&arg("ZR32768", "A16"), Scalar::Int(8737)).unwrap();
        assert_eq!(word(&memory, "R0"), Scalar::Int(4369));
        memory.select_file_register_block(1).unwrap();
        assert_eq!(word(&memory, "R0"), Scalar::Int(8737));
        assert_eq!(word(&memory, "SD312"), Scalar::Int(1));
        memory.write(&arg("R2", "A32s"), Scalar::Int(-2)).unwrap();
        assert_eq!(memory.read(&arg("ZR32770", "A32s")), Ok(Scalar::Int(-2)));

        // The trial goes on in the same block after it is saved.
        let bytes = bincode::serialize(&memory.words).unwrap();
        memory.words = bincode::deserialize(&bytes).unwrap();
        assert_eq!(memory.file_register_block(), 0);
        memory.restore_file_register_block(1).unwrap();
        assert_eq!(word(&memory, "R0"), Scalar::Int(8737));

        // 3405H outside the file, and 2820H outside the block or the file.
        for block in [2, -1] {
            assert!(memory.select_file_register_block(block).unwrap_err().contains("file_register_block_range"));
        }
        memory.select_file_register_block(0).unwrap();
        memory.write(&arg("Z1", "A16"), Scalar::Int(1)).unwrap();
        for (area, last) in [("R", 32767), ("ZR", 65535)] {
            let place = Place::Indexed { base: (area.into(), last), register: 1, word: true, long: false };
            let indexed = Arg { place, code: Code::Word };
            assert!(memory.read(&indexed).unwrap_err().contains("2820H"), "{area}");
            assert!(memory.write(&indexed, Scalar::Int(7)).unwrap_err().contains("2820H"), "{area}");
        }
        assert!(memory.read(&arg("R32767", "A32s")).unwrap_err().contains("2820H"));
        assert!(!memory.try_physical_word_block(&arg("R32760", "A16"), &arg("D60", "A16"), 20, false).unwrap());

        // R and ZR overlap as one memory.
        let cells = |raw: &str| [arg(raw, "A16")];
        assert!(memory.validate_disjoint_words(&cells("R5"), &cells("ZR5")).is_err());
        memory.select_file_register_block(1).unwrap();
        assert!(memory.validate_disjoint_words(&cells("R5"), &cells("ZR5")).is_ok());
    }

    #[test]
    fn initial_words_of_the_file_register_are_checked_before_they_are_loaded() {
        let load = |words: &[(&str, u32, Vec<u16>)]| {
            let words: Vec<_> = words.iter().map(|(area, start, values)| (*area, *start, values)).collect();
            let state = serde_json::json!({"words": words, "bits": [], "labels": null, "timers": []});
            let state = serde_json::from_value(state).unwrap();
            let mut memory = Memory { qdr: Some(("3:FILEREG".into(), 65536)), ..Default::default() };
            memory.load_cells(&state).map(|()| memory)
        };
        let memory = load(&[("R", 32766, vec![7, 8]), ("ZR", 32767, vec![8, 9])]).unwrap();
        for (raw, value) in [("ZR32766", 7), ("R32767", 8), ("ZR32768", 9)] {
            assert_eq!(memory.read(&Arg::parse(raw, "A16", false).unwrap()), Ok(Scalar::Int(value)));
        }
        for (words, reason) in [
            (vec![("R", 32767, vec![1, 2])], "2820H"),
            (vec![("ZR", 65535, vec![1, 2])], "2820H"),
            (vec![("R", 4, vec![0, 7]), ("ZR", 5, vec![8])], "R5 and ZR5"),
            (vec![("SD", 311, vec![0, 1])], "SD312"),
        ] {
            assert!(load(&words).err().unwrap().contains(reason), "{reason}");
        }
    }

    #[test]
    fn a_state_that_kept_r_apart_from_zr_moves_or_stops() {
        let load = |cells: &[(&str, u32, u16)]| -> std::result::Result<super::bank::DeviceBank<WordCell>, String> {
            let old: BTreeMap<Device, WordCell> =
                cells.iter().map(|&(area, n, value)| ((area.into(), n), value.into())).collect();
            bincode::deserialize(&bincode::serialize(&old).unwrap()).map_err(|error| error.to_string())
        };
        let moved = load(&[("R", 5, 7), ("ZR", 6, 8)]).unwrap();
        assert!(matches!(moved.get("ZR", 5), Some(WordCell::Number(7))));
        assert!(load(&[("R", 5, 7), ("ZR", 5, 8)]).err().unwrap().contains("R5 apart from ZR5"));
    }

    #[test]
    fn assigned_scalars_on_decimal_devices_behave_like_device_operands() {
        // GX Works3 global labels: INT -> D210, DINT -> D300, REAL -> D310,
        // LREAL -> R400, BOOL -> M120.
        let mut memory = Memory::default();
        let (int, dint, real, lreal, flag) =
            ("_lid/9/1", "_lid/9/2", "_lid/9/3", "_lid/9/4", "_lid/9/5");
        memory.label_device_aliases = BTreeMap::from([
            (int.into(), ("D".into(), 210)),
            (dint.into(), ("D".into(), 300)),
            (real.into(), ("D".into(), 310)),
            (lreal.into(), ("R".into(), 400)),
            (flag.into(), ("M".into(), 120)),
        ]);
        memory.load_member_layout(&gx3sim_ir::LabelShapes {
            declarations: BTreeMap::from([
                (int.into(), (Some(4), vec![])),
                (dint.into(), (Some(5), vec![])),
                (real.into(), (Some(6), vec![])),
                (lreal.into(), (Some(7), vec![])),
                (flag.into(), (Some(1), vec![])),
            ]),
            fb_tables: vec![],
            member_locations: vec![],
            member_at: vec![],
        });
        let arg = |raw: &str, code: &str| Arg::parse(raw, code, true).unwrap();
        fn memory_word(memory: &Memory, area: &str, n: u32) -> Result<u16> {
            memory.device_snapshot().word(&(area.into(), n))
        }

        // INT: label write reaches D210, and a D210 write shows in the label.
        memory.write(&arg(int, "A16s"), Scalar::Int(-5)).unwrap();
        assert_eq!(memory.read(&arg("D210", "A16u")), Ok(Scalar::Int(65531)));
        memory.write(&arg("D210", "A16s"), Scalar::Int(33)).unwrap();
        assert_eq!(memory.read(&arg(int, "A16s")), Ok(Scalar::Int(33)));

        // DINT: low word first, exactly like DMOV K70000 D300.
        memory.write(&arg(dint, "A32s"), Scalar::Int(70000)).unwrap();
        assert_eq!(memory_word(&memory, "D", 300), Ok(4464));
        assert_eq!(memory_word(&memory, "D", 301), Ok(1));
        assert_eq!(memory.read(&arg("D300", "A32s")), Ok(Scalar::Int(70000)));
        memory.write(&arg("D300", "A32s"), Scalar::Int(-70000)).unwrap();
        assert_eq!(memory.read(&arg(dint, "A32s")), Ok(Scalar::Int(-70000)));
        assert_eq!(
            memory.held_devices(&arg(dint, "A32s")),
            Some(("D".into(), 300, 301))
        );
        assert_eq!(memory.input_slot(&arg(dint, "A32s"), dint).unwrap(), "D300:32");
        assert!(memory.read(&arg(dint, "A16s")).is_err());
        assert!(memory.read(&arg(int, "A32s")).is_err());

        // REAL: two words, shared both ways.
        let value = Scalar::Float(Real32::from_bits(1.5f32.to_bits()).unwrap());
        memory.write(&arg(real, "Ar32"), value).unwrap();
        assert_eq!(memory.read(&arg("D310", "Ar32")), Ok(value));
        assert_eq!(memory_word(&memory, "D", 311), Ok(0x3fc0));
        memory.write(&arg("D311", "A16"), Scalar::Int(0x4000)).unwrap();
        assert_eq!(
            memory.read(&arg(real, "Ar32")),
            Ok(Scalar::Float(Real32::from_bits(0x4000_0000).unwrap()))
        );
        assert_eq!(
            memory.held_devices(&arg(real, "Ar32")),
            Some(("D".into(), 310, 311))
        );

        // LREAL: four words on R.
        memory.write(&arg(lreal, "Ar64"), Scalar::LongReal(-2.25)).unwrap();
        assert_eq!(memory.read(&arg("R400", "Ar64")), Ok(Scalar::LongReal(-2.25)));
        assert_eq!(memory_word(&memory, "R", 403), Ok(0xc002));
        assert_eq!(
            memory.held_devices(&arg(lreal, "Ar64")),
            Some(("R".into(), 400, 403))
        );
        assert_eq!(memory.input_slot(&arg(lreal, "Ar64"), lreal).unwrap(), "R400:64");

        // BOOL on M, with the decimal M spelling in the input slot.
        memory.write(&arg(flag, "Abl"), Scalar::Bool(true)).unwrap();
        assert_eq!(memory.read(&arg("M120", "Abl")), Ok(Scalar::Bool(true)));
        memory.write(&arg("M120", "Abl"), Scalar::Bool(false)).unwrap();
        assert_eq!(memory.read(&arg(flag, "Abl")), Ok(Scalar::Bool(false)));
        assert_eq!(
            memory.held_devices(&arg(flag, "Abl")),
            Some(("M".into(), 120, 120))
        );
        assert_eq!(memory.input_slot(&arg(flag, "Abl"), flag).unwrap(), "M120");
        assert!(memory.read(&arg(flag, "A16")).is_err());

        // No label cell was made; the digest matches plain device writes.
        assert!(memory.labels.is_empty());
        let mut direct = Memory::default();
        direct.write(&arg("D210", "A16s"), Scalar::Int(33)).unwrap();
        direct.write(&arg("D300", "A32s"), Scalar::Int(-70000)).unwrap();
        direct.write(&arg("D310", "Ar32"), value).unwrap();
        direct.write(&arg("D311", "A16"), Scalar::Int(0x4000)).unwrap();
        direct.write(&arg("R400", "Ar64"), Scalar::LongReal(-2.25)).unwrap();
        direct.write(&arg("M120", "Abl"), Scalar::Bool(false)).unwrap();
        assert_eq!(memory.digest(), direct.digest());
    }

    #[test]
    fn labels_assigned_to_special_devices_are_those_devices() {
        let mut memory = Memory::default();
        memory.label_device_aliases = BTreeMap::from([
            ("_lid/9/1".into(), ("SM".into(), 52)),
            ("_lid/9/2".into(), ("SM".into(), 400)),
            ("_lid/9/3".into(), ("SD".into(), 200)),
        ]);
        let arg = |raw: &str, code: &str| Arg::parse(raw, code, true).unwrap();
        memory.write(&arg("SM52", "Abl"), Scalar::Bool(true)).unwrap();
        memory.write(&arg("SD200", "A16"), Scalar::Int(77)).unwrap();
        assert_eq!(memory.read(&arg("_lid/9/1", "Abl")), Ok(Scalar::Bool(true)));
        assert_eq!(memory.read(&arg("_lid/9/2", "Abl")), Ok(Scalar::Bool(true)));
        assert_eq!(memory.read(&arg("_lid/9/3", "A16")), Ok(Scalar::Int(77)));
        memory.write(&arg("_lid/9/1", "Abl"), Scalar::Bool(false)).unwrap();
        assert_eq!(memory.read(&arg("SM52", "Abl")), Ok(Scalar::Bool(false)));
        // The relays the CPU drives stay read-only under their label name too.
        let refused = memory.write(&arg("_lid/9/2", "Abl"), Scalar::Bool(false));
        assert!(refused.unwrap_err().contains("special_relay_write"));
    }

    #[test]
    fn assigned_scalar_outside_supported_areas_is_refused() {
        let mut memory = Memory::default();
        memory.label_device_aliases = BTreeMap::from([
            ("_lid/9/1".into(), ("DX".into(), 0)),
            ("_lid/9/2".into(), ("Z".into(), 0)),
        ]);
        for (id, code) in [("_lid/9/1", "Abl"), ("_lid/9/2", "A16")] {
            assert!(memory.read(&Arg::parse(id, code, true).unwrap()).is_err());
        }
        assert!(gx3sim_ir::valid_scalar_device_alias("ZR", Some(5), 10));
        assert!(gx3sim_ir::valid_scalar_device_alias("X", Some(1), 0x10));
        assert!(!gx3sim_ir::valid_scalar_device_alias("D", Some(1), 0));
        assert!(!gx3sim_ir::valid_scalar_device_alias("M", Some(4), 0));
        assert!(!gx3sim_ir::valid_scalar_device_alias("Z", Some(4), 0));
        assert!(!gx3sim_ir::valid_scalar_device_alias("SD", Some(1), 0));
        assert!(!gx3sim_ir::valid_scalar_device_alias("SM", Some(4), 0));
        assert!(!gx3sim_ir::valid_scalar_device_alias("D", Some(7), u32::MAX - 2));
        assert!(gx3sim_ir::valid_scalar_device_alias("D", Some(7), u32::MAX - 3));
    }

    #[test]
    fn assigned_structure_real_shares_two_decimal_device_words() {
        let mut memory = Memory::default();
        let member = "_lid/20/5";
        let path = "I{b=l{id=_lid/10/1}:m=pl{id=_lid/20/5}}";
        memory.label_device_aliases.insert(path.into(), ("D".into(), 11008));
        memory.scalar_storage.insert(member.into(), Code::Real32);
        let named = Arg::parse(path, "Ar32", true).unwrap();
        let member_copy = Arg::parse(&member_key("_lid/10/1", member), "Ar32", true).unwrap();
        let physical = Arg::parse("D11008", "Ar32", true).unwrap();
        let fifty = Scalar::Float(Real32::from_bits(50f32.to_bits()).unwrap());
        memory.write(&member_copy, fifty).unwrap();
        assert_eq!(memory.read(&physical), Ok(fifty));
        assert_eq!(memory.read(&named), Ok(fifty));
        assert_eq!(memory.device_snapshot().word(&("D".into(), 11009)), Ok(0x4248));
        assert_eq!(memory.input_slot(&named, path).unwrap(), "D11008:32");
        assert_eq!(memory.held_devices(&named), Some(("D".into(), 11008, 11009)));
        assert!(memory.read(&Arg::parse(path, "A16", false).unwrap()).is_err());
    }

    #[test]
    fn members_at_any_depth_and_elements_of_member_arrays_are_their_devices() {
        let (owner, inner) = ("l{id=_lid/10/1}", "I{b=l{id=_lid/10/1}:m=pl{id=_lid/20/3}}");
        let row = format!("I{{b={owner}:m=pl{{id=_lid/20/1}}}}");
        let nested = format!("I{{b={inner}:m=pl{{id=_lid/30/1}}}}");
        let flag = format!("I{{b={inner}:m=pl{{id=_lid/30/2}}}}");
        let mut memory = Memory::default();
        let shapes: gx3sim_ir::LabelShapes = serde_json::from_value(serde_json::json!({
            "declarations": {
                "_lid/10/1": [99, []], "_lid/20/1": [5, [[1, 3]]], "_lid/20/3": [99, []],
                "_lid/30/1": [4, []], "_lid/30/2": [1, []]
            },
            "member_locations": [], "member_at": [], "fb_tables": []
        }))
        .unwrap();
        memory.load_member_layout(&shapes);
        memory.label_device_aliases =
            BTreeMap::from([(row.clone(), ("ZR".into(), 40)), (nested.clone(), ("W".into(), 0x1F))]);
        memory.label_bit_aliases = BTreeMap::from([(flag.clone(), (("W".into(), 0x1F), 15))]);
        let arg = |raw: &str, code: &str| Arg::parse(raw, code, true).unwrap();

        // DINT[1..3] at ZR40: the last element is ZR44 and ZR45.
        let last = arg(&format!("A{{a={row}:i=[c{{s=K_1:v=3:t=3:si=s}}]}}"), "A32s");
        memory.write(&last, Scalar::Int(70_000)).unwrap();
        assert_eq!(memory.read(&arg("ZR44", "A32s")), Ok(Scalar::Int(70_000)));

        // The BOOL is a bit of the word next to it.
        memory.write(&arg(&nested, "A16s"), Scalar::Int(1)).unwrap();
        memory.write(&arg(&flag, "Abl"), Scalar::Bool(true)).unwrap();
        assert_eq!(memory.read(&arg("W1F", "A16")), Ok(Scalar::Int(0x8001)));
        assert_eq!(memory.input_slot(&arg(&flag, "Abl"), &flag).unwrap(), "W1F.F");
        memory.write(&arg("W1F", "A16s"), Scalar::Int(1)).unwrap();
        assert_eq!(memory.read(&arg(&flag, "Abl")), Ok(Scalar::Bool(false)));
        assert!(memory.read(&arg(&flag, "A16s")).is_err());

        // Writing the word from outside releases an input on the bit, also without a label on the word.
        memory.label_device_aliases.clear();
        assert_eq!(memory.held_devices(&arg(&flag, "Abl")), Some(("W".into(), 0x1F, 0x1F)));
        assert_eq!(memory.input_slot(&arg(&flag, "Abl"), &flag).unwrap(), "W1F.F");
    }

    #[test]
    fn indeterminate_transfers_share_the_assigned_physical_cell() {
        let mut memory = Memory::default();
        for (label, area, code, raw) in [
            ("_lid/20/1", "W", "A16s", "W1"),
            ("_lid/20/2", "B", "Abl", "B1"),
        ] {
            memory
                .label_device_aliases
                .insert(label.into(), (area.into(), 1));
            let physical = Arg::parse(raw, code, true).unwrap();
            let assigned = Arg::parse(label, code, true).unwrap();
            let unknown = TransferValue::Unknown(UnwrittenValue::whole("unset output"));
            memory.write_transfer(&assigned, unknown.clone()).unwrap();
            assert_eq!(memory.read_transfer(&physical), Ok(unknown.clone()));
            memory.write_transfer(&physical, unknown.clone()).unwrap();
            assert_eq!(memory.read_transfer(&assigned), Ok(unknown));
            assert!(memory.read(&assigned).is_err());
        }
        let partial = TransferValue::Unknown(UnwrittenValue::partial("unset".into(), 2, 2));
        let assigned = Arg::parse("_lid/20/1", "A16s", true).unwrap();
        memory.write_transfer(&assigned, partial.clone()).unwrap();
        let physical = Arg::parse("W1", "A16u", true).unwrap();
        assert_eq!(memory.read_transfer(&physical), Ok(partial));
        assert_eq!(memory.device_snapshot().word(&("W".into(), 1)), Ok(2));
        assert!(memory.labels.is_empty());
    }

    #[test]
    fn address_of_allocated_real_array_uses_word_offsets() {
        let owner = "_lid/10/1";
        let member = "_lid/20/1";
        let base = member_key(owner, member);
        let labels = gx3sim_ir::LabelShapes {
            declarations: BTreeMap::from([(member.into(), (Some(6), vec![(-1, 3)]))]),
            fb_tables: vec![],
            member_locations: vec![(owner.into(), member.into(), 234, 38)],
            member_at: vec![],
        };
        let element = element_key(&base, 0);
        let address = Arg::address_source(&element, &labels).unwrap();
        assert_eq!(address.base, base);
        assert_eq!(address.offset, 2);
        let mut memory = Memory::default();
        memory.load_member_layout(&labels);
        let real = memory.address_target(&address, 0, Code::Real32).unwrap();
        let value = Scalar::Float(Real32::from_bits(0x3f99_1234).unwrap());
        memory.write(&real, value).unwrap();
        assert_eq!(memory.read(&real).unwrap(), value);
        for (offset, expected) in [(0, 0x1234), (1, 0x3f99)] {
            let word = memory.address_target(&address, offset, Code::Word).unwrap();
            assert_eq!(memory.read(&word).unwrap(), Scalar::Int(expected));
        }
        assert!(memory.address_target(&address, 1, Code::Real32).is_err());
        assert!(memory.address_target(&address, 4, Code::Word).is_err());
    }

    #[test]
    fn a_long_index_register_moves_a_device_by_a_32_bit_offset() {
        let mut memory = Memory::default();
        let arg = |raw: &str, code: &str| Arg::parse(raw, code, true).unwrap();
        let moved = arg("M{b=d{s=ZR:a=16:vt=nn}:m=d{s=LZs:a=1:vt=nn}}", "A16");
        memory.write(&arg("LZ0", "A32s"), Scalar::Int(7)).unwrap();
        memory.write(&arg("d{s=LZ:a=1:vt=nn}", "A32s"), Scalar::Int(320_000)).unwrap();
        memory.write(&moved, Scalar::Int(5)).unwrap();
        assert_eq!(memory.read(&arg("ZR320016", "A16")).unwrap(), Scalar::Int(5));
        assert_eq!(memory.read(&arg("LZ0", "A32s")).unwrap(), Scalar::Int(7));
        assert_eq!(moved.trace_target().as_deref(), Some("ZR16LZ1"));
        memory.write(&arg("LZ1", "A32s"), Scalar::Int(-17)).unwrap();
        assert_eq!(memory.read(&moved), Err("device_out_of_range".into()));
        assert!(Arg::parse("LZ0", "A16", true).is_err());
    }

    #[test]
    fn members_of_timer_labels_are_read_from_the_timer_or_refused() {
        let labels = gx3sim_ir::LabelShapes {
            declarations: [
                ("_lid/1/1".to_owned(), (Some(12), vec![])),
                ("_lid/1/2".to_owned(), (Some(14), vec![])),
                ("_lid/1/3".to_owned(), (Some(12), vec![(0, 4)])),
            ]
            .into(),
            fb_tables: vec![],
            member_locations: vec![],
            member_at: vec![],
        };
        let member = |owner: &str, row: i64| format!("I{{b={owner}:m=pl{{id=_lid/9/{row}}}}}");
        let parse = |raw: &str, code: &str| Arg::for_ld(raw, code, false, &labels);
        let timer = "l{id=_lid/1/1}";
        let mut memory = Memory::default();
        memory.set_timing_image("_lid/1/1", 7, true, true);
        memory.set_timing_image("_lid/1/2", 70000, false, true);
        let read = |raw: &str, code: &str| memory.read(&parse(raw, code).unwrap()).unwrap();
        assert_eq!(read(&member(timer, 3), "A16"), Scalar::Int(7));
        assert_eq!(read(&member(timer, 1), "Abl"), Scalar::Bool(true));
        assert_eq!(read(&member("l{id=_lid/1/2}", 3), "A32"), Scalar::Int(70000));
        // A write to a member, while the label itself still takes OUT and RST.
        assert!(Arg::for_ld(&member(timer, 1), "Abl", true, &labels).is_err());
        assert!(Arg::for_ld(&member(timer, 3), "A16", true, &labels).is_err());
        assert!(Arg::for_ld("_lid/1/1", "Abl", true, &labels).unwrap().timer().is_some());
        assert_eq!(read(&member(timer, 2), "Abl"), Scalar::Bool(true));
        assert!(Arg::for_ld(&member(timer, 2), "Abl", true, &labels).is_err());
        // A width that differs, and an element of an array of timers.
        assert!(parse(&member(timer, 3), "A32").is_err());
        assert!(parse(&member("A{a=l{id=_lid/1/3}:i=[c{s=K_1:v=1:si=s}]}", 3), "A16").is_err());
    }
}
