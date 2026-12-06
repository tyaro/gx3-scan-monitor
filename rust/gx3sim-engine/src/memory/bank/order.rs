//! The canonical address order depends on occupancy, not cell values.
use super::{Page, PAGE_WORDS};
use std::{collections::BTreeMap, sync::Arc};

pub(super) struct DeviceOrder {
    entries: Vec<Entry>,
    keys: String,
}

struct Entry {
    address: u32,
    page: u32,
    key_end: usize,
}

impl DeviceOrder {
    pub(super) fn new<T>(area: &str, pages: &BTreeMap<u32, Arc<Page<T>>>) -> Self {
        let mut cells = Vec::new();
        for (page, (&number, data)) in pages.iter().enumerate() {
            cells.extend(data.iter().map(|(offset, _)| {
                let address = number * PAGE_WORDS as u32 + u32::from(offset);
                (device_order(address), address, page as u32)
            }));
        }
        let mut order = Self {
            entries: Vec::with_capacity(cells.len()),
            keys: String::with_capacity(14 * cells.len()),
        };
        let (Some(&(first_rank, first, _)), Some(&(last_rank, last, _))) =
            (cells.first(), cells.last())
        else {
            return order;
        };
        // The bank already visits equal-width addresses in canonical order.
        if first_rank & 15 != last_rank & 15 {
            if first == 0 && u64::from(last) + 1 == cells.len() as u64 {
                order.push(area, 0, cells[0].2);
                let mut address = 1;
                for _ in 0..last {
                    order.push(area, address, cells[address as usize].2);
                    address = next_decimal_address(address, last);
                }
                return order;
            }
            cells.sort_unstable_by_key(|&(rank, _, _)| rank);
        }
        for (_, address, page) in cells {
            order.push(area, address, page);
        }
        order
    }

    fn push(&mut self, area: &str, address: u32, page: u32) {
        self.keys.push_str("[\"");
        self.keys.push_str(area);
        self.keys.push_str("\",");
        self.keys.push_str(itoa::Buffer::new().format(address));
        self.keys.push_str("],");
        self.entries.push(Entry {
            address,
            page,
            key_end: self.keys.len(),
        });
    }

    pub(super) fn visit<T>(&self, pages: &[&Page<T>], mut visit: impl FnMut(u32, &str, &T)) {
        let mut key_start = 0;
        for entry in &self.entries {
            let offset = (entry.address % PAGE_WORDS as u32) as u8;
            let value = pages[entry.page as usize]
                .get(offset)
                .expect("digest order covers registered cells");
            visit(entry.address, &self.keys[key_start..entry.key_end], value);
            key_start = entry.key_end;
        }
    }
}

fn device_order(address: u32) -> u64 {
    const POWERS: [u64; 10] = [
        1,
        10,
        100,
        1_000,
        10_000,
        100_000,
        1_000_000,
        10_000_000,
        100_000_000,
        1_000_000_000,
    ];
    let exponent = address.checked_ilog10().unwrap_or(0) as usize;
    // The digits determine lexical order. The digit count breaks ties
    // between a prefix and its zero extensions.
    ((u64::from(address) * POWERS[9 - exponent]) << 4) | exponent as u64
}

fn next_decimal_address(mut address: u32, last: u32) -> u32 {
    if address <= last / 10 {
        return address * 10;
    }
    while address == last || address % 10 == 9 {
        address /= 10;
    }
    address + 1
}
