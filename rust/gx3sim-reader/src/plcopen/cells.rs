//! Where the trial keeps the elementary values of an array or a structure.
use gx3sim_ir::plcopen::row_name;
use std::{ops::Range, rc::Rc};

/// Rows of one label table or device area, in bits: 16 to each row, so that the bits of one word can lie
/// apart. Every row counts as 16, also those of a bit device or a label.
pub(super) type Rows = (String, Range<i64>);

/// `points` rows of `table` from `first`.
pub(super) fn whole_rows(table: &str, first: i64, points: i64) -> Rows {
    (table.to_owned(), first * 16..(first + points) * 16)
}

/// The rows of an operand that `Address::operand` made for a bit of a word.
pub(super) fn operand_bit(operand: &str) -> Option<Rows> {
    let (area, rest) = operand.strip_prefix("M{b=d{s=")?.split_once(":a=")?;
    let (word, bit) = rest.strip_suffix("}}")?.split_once(":vt=nn}:m=c{s=Dots:v=")?;
    Some(bit_rows(area, word.parse().ok()?, bit.parse().ok()?))
}

/// The one bit of a word such as `D10.5`.
pub(super) fn bit_rows(area: &str, word: i64, bit: u8) -> Rows {
    let bit = word * 16 + i64::from(bit);
    (area.to_owned(), bit..bit + 1)
}

/// Device points of one value.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Address {
    pub(super) area: String,
    pub(super) first: i64,
    pub(super) points: i64,
    /// A `BOOL` on this bit of the word `first`.
    pub(super) bit: Option<u8>,
}

impl Address {
    pub(super) fn rows(&self) -> Rows {
        match self.bit {
            Some(bit) => bit_rows(&self.area, self.first, bit),
            None => whole_rows(&self.area, self.first, self.points),
        }
    }

    /// The operand of the trial. A bit of a word has that of the ST of a GX3.
    pub(super) fn operand(&self) -> String {
        match self.bit {
            Some(bit) => format!("M{{b=d{{s={}:a={}:vt=nn}}:m=c{{s=Dots:v={bit}}}}}", self.area, self.first),
            None => row_name(&self.area, self.first),
        }
    }
}

/// The cells of a whole label, by the row of each value in the label.
#[derive(Clone)]
pub(super) enum Cells {
    /// Consecutive rows of `_lid/1` or of a device area, `step` from one value to the next.
    Run { table: String, first: i64, step: i64 },
    /// A structure whose members have addresses of their own. The others keep their label cells.
    Leaves(Rc<Vec<Address>>),
}

impl Cells {
    /// The table and its row that hold the value `row` of the label. Only `name` tells the bit of a word.
    pub(super) fn at(&self, row: i64) -> (&str, i64) {
        match self {
            Self::Run { table, first, step } => (table, first + row * step),
            Self::Leaves(leaves) => {
                let own = &leaves[row as usize];
                (&own.area, own.first)
            }
        }
    }

    pub(super) fn name(&self, row: i64) -> String {
        match self {
            Self::Run { .. } => {
                let (table, row) = self.at(row);
                row_name(table, row)
            }
            Self::Leaves(leaves) => leaves[row as usize].operand(),
        }
    }

    /// The bit of the word that holds the value `row`, if it is on one.
    pub(super) fn bit(&self, row: i64) -> Option<u8> {
        match self {
            Self::Run { .. } => None,
            Self::Leaves(leaves) => leaves[row as usize].bit,
        }
    }

    /// What `size` values from `row` take.
    pub(super) fn rows(&self, row: i64, size: u32) -> Vec<Rows> {
        match self {
            Self::Run { table, first, step } => {
                vec![whole_rows(table, first + row * step, i64::from(size) * step)]
            }
            Self::Leaves(leaves) => joined(&leaves[row as usize..row as usize + size as usize]),
        }
    }

    /// Whether only the trial has these cells, so that no other label can lie across them.
    pub(super) fn internal(&self) -> bool {
        matches!(self, Self::Run { table, .. } if table.starts_with('_'))
    }

    /// The cells of a structure with the devices of `members`, where it has them.
    pub(super) fn assigned(&self, members: &[Option<Address>]) -> Self {
        let own = |(row, member): (usize, &Option<Address>)| {
            member.clone().unwrap_or_else(|| {
                let (table, first) = self.at(row as i64);
                Address { area: table.to_owned(), first, points: 1, bit: None }
            })
        };
        Self::Leaves(Rc::new(members.iter().enumerate().map(own).collect()))
    }

    /// Whether two of the `size` values from `row` share a device. A copy writes them in the order of the
    /// members, as GX Works3 does.
    pub(super) fn shares_devices(&self, row: i64, size: u32) -> bool {
        let Self::Leaves(leaves) = self else { return false };
        let mut own: Vec<_> = leaves[row as usize..row as usize + size as usize].iter().map(Address::rows).collect();
        own.sort_by(|(area, one), (other, two)| (area, one.start).cmp(&(other, two.start)));
        own.windows(2).any(|pair| overlap(&pair[0], &pair[1]))
    }

    /// Whether these are the cells of one label without shared devices. Two parts of it with the same shape
    /// are the same or apart.
    pub(super) fn same_or_apart(&self, other: &Self) -> bool {
        matches!((self, other), (Self::Leaves(one), Self::Leaves(two))
            if Rc::ptr_eq(one, two) && !self.shares_devices(0, one.len() as u32))
    }
}

/// The rows of every address, with neighbours made one.
fn joined(addresses: &[Address]) -> Vec<Rows> {
    let mut rows: Vec<Rows> = Vec::new();
    for (own, next) in addresses.iter().map(Address::rows) {
        match rows.last_mut() {
            Some((area, range)) if *area == own && range.end == next.start => range.end = next.end,
            _ => rows.push((own, next)),
        }
    }
    rows
}

pub(super) fn overlap(one: &Rows, two: &Rows) -> bool {
    one.0 == two.0 && one.1.start < two.1.end && two.1.start < one.1.end
}

pub(super) fn any_overlap(one: &[Rows], two: &[Rows]) -> bool {
    one.iter().any(|own| two.iter().any(|other| overlap(own, other)))
}
