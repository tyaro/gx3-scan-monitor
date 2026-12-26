//! A prepared FBD operand and a dynamically computed name address the same cell.
//! Checkpoints and END digests retain the external spelling and lexical order.
use super::{Code, Device, LabelValue, Scalar};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{
    collections::BTreeMap,
    fmt,
    ops::{Bound, Deref},
    sync::{Arc, OnceLock},
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub(super) struct LabelRef {
    name: String,
    #[serde(skip)]
    pub binding: Option<Arc<Binding>>,
}

pub(super) enum Binding {
    Scalar {
        slot: usize,
        code: Code,
        initial: Scalar,
    },
    Alias {
        device: Device,
        storage: Option<Code>,
    },
    /// A BOOL assigned to a bit of a word.
    Bit(Device, u8),
}

impl LabelRef {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn slot(&self) -> Option<usize> {
        match self.binding.as_deref() {
            Some(Binding::Scalar { slot, .. }) => Some(*slot),
            _ => None,
        }
    }
}

impl<T: Into<String>> From<T> for LabelRef {
    fn from(name: T) -> Self {
        Self {
            name: name.into(),
            binding: None,
        }
    }
}

impl Deref for LabelRef {
    type Target = str;
    fn deref(&self) -> &str {
        &self.name
    }
}

impl std::fmt::Debug for LabelRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.name, f)
    }
}
impl std::fmt::Display for LabelRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self)
    }
}

// Overlap tests compare the spelling, even if only one operand was bound.
impl PartialEq for LabelRef {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}
impl Eq for LabelRef {}
impl PartialOrd for LabelRef {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for LabelRef {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.name.cmp(&other.name)
    }
}

type Cell = (LabelValue, Option<Code>);
pub(crate) type LabelSlots = BTreeMap<String, usize>;

#[derive(Clone, Default)]
pub(super) struct LabelBank {
    slots: LabelSlots,
    cells: Vec<Option<Cell>>,
    dynamic: BTreeMap<String, Cell>,
    digest_types: OnceLock<Arc<String>>,
    digest_pivot: OnceLock<Option<String>>,
}

impl LabelBank {
    pub fn digest_size_hint(&self) -> usize {
        self.cells.len() + self.dynamic.len()
    }

    pub fn digest_split(&self) -> Option<&str> {
        self.digest_pivot
            .get_or_init(|| {
                // Any pivot preserves ordering, even if labels are added later.
                if self.dynamic.len() >= self.slots.len() {
                    self.dynamic.keys().nth(self.dynamic.len() / 2).cloned()
                } else {
                    self.slots.keys().nth(self.slots.len() / 2).cloned()
                }
            })
            .as_deref()
    }

    pub fn install(&mut self, slots: LabelSlots) {
        self.digest_types.take();
        self.digest_pivot.take();
        self.cells.resize_with(slots.len(), || None);
        self.slots = slots;
        // A named checkpoint may include both bound and dynamically created cells.
        self.dynamic.retain(|name, value| {
            if let Some(&slot) = self.slots.get(name) {
                self.cells[slot] = Some(value.clone());
                false
            } else {
                true
            }
        });
    }

    pub fn into_slots(self) -> LabelSlots {
        self.slots
    }

    fn slot(&self, key: &LabelRef) -> Option<usize> {
        key.slot().or_else(|| self.slots.get(&key.name).copied())
    }

    pub fn get(&self, key: &LabelRef) -> Option<&Cell> {
        match self.slot(key) {
            Some(slot) => self.cells[slot].as_ref(),
            None => self.dynamic.get(&key.name),
        }
    }

    pub fn insert(&mut self, key: &LabelRef, value: Cell) {
        let code = value.1;
        let previous = match self.slot(key) {
            Some(slot) => self.cells[slot].replace(value),
            None => self.dynamic.insert(key.name.clone(), value),
        };
        if self.digest_types.get().is_some() && previous.and_then(|cell| cell.1) != code {
            self.digest_types.take();
        }
    }

    pub fn word_value_mut(&mut self, key: &LabelRef) -> &mut LabelValue {
        let zero = || (LabelValue::Scalar(Scalar::Int(0)), None);
        let cell = match self.slot(key) {
            Some(slot) => self.cells[slot].get_or_insert_with(zero),
            None => self.dynamic.entry(key.name.clone()).or_insert_with(zero),
        };
        &mut cell.0
    }

    pub fn digest_types(&self) -> &Arc<String> {
        self.digest_types.get_or_init(|| {
            let mut text = String::new();
            for (key, (_, code)) in self.ordered() {
                if let Some(code) = code {
                    text.push_str("[\"types\",\"");
                    text.push_str(key);
                    text.push_str("\",\"");
                    text.push_str(code.name());
                    text.push_str("\"]\n");
                }
            }
            Arc::new(text)
        })
    }

    pub fn ordered(&self) -> impl Iterator<Item = (&String, &Cell)> {
        self.ordered_range((Bound::Unbounded, Bound::Unbounded))
    }

    pub fn ordered_range(
        &self,
        range: (Bound<&str>, Bound<&str>),
    ) -> impl Iterator<Item = (&String, &Cell)> {
        let mut slots = self
            .slots
            .range::<str, _>(range)
            .filter_map(|(key, &slot)| self.cells[slot].as_ref().map(|cell| (key, cell)))
            .peekable();
        let mut dynamic = self.dynamic.range::<str, _>(range).peekable();
        std::iter::from_fn(move || match (slots.peek(), dynamic.peek()) {
            (Some((a, _)), Some((b, _))) if a <= b => slots.next(),
            (_, Some(_)) => dynamic.next(),
            _ => slots.next(),
        })
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.get(&key.into()).is_some()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.ordered().next().is_none()
    }
}

#[cfg(test)]
impl std::ops::Index<&str> for LabelBank {
    type Output = Cell;
    fn index(&self, key: &str) -> &Cell {
        self.get(&key.into()).unwrap()
    }
}

impl Serialize for LabelBank {
    fn serialize<S: Serializer>(&self, out: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let count = self.cells.iter().flatten().count() + self.dynamic.len();
        let mut map = out.serialize_map(Some(count))?;
        for (key, value) in self.ordered() {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for LabelBank {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        Ok(Self {
            dynamic: Deserialize::deserialize(input)?,
            ..Self::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        element_key, Arg, Code, LabelValue, Memory, Place, Scalar, TransferValue, UnwrittenValue,
    };
    use super::*;
    use crate::initial::PreparedLabels;

    #[test]
    fn digest_type_records_change_with_types_and_survive_value_only_writes() {
        let mut bank = LabelBank::default();
        let static_key = "A".into();
        let dynamic_key = "B".into();
        bank.install(BTreeMap::from([("A".into(), 0)]));
        let typed = |value, code| (LabelValue::Scalar(Scalar::Int(value)), code);
        bank.insert(&dynamic_key, typed(10, Some(Code::Signed16)));
        bank.insert(&static_key, typed(20, Some(Code::Word)));
        let original = Arc::clone(bank.digest_types());
        assert_eq!(
            original.as_ref(),
            "[\"types\",\"A\",\"A16\"]\n[\"types\",\"B\",\"A16s\"]\n"
        );
        bank.insert(&static_key, typed(30, Some(Code::Word)));
        *bank.word_value_mut(&dynamic_key) = LabelValue::Scalar(Scalar::Int(40));
        assert!(Arc::ptr_eq(&original, bank.digest_types()));

        let mut other = bank.clone();
        other.insert(&dynamic_key, typed(0, None));
        assert_eq!(other.digest_types().as_ref(), "[\"types\",\"A\",\"A16\"]\n");
        assert!(Arc::ptr_eq(&original, bank.digest_types()));

        let data = bincode::serialize(&bank).unwrap();
        let restored: LabelBank = bincode::deserialize(&data).unwrap();
        assert!(restored.digest_types.get().is_none());
        assert_eq!(restored.digest_types().as_ref(), original.as_ref());
    }

    #[test]
    fn prepared_operands_share_named_and_indexed_cells_and_checkpoint_encoding() {
        let mut doc = gx3sim_ir::read_ir(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/relay.json"),
        )
        .unwrap();
        let raw = |name: &str, code| Arg::parse(name, code, true).unwrap();
        let name = "l{id=_lid/11/1}";
        let alias = "l{id=_lid/11/3}";
        let array = "_lid/11/4";
        doc.labels
            .declarations
            .insert(array.into(), (Some(1), vec![(-1, 3)]));
        doc.label_device_aliases
            .insert("_lid/11/3".into(), ("W".into(), 2));
        let initial = PreparedLabels::new(&gx3sim_ir::InitialLabels {
            declarations: vec![(("11".into(), 1), "65534".into())],
            individual: vec![],
            ambiguous: vec![],
            device_assigned: vec![],
        });
        let mut slots = LabelSlots::new();
        let mut bind = |mut arg: Arg| {
            arg.bind_label(&doc, &initial, &mut slots);
            arg
        };
        let label = bind(raw(name, "A16s"));
        let assigned = bind(raw(alias, "A16"));
        let invalid_alias = bind(raw(alias, "Abl"));
        let cell = element_key(array, -1);
        let fixed_element = bind(raw(&cell, "Abl"));
        let index = format!("A{{a=l{{id={array}}}:i=[d{{s=Z:a=1:vt=nn}}]}}");
        let variable_element = bind(Arg::for_ld(&index, "Abl", true, &doc.labels).unwrap());
        assert_eq!(slots.len(), 2);
        let mut memory = Memory::default();
        memory.initial_labels = initial;
        memory.label_device_aliases = doc.label_device_aliases;
        memory.install_label_slots(slots.clone());

        assert_eq!(memory.read(&label), Ok(Scalar::Int(-2)));
        let mut wide = label.clone();
        wide.code = Code::Double;
        assert_eq!(memory.read(&wide), Ok(Scalar::Int(65534)));
        assert_eq!(memory.digest(), Memory::default().digest());
        memory.write(&assigned, Scalar::Int(18)).unwrap();
        assert_eq!(memory.read(&raw("W2", "A16")), Ok(Scalar::Int(18)));
        assert_eq!(
            memory.read(&invalid_alias).unwrap_err(),
            "type_mismatch: _lid/11/3 as Abl"
        );
        let unset = TransferValue::Unknown(UnwrittenValue::whole("output"));
        memory.write_transfer(&label, unset.clone()).unwrap();
        assert_eq!(memory.read_transfer(&raw(name, "A16s")), Ok(unset));
        memory.write(&raw(name, "A16"), Scalar::Int(65535)).unwrap();
        assert_eq!(memory.read(&label), Ok(Scalar::Int(-1)));

        memory.write(&raw("Z1", "A16s"), Scalar::Int(-1)).unwrap();
        memory.write(&variable_element, Scalar::Bool(true)).unwrap();
        assert_eq!(memory.read(&fixed_element), Ok(Scalar::Bool(true)));
        memory.write(&fixed_element, Scalar::Bool(false)).unwrap();
        assert_eq!(memory.read(&variable_element), Ok(Scalar::Bool(false)));
        memory.write(&raw("Z1", "A16s"), Scalar::Int(1)).unwrap();
        memory.write(&variable_element, Scalar::Bool(true)).unwrap();
        assert_eq!(memory.read(&fixed_element), Ok(Scalar::Bool(false)));
        assert_eq!(
            memory.read(&raw(&element_key(array, 1), "Abl")),
            Ok(Scalar::Bool(true))
        );
        memory.write(&raw("Z1", "A16s"), Scalar::Int(2)).unwrap();
        assert!(memory.read(&variable_element).is_err());

        let old_format = BTreeMap::from([
            (
                name.to_string(),
                (LabelValue::Scalar(Scalar::Int(65535)), Some(Code::Word)),
            ),
            (
                cell,
                (LabelValue::Scalar(Scalar::Bool(false)), Some(Code::Bool)),
            ),
            (
                element_key(array, 1),
                (LabelValue::Scalar(Scalar::Bool(true)), Some(Code::Bool)),
            ),
        ]);
        let bytes = bincode::serialize(&old_format).unwrap();
        assert_eq!(bytes, bincode::serialize(&memory.labels).unwrap());
        let mut resumed = Memory::default();
        resumed.labels = bincode::deserialize(&bytes).unwrap();
        resumed.install_label_slots(slots);
        assert_eq!(resumed.read(&label), Ok(Scalar::Int(-1)));
        assert_eq!(resumed.read(&fixed_element), Ok(Scalar::Bool(false)));
        assert_eq!(
            resumed.read(&raw(&element_key(array, 1), "Abl")),
            Ok(Scalar::Bool(true))
        );
        let decoded: Arg = bincode::deserialize(&bincode::serialize(&label).unwrap()).unwrap();
        assert!(matches!(&decoded.place, Place::Label(key) if key.binding.is_none()));
        assert_eq!(resumed.read(&decoded), resumed.read(&label));
    }
}
