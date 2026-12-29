//! Reads the streams of an OLE compound file from memory.
//!
//! A `.gxw` is one, and its `_hdb` stream is another. Only the streams
//! directly under the root are listed: GX Works2 puts everything there.
use std::collections::{BTreeMap, BTreeSet};

type Result<T> = std::result::Result<T, String>;

const SIGNATURE: [u8; 8] = [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1];
/// Sector numbers from here up are marks, not sectors.
const LAST_SECTOR: u32 = 0xffff_fffa;
const END: u32 = 0xffff_fffe;
const NONE: u32 = 0xffff_ffff;
const MINI_SECTOR: usize = 64;
const MINI_LIMIT: usize = 4096;

pub(super) struct Compound<'a> {
    bytes: &'a [u8],
    shift: u32,
    fat: Vec<u32>,
    mini_fat: Vec<u32>,
    mini: Vec<u8>,
    streams: BTreeMap<String, (u32, usize)>,
}

fn broken(what: &str) -> String {
    format!("複合ファイルを読めません（{what}）。")
}

fn u16_at(bytes: &[u8], at: usize) -> Result<u16> {
    let end = at.checked_add(2).ok_or_else(|| broken("位置"))?;
    let part = bytes
        .get(at..end)
        .ok_or_else(|| broken("途中で終わっている"))?;
    Ok(u16::from_le_bytes([part[0], part[1]]))
}

fn u32_at(bytes: &[u8], at: usize) -> Result<u32> {
    let end = at.checked_add(4).ok_or_else(|| broken("位置"))?;
    let part = bytes
        .get(at..end)
        .ok_or_else(|| broken("途中で終わっている"))?;
    Ok(u32::from_le_bytes([part[0], part[1], part[2], part[3]]))
}

fn words(bytes: &[u8]) -> impl Iterator<Item = u32> + '_ {
    bytes
        .chunks_exact(4)
        .map(|word| u32::from_le_bytes([word[0], word[1], word[2], word[3]]))
}

fn sector(bytes: &[u8], shift: u32, number: u32) -> Result<&[u8]> {
    let size = 1_usize << shift;
    (number < LAST_SECTOR)
        .then_some(number as usize)
        .and_then(|number| number.checked_add(1)?.checked_mul(size))
        .and_then(|start| bytes.get(start..start.checked_add(size)?))
        .ok_or_else(|| broken("セクターがファイルの外"))
}

/// The sectors of a chain. A chain longer than the table goes round.
fn chain(table: &[u32], first: u32) -> Result<Vec<u32>> {
    let (mut found, mut next) = (Vec::new(), first);
    while next != END {
        if found.len() >= table.len() {
            return Err(broken("セクターの連鎖が終わらない"));
        }
        let following = *table
            .get(next as usize)
            .ok_or_else(|| broken("セクターの連鎖が表の外"))?;
        found.push(next);
        next = following;
    }
    Ok(found)
}

impl<'a> Compound<'a> {
    pub(super) fn new(bytes: &'a [u8]) -> Result<Self> {
        if !bytes.starts_with(&SIGNATURE) {
            return Err("GX Works2 の単一ファイル形式（.gxw）ではありません。".into());
        }
        let (version, shift) = (u16_at(bytes, 26)?, u32::from(u16_at(bytes, 30)?));
        if u16_at(bytes, 28)? != 0xfffe
            || !matches!((version, shift), (3, 9) | (4, 12))
            || u16_at(bytes, 32)? != 6
            || u32_at(bytes, 56)? as usize != MINI_LIMIT
        {
            return Err(broken("見たことのないヘッダー"));
        }
        let sectors = bytes.len() >> shift;
        // The first 109 sectors of the FAT are in the header, the rest in a chain.
        let mut fat_sectors = words(bytes.get(76..512).ok_or_else(|| broken("ヘッダー"))?)
            .filter(|&number| number != NONE)
            .collect::<Vec<_>>();
        let (mut next, mut seen) = (u32_at(bytes, 68)?, BTreeSet::new());
        while next != END && next != NONE {
            if !seen.insert(next) {
                return Err(broken("FAT の一覧が終わらない"));
            }
            let list = words(sector(bytes, shift, next)?).collect::<Vec<_>>();
            let (last, numbers) = list.split_last().ok_or_else(|| broken("FAT の一覧"))?;
            fat_sectors.extend(numbers.iter().filter(|&&number| number != NONE));
            next = *last;
        }
        if fat_sectors.len() != u32_at(bytes, 44)? as usize || fat_sectors.len() > sectors {
            return Err(broken("FAT の数"));
        }
        let mut fat = Vec::new();
        for number in fat_sectors {
            fat.extend(words(sector(bytes, shift, number)?));
        }
        // Entries past the end of the file are free, so a chain is never longer.
        fat.truncate(sectors);

        let mut file = Self {
            bytes,
            shift,
            fat,
            mini_fat: Vec::new(),
            mini: Vec::new(),
            streams: BTreeMap::new(),
        };
        let directory = file.sectors(u32_at(bytes, 48)?)?;
        let first_mini = u32_at(bytes, 60)?;
        if first_mini != END && first_mini != NONE {
            file.mini_fat = words(&file.sectors(first_mini)?).collect();
        }
        let root = directory.get(..128).ok_or_else(|| broken("目次"))?;
        if root[66] != 5 {
            return Err(broken("目次の先頭"));
        }
        let mini_size = u32_at(root, 120)? as usize;
        if mini_size > 0 {
            file.mini = file.sectors(u32_at(root, 116)?)?;
            if file.mini.len() < mini_size {
                return Err(broken("小さいストリームの置き場"));
            }
            file.mini.truncate(mini_size);
        }
        file.streams = file.children(&directory, u32_at(root, 76)?, version)?;
        Ok(file)
    }

    fn sectors(&self, first: u32) -> Result<Vec<u8>> {
        let mut data = Vec::new();
        for number in chain(&self.fat, first)? {
            data.extend_from_slice(sector(self.bytes, self.shift, number)?);
        }
        Ok(data)
    }

    fn children(
        &self,
        directory: &[u8],
        first: u32,
        version: u16,
    ) -> Result<BTreeMap<String, (u32, usize)>> {
        let (mut waiting, mut seen, mut streams) = (vec![first], BTreeSet::new(), BTreeMap::new());
        while let Some(id) = waiting.pop() {
            if id == NONE {
                continue;
            }
            if !seen.insert(id) {
                return Err(broken("目次が輪になっている"));
            }
            let entry = (id as usize)
                .checked_mul(128)
                .and_then(|start| directory.get(start..start.checked_add(128)?))
                .ok_or_else(|| broken("目次の外"))?;
            waiting.extend([u32_at(entry, 68)?, u32_at(entry, 72)?]);
            if entry[66] != 2 {
                continue;
            }
            // The length is in bytes and has the end mark.
            let length = usize::from(u16_at(entry, 64)?);
            if !(2..=64).contains(&length) || length % 2 != 0 {
                return Err(broken("ストリームの名前"));
            }
            let units = entry[..length - 2]
                .chunks_exact(2)
                .map(|unit| u16::from_le_bytes([unit[0], unit[1]]))
                .collect::<Vec<_>>();
            let name = String::from_utf16(&units).map_err(|_| broken("ストリームの名前"))?;
            // Version 3 leaves the upper half of the size undefined.
            if version == 4 && u32_at(entry, 124)? != 0 {
                return Err(broken("ストリームの大きさ"));
            }
            let place = (u32_at(entry, 116)?, u32_at(entry, 120)? as usize);
            if streams.insert(name, place).is_some() {
                return Err(broken("同じ名前のストリーム"));
            }
        }
        Ok(streams)
    }

    pub(super) fn has(&self, name: &str) -> bool {
        self.streams.contains_key(name)
    }

    pub(super) fn stream(&self, name: &str) -> Result<Vec<u8>> {
        let &(first, size) = self
            .streams
            .get(name)
            .ok_or_else(|| format!("{name} がありません。"))?;
        if size == 0 {
            return Ok(Vec::new());
        }
        let mut data = if size < MINI_LIMIT {
            let mut data = Vec::new();
            for number in chain(&self.mini_fat, first)? {
                let start = number as usize * MINI_SECTOR;
                // The last one can be cut by the end of the place.
                let end = (start + MINI_SECTOR).min(self.mini.len());
                let part = self.mini.get(start..end);
                data.extend_from_slice(part.ok_or_else(|| broken("小さいストリームの位置"))?);
            }
            data
        } else {
            self.sectors(first)?
        };
        if data.len() < size {
            return Err(broken("ストリームが途中で終わっている"));
        }
        data.truncate(size);
        Ok(data)
    }
}
