//! Writes an OLE compound file: version 3, 512 bytes in a sector.
use std::collections::BTreeMap;

type Result<T> = std::result::Result<T, String>;

const END: u32 = 0xffff_fffe;
const NONE: u32 = 0xffff_ffff;
const FAT: u32 = 0xffff_fffd;
const SECTOR: usize = 512;
const MINI_SECTOR: usize = 64;
const MINI_LIMIT: usize = 4096;
/// The sectors of the FAT that the header has a place for. They reach 7 MB.
const FAT_IN_HEADER: usize = 109;

/// Sectors of one size and the table that chains them.
struct Sectors {
    size: usize,
    data: Vec<u8>,
    table: Vec<u32>,
}

impl Sectors {
    fn new(size: usize) -> Self {
        Self {
            size,
            data: Vec::new(),
            table: Vec::new(),
        }
    }

    /// The first sector of the bytes.
    fn put(&mut self, bytes: &[u8]) -> u32 {
        if bytes.is_empty() {
            return END;
        }
        let first = self.table.len() as u32;
        let count = bytes.len().div_ceil(self.size) as u32;
        self.table.extend((1..count).map(|next| first + next));
        self.table.push(END);
        self.data.extend_from_slice(bytes);
        self.data.resize(self.table.len() * self.size, 0);
        first
    }
}

fn little(values: &[u32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect()
}

#[derive(Clone, Copy)]
struct Node {
    left: u32,
    right: u32,
    black: bool,
}

/// A balanced tree over the entries in their order. Only the deepest level is red,
/// so every way down has as many black ones.
fn tree(nodes: &mut [Node], from: usize, to: usize, level: u32, deepest: u32) -> u32 {
    if from >= to {
        return NONE;
    }
    let middle = (from + to) / 2;
    nodes[middle] = Node {
        left: tree(nodes, from, middle, level + 1, deepest),
        right: tree(nodes, middle + 1, to, level + 1, deepest),
        black: level < deepest || level == 1,
    };
    middle as u32 + 1
}

struct Entry<'a> {
    name: &'a str,
    kind: u8,
    node: Node,
    child: u32,
    first: u32,
    size: usize,
}

fn directory_entry(entry: &Entry) -> Result<Vec<u8>> {
    let mut bytes = entry
        .name
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    if bytes.len() > 62 {
        return Err(format!("項目の名前が長すぎます（{}）。", entry.name));
    }
    let length = bytes.len() as u16 + 2;
    bytes.resize(64, 0);
    bytes.extend(length.to_le_bytes());
    bytes.extend([entry.kind, u8::from(entry.node.black)]);
    bytes.extend(little(&[entry.node.left, entry.node.right, entry.child]));
    bytes.resize(116, 0);
    bytes.extend(little(&[entry.first, entry.size as u32, 0]));
    Ok(bytes)
}

pub(super) fn write(streams: &BTreeMap<String, Vec<u8>>) -> Result<Vec<u8>> {
    // The order of the format: the shorter name first, then the letters.
    let mut sorted = streams.iter().collect::<Vec<_>>();
    sorted.sort_by_key(|(name, _)| {
        let units = name.to_uppercase().encode_utf16().collect::<Vec<_>>();
        (name.encode_utf16().count(), units)
    });
    let (mut file, mut mini) = (Sectors::new(SECTOR), Sectors::new(MINI_SECTOR));
    let places = sorted
        .iter()
        .map(|(_, bytes)| {
            if bytes.len() < MINI_LIMIT {
                mini.put(bytes)
            } else {
                file.put(bytes)
            }
        })
        .collect::<Vec<_>>();
    let mut nodes = vec![
        Node {
            left: NONE,
            right: NONE,
            black: true,
        };
        sorted.len()
    ];
    let deepest = usize::BITS - sorted.len().leading_zeros();
    let child = tree(&mut nodes, 0, sorted.len(), 1, deepest);
    let mut directory = directory_entry(&Entry {
        name: "Root Entry",
        kind: 5,
        node: Node {
            left: NONE,
            right: NONE,
            black: true,
        },
        child,
        first: file.put(&mini.data),
        size: mini.data.len(),
    })?;
    for (((name, bytes), first), node) in sorted.iter().zip(places).zip(nodes) {
        directory.extend(directory_entry(&Entry {
            name,
            kind: 2,
            node,
            child: NONE,
            first,
            size: bytes.len(),
        })?);
    }
    while directory.len() % SECTOR != 0 {
        directory.resize(directory.len() + 68, 0);
        directory.extend(little(&[NONE; 3]));
        directory.resize(directory.len() + 48, 0);
    }
    let directory = file.put(&directory);
    let mut mini_table = little(&mini.table);
    mini_table.resize(mini_table.len().next_multiple_of(SECTOR), 0xff);
    let mini_sectors = mini_table.len() / SECTOR;
    let mini_table = file.put(&mini_table);

    let mut tables = 1;
    while file.table.len() + tables > tables * SECTOR / 4 {
        tables += 1;
    }
    if tables > FAT_IN_HEADER {
        return Err("プロジェクトが大きすぎて書けません。".into());
    }
    let first = file.table.len() as u32;
    file.table.extend(std::iter::repeat_n(FAT, tables));
    file.table.resize(tables * SECTOR / 4, NONE);

    let mut head = vec![0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1];
    head.resize(24, 0);
    // The versions, the byte order, and the sizes of the sectors as powers of two.
    for value in [0x3e_u16, 3, 0xfffe, 9, 6] {
        head.extend(value.to_le_bytes());
    }
    head.resize(44, 0);
    head.extend(little(&[
        tables as u32,
        directory,
        0,
        MINI_LIMIT as u32,
        mini_table,
        mini_sectors as u32,
        END,
        0,
    ]));
    head.extend(little(&(first..first + tables as u32).collect::<Vec<_>>()));
    head.resize(SECTOR, 0xff);
    Ok([head, file.data, little(&file.table)].concat())
}
