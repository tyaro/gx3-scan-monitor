//! Device storage grouped by area and numeric address. END snapshots share
//! immutable pages, and the next write copies only the page it changes.
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use super::Device;
mod order;
use order::DeviceOrder;

const PAGE_WORDS: usize = 64;
const SPARSE_LIMIT: usize = 8;
const AREAS: [&str; 18] = [
    "B", "D", "DY", "F", "L", "LZ", "M", "R", "SB", "SD", "SM", "SW", "V", "W", "X", "Y", "Z", "ZR",
];

fn area_index(area: &str) -> Option<usize> {
    Some(match area.as_bytes() {
        b"B" => 0,
        b"D" => 1,
        b"DY" => 2,
        b"F" => 3,
        b"L" => 4,
        b"LZ" => 5,
        b"M" => 6,
        b"R" => 7,
        b"SB" => 8,
        b"SD" => 9,
        b"SM" => 10,
        b"SW" => 11,
        b"V" => 12,
        b"W" => 13,
        b"X" => 14,
        b"Y" => 15,
        b"Z" => 16,
        b"ZR" => 17,
        _ => return None,
    })
}

#[derive(Clone)]
enum Page<T> {
    Sparse(Vec<(u8, T)>),
    Dense(Box<[Option<T>; PAGE_WORDS]>),
}

impl<T> Default for Page<T> {
    fn default() -> Self {
        Self::Sparse(Vec::new())
    }
}

impl<T> Page<T> {
    fn set(&mut self, offset: u8, value: T) -> bool {
        let mut value = Some(value);
        let (cell, added) = self.get_or_insert(offset, || value.take().unwrap());
        if let Some(value) = value {
            *cell = value;
        }
        added
    }

    fn get(&self, offset: u8) -> Option<&T> {
        match self {
            Self::Sparse(cells) => cells
                .binary_search_by_key(&offset, |(position, _)| *position)
                .ok()
                .map(|index| &cells[index].1),
            Self::Dense(cells) => cells[usize::from(offset)].as_ref(),
        }
    }

    fn get_or_insert(&mut self, offset: u8, create: impl FnOnce() -> T) -> (&mut T, bool) {
        let sparse_index = match self {
            Self::Sparse(cells) => {
                Some(cells.binary_search_by_key(&offset, |(position, _)| *position))
            }
            Self::Dense(_) => None,
        };
        if let (Some(Err(_)), Self::Sparse(cells)) = (sparse_index, &mut *self) {
            if cells.len() == SPARSE_LIMIT {
                let mut dense = Box::new(std::array::from_fn(|_| None));
                for (position, value) in cells.drain(..) {
                    dense[usize::from(position)] = Some(value);
                }
                *self = Self::Dense(dense);
            }
        }
        match self {
            Self::Dense(cells) => {
                let slot = &mut cells[usize::from(offset)];
                let added = slot.is_none();
                (slot.get_or_insert_with(create), added)
            }
            Self::Sparse(cells) => match sparse_index.unwrap() {
                Ok(index) => (&mut cells[index].1, false),
                Err(index) => {
                    cells.insert(index, (offset, create()));
                    (&mut cells[index].1, true)
                }
            },
        }
    }

    fn iter(&self) -> PageIter<'_, T> {
        match self {
            Self::Sparse(cells) => PageIter::Sparse(cells.iter()),
            Self::Dense(cells) => PageIter::Dense(cells.iter().enumerate()),
        }
    }
}

enum PageIter<'a, T> {
    Sparse(std::slice::Iter<'a, (u8, T)>),
    Dense(std::iter::Enumerate<std::slice::Iter<'a, Option<T>>>),
}

impl<'a, T> Iterator for PageIter<'a, T> {
    type Item = (u8, &'a T);

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Sparse(cells) => cells.next().map(|(position, value)| (*position, value)),
            Self::Dense(cells) => cells
                .find_map(|(position, value)| value.as_ref().map(|value| (position as u8, value))),
        }
    }
}

#[derive(Clone)]
pub(super) struct DeviceBank<T> {
    areas: [BTreeMap<u32, Arc<Page<T>>>; AREAS.len()],
    digest_order: [OnceLock<Arc<DeviceOrder>>; AREAS.len()],
    len: usize,
    /// The first ZR of the block that RSET selected.
    block_start: u32,
}

impl<T> Default for DeviceBank<T> {
    fn default() -> Self {
        Self {
            areas: std::array::from_fn(|_| BTreeMap::new()),
            digest_order: std::array::from_fn(|_| OnceLock::new()),
            len: 0,
            block_start: 0,
        }
    }
}

/// R names the 32768 words of one block, and ZR numbers the words of all blocks.
pub(crate) const BLOCK_WORDS: u32 = 32768;

impl<T> DeviceBank<T> {
    /// The cell of a device. R is the ZR of the selected block, so R has no cells of its own.
    pub fn locate<'a>(&self, area: &'a str, address: u32) -> Option<(&'a str, u32)> {
        if area != "R" {
            return Some((area, address));
        }
        Some(("ZR", self.block_start.checked_add(address).filter(|_| address < BLOCK_WORDS)?))
    }

    pub fn select_block(&mut self, block: u32) {
        self.block_start = block * BLOCK_WORDS;
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn get(&self, area: &str, address: u32) -> Option<&T> {
        let (area, address) = self.locate(area, address)?;
        let pages = &self.areas[area_index(area)?];
        let page = pages.get(&(address / PAGE_WORDS as u32))?;
        page.get((address % PAGE_WORDS as u32) as u8)
    }

    /// Read adjacent words after the caller has checked that address + 1 fits.
    pub fn adjacent(&self, area: &str, address: u32) -> (Option<&T>, Option<&T>) {
        let Some((area, address)) = self.locate(area, address) else {
            return (None, None);
        };
        let Some(index) = area_index(area) else {
            return (None, None);
        };
        let pages = &self.areas[index];
        let page_id = address / PAGE_WORDS as u32;
        let offset = (address % PAGE_WORDS as u32) as u8;
        let page = pages.get(&page_id);
        let low = page.and_then(|page| page.get(offset));
        let high = if usize::from(offset) + 1 == PAGE_WORDS {
            pages.get(&(page_id + 1)).and_then(|page| page.get(0))
        } else {
            page.and_then(|page| page.get(offset + 1))
        };
        (low, high)
    }

    pub fn areas(&self) -> impl Iterator<Item = (&'static str, impl Iterator<Item = (u32, &T)>)> {
        AREAS.into_iter().zip(&self.areas).map(|(area, pages)| {
            let cells = pages.iter().flat_map(|(&page_id, page)| {
                page.iter().map(move |(offset, value)| {
                    (page_id * PAGE_WORDS as u32 + u32::from(offset), value)
                })
            });
            (area, cells)
        })
    }

    pub fn iter(&self) -> impl Iterator<Item = ((&str, u32), &T)> {
        self.areas()
            .flat_map(|(area, cells)| cells.map(move |(address, value)| ((area, address), value)))
    }

    pub fn visit_digest(&self, mut visit: impl FnMut(&str, u32, &str, &T)) {
        let mut pages = Vec::new();
        for (index, area) in AREAS.into_iter().enumerate() {
            let area_pages = &self.areas[index];
            if area_pages.is_empty() {
                continue;
            }
            let order = self.digest_order[index]
                .get_or_init(|| Arc::new(DeviceOrder::new(area, area_pages)));
            pages.clear();
            pages.extend(area_pages.values().map(Arc::as_ref));
            order.visit(&pages, |address, key, cell| visit(area, address, key, cell));
        }
    }
}

impl<T: Clone> DeviceBank<T> {
    pub fn insert(&mut self, area: &str, address: u32, value: T) {
        let (area, address) = self.locate(area, address).expect("validated device address");
        let index = area_index(area).expect("validated device area");
        let pages = &mut self.areas[index];
        let page = Arc::make_mut(pages.entry(address / PAGE_WORDS as u32).or_default());
        if page.set((address % PAGE_WORDS as u32) as u8, value) {
            self.len += 1;
            self.digest_order[index].take();
        }
    }

    /// Write a validated, contiguous device span, borrowing each page once.
    pub fn write_range(
        &mut self,
        area: &str,
        start: u32,
        values: &[u16],
        convert: impl Fn(u16) -> T,
    ) {
        self.write_span(area, start, values.len(), |index| convert(values[index]));
    }

    pub fn fill_range(&mut self, area: &str, start: u32, points: usize, value: T) {
        self.write_span(area, start, points, |_| value.clone());
    }

    fn write_span(&mut self, area: &str, start: u32, points: usize, value: impl Fn(usize) -> T) {
        let (area, start) = self.locate(area, start).expect("validated device address");
        let index = area_index(area).expect("validated device area");
        let pages = &mut self.areas[index];
        let previous_len = self.len;
        let mut written = 0;
        while written < points {
            let address = start + written as u32;
            let offset = (address % PAGE_WORDS as u32) as usize;
            let count = (PAGE_WORDS - offset).min(points - written);
            let page = Arc::make_mut(pages.entry(address / PAGE_WORDS as u32).or_default());
            for i in 0..count {
                self.len += usize::from(page.set((offset + i) as u8, value(written + i)));
            }
            written += count;
        }
        if self.len != previous_len {
            self.digest_order[index].take();
        }
    }

    pub fn get_or_insert(
        &mut self,
        area: &str,
        address: u32,
        create: impl FnOnce() -> T,
    ) -> &mut T {
        let (area, address) = self.locate(area, address).expect("validated device address");
        let index = area_index(area).expect("validated device area");
        let pages = &mut self.areas[index];
        let page = pages.entry(address / PAGE_WORDS as u32).or_default();
        let (value, added) =
            Arc::make_mut(page).get_or_insert((address % PAGE_WORDS as u32) as u8, create);
        if added {
            self.len += 1;
            self.digest_order[index].take();
        }
        value
    }

    pub fn fill_existing(&mut self, area: &str, value: T) {
        let pages = &mut self.areas[area_index(area).expect("validated device area")];
        for page in pages.values_mut() {
            match Arc::make_mut(page) {
                Page::Sparse(cells) => cells.iter_mut().for_each(|(_, cell)| *cell = value.clone()),
                Page::Dense(cells) => cells
                    .iter_mut()
                    .flatten()
                    .for_each(|cell| *cell = value.clone()),
            }
        }
    }
}

// Keep the flat map on disk so older checkpoint files still load. The
// ascending area and numeric address order also preserves origin interning.
impl<T: Serialize> Serialize for DeviceBank<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.len))?;
        for (key, value) in self.iter() {
            map.serialize_entry(&key, value)?;
        }
        map.end()
    }
}

impl<'de, T: Clone + Deserialize<'de>> Deserialize<'de> for DeviceBank<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let flat = BTreeMap::<Device, T>::deserialize(deserializer)?;
        let mut bank = Self::default();
        let mut first_block = Vec::new();
        for ((area, address), value) in flat {
            if area_index(&area).is_none() {
                return Err(serde::de::Error::custom(format!(
                    "unknown checkpoint device area: {area}"
                )));
            }
            if area == "R" {
                first_block.push((address, value));
            } else {
                bank.insert(&area, address, value);
            }
        }
        // Version 0.3.0 and earlier kept R apart from ZR, and ran block 0 only.
        for (address, value) in first_block {
            if address >= BLOCK_WORDS || bank.get("ZR", address).is_some() {
                return Err(serde::de::Error::custom(format!(
                    "a trial saved by version 0.3.0 or earlier has R{address} apart from ZR{address}: start a new trial"
                )));
            }
            bank.insert("ZR", address, value);
        }
        Ok(bank)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_layout_reuses_addresses_and_refreshes_on_added_cells() {
        let mut bank = DeviceBank::default();
        let collect = |bank: &DeviceBank<u16>| {
            let mut cells = Vec::new();
            bank.visit_digest(|_, address, key, value| {
                cells.push((address, key.to_owned(), *value));
            });
            cells
        };
        bank.insert("D", 64, 8);
        assert_eq!(collect(&bank), [(64, "[\"D\",64],".into(), 8)]);
        let index = area_index("D").unwrap();
        let order = Arc::clone(bank.digest_order[index].get().unwrap());
        let snapshot = bank.clone();
        bank.fill_existing("D", 9);
        assert!(Arc::ptr_eq(&order, bank.digest_order[index].get().unwrap()));
        assert_eq!(collect(&bank), [(64, "[\"D\",64],".into(), 9)]);

        bank.write_range("D", 63, &[1, 2, 3], |value| value);
        assert!(bank.digest_order[index].get().is_none());
        assert_eq!(
            collect(&bank),
            [
                (63, "[\"D\",63],".into(), 1),
                (64, "[\"D\",64],".into(), 2),
                (65, "[\"D\",65],".into(), 3),
            ]
        );
        *bank.get_or_insert("D", 10, || 0) = 4;
        assert!(bank.digest_order[index].get().is_none());
        assert_eq!(collect(&bank)[0], (10, "[\"D\",10],".into(), 4));
        assert_eq!(collect(&snapshot), [(64, "[\"D\",64],".into(), 8)]);

        let restored: DeviceBank<u16> =
            bincode::deserialize(&bincode::serialize(&bank).unwrap()).unwrap();
        assert!(restored.digest_order[index].get().is_none());
        assert_eq!(collect(&restored), collect(&bank));
    }

    #[test]
    fn flat_checkpoint_order_sparse_addresses_and_snapshot_isolation() {
        let mut parsed_areas = super::super::AREAS.to_vec();
        parsed_areas.push(super::super::LONG_REGISTERS);
        parsed_areas.sort_unstable();
        assert_eq!(parsed_areas, AREAS);
        for (index, area) in AREAS.into_iter().enumerate() {
            assert_eq!(area_index(area), Some(index));
        }
        assert_eq!(area_index("DW"), None);
        let flat: BTreeMap<_, _> = (0..12)
            .chain([63, 64, u32::MAX])
            .map(|address| (("D".to_string(), address), address as u16))
            .chain([(("W".to_string(), 10), 5)])
            .collect();
        let old_bytes = bincode::serialize(&flat).unwrap();
        let mut bank: DeviceBank<u16> = bincode::deserialize(&old_bytes).unwrap();
        assert_eq!(bincode::serialize(&bank).unwrap(), old_bytes);
        let snapshot = bank.clone();
        bank.insert("D", 0, 7);
        bank.insert("D", 65, 0);
        *bank.get_or_insert("W", 10, || panic!("present")) = 9;
        assert_eq!(bank.get("D", 65), Some(&0));
        assert_eq!(snapshot.get("D", 65), None);
        assert_eq!(snapshot.get("D", 0), Some(&0));
        assert_eq!(snapshot.get("D", u32::MAX), Some(&u16::MAX));
        assert_eq!(snapshot.get("W", 10), Some(&5));
        assert_eq!(snapshot.adjacent("D", 62), (None, Some(&63)));
        assert_eq!(snapshot.adjacent("D", 63), (Some(&63), Some(&64)));
        assert_eq!(bank.adjacent("D", 64), (Some(&64), Some(&0)));
        assert_eq!(
            snapshot.adjacent("D", u32::MAX - 1),
            (None, Some(&u16::MAX))
        );
        assert_eq!(bincode::serialize(&snapshot).unwrap(), old_bytes);
        bank.fill_existing("D", 6);
        assert_eq!(bank.get("D", 63), Some(&6));
        assert_eq!(bank.get("D", 12), None);
        assert_eq!(bank.get("W", 10), Some(&9));
    }
}
