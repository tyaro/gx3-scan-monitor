//! Where the trial keeps the elementary values of an array or a structure.
use gx3sim_ir::plcopen::row_name;
use std::{ops::Range, rc::Rc};

/// Rows of one label table or device area.
pub(super) type Rows = (String, Range<i64>);

/// Device points of one value.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Address {
    pub(super) area: String,
    pub(super) first: i64,
    pub(super) points: i64,
}

impl Address {
    pub(super) fn rows(&self) -> Rows {
        (self.area.clone(), self.first..self.first + self.points)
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
    /// The table and its row that hold the value `row` of the label.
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
        let (table, row) = self.at(row);
        row_name(table, row)
    }

    /// What `size` values from `row` take.
    pub(super) fn rows(&self, row: i64, size: u32) -> Vec<Rows> {
        match self {
            Self::Run { table, first, step } => {
                let first = first + row * step;
                vec![(table.clone(), first..first + i64::from(size) * step)]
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
                Address { area: table.to_owned(), first, points: 1 }
            })
        };
        Self::Leaves(Rc::new(members.iter().enumerate().map(own).collect()))
    }

    pub(super) fn same_label(&self, other: &Self) -> bool {
        matches!((self, other), (Self::Leaves(one), Self::Leaves(two)) if Rc::ptr_eq(one, two))
    }
}

/// The rows of every address, with neighbours made one.
fn joined(addresses: &[Address]) -> Vec<Rows> {
    let mut rows: Vec<Rows> = Vec::new();
    for own in addresses {
        match rows.last_mut() {
            Some((area, range)) if *area == own.area && range.end == own.first => range.end += own.points,
            _ => rows.push(own.rows()),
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
