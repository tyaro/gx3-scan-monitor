//! The devices of an array of structures, which GX Works3 assigns with one start and one distance.
use super::{points, read_address, Address, Node, Shape, Type};
use crate::Result;

/// Where the values of one element go, from its start.
#[derive(Default)]
struct Layout {
    /// The BOOLs take bits of the words, in the order of the members.
    in_words: bool,
    words: i64,
    bits: i64,
    /// The used bits of the word that the last BOOLs went to.
    open: Option<u8>,
    /// Whether a structure began or ended after them.
    crossed: bool,
    /// Whether it is a word, its place, and the bit of the word.
    places: Vec<(Type, i64, Option<u8>)>,
}

impl Layout {
    fn walk(&mut self, shape: &Shape) -> Result<()> {
        match shape {
            Shape::Scalar(ty) => self.value(*ty),
            Shape::Array { element, count, .. } => (0..*count).try_for_each(|_| self.walk(element)),
            Shape::Struct(ty) => {
                self.crossed = true;
                ty.members.iter().try_for_each(|(_, _, shape)| self.walk(shape))?;
                self.crossed = true;
                Ok(())
            }
        }
    }

    fn value(&mut self, ty: Type) -> Result<()> {
        if ty != Type::Bool {
            self.open = None;
            self.places.push((ty, self.words, None));
            self.words += points(ty);
        } else if !self.in_words {
            self.places.push((ty, self.bits, None));
            self.bits += 1;
        } else {
            // GX Works3 has been compared with fewer BOOLs in a row, all of one structure.
            let bit = match self.open {
                None => {
                    self.words += 1;
                    0
                }
                Some(_) if self.crossed => {
                    return Err("ビット指定で、構造体の境をまたいで BOOL が続く割付は未対応です".into());
                }
                Some(16) => return Err("ビット指定で、BOOL が 16 個を超えて続く割付は未対応です".into()),
                Some(used) => used,
            };
            self.places.push((ty, self.words - 1, Some(bit)));
            self.open = Some(bit + 1);
        }
        self.crossed = false;
        Ok(())
    }
}

/// The start and the distance from one element to the next, for the `need` points one takes.
fn run(node: &Node, kind: &str, ty: Type, count: u32, need: i64) -> Result<Option<(Address, i64)>> {
    let (address, offset) = (format!("{kind}Address"), format!("{kind}Offset"));
    let Some(raw) = node.attrs.get(&address).map(|raw| raw.trim()).filter(|raw| !raw.is_empty()) else {
        return Ok(None);
    };
    if need == 0 {
        // GX Works3 does not import such a label.
        return Err(format!("{address} {raw} を使うメンバーがありません"));
    }
    let distance = i64::try_from(node.number(&offset)?).map_err(|_| format!("{offset} が不正です"))?;
    if distance < need {
        return Err(format!("{offset} {distance} が、1 要素の点数 {need} より小さい割付は未対応です"));
    }
    let first = read_address(raw, ty, None)?;
    if first.bit.is_some() {
        return Err(format!("{address} {raw} は未対応です"));
    }
    let end = distance.checked_mul(i64::from(count) - 1).and_then(|last| last.checked_add(first.first + need));
    if end.is_none_or(|end| end > i64::from(u32::MAX) + 1) {
        return Err(format!("番地 {raw} からの割付が表現できる範囲にありません"));
    }
    Ok(Some((first, distance)))
}

/// The devices of every value of the array that `node`, an `Array`, assigns, in row order.
pub(super) fn assigned(node: &Node, element: &Shape, count: u32) -> Result<Vec<Option<Address>>> {
    if let Some(other) = node.children.iter().find(|child| !child.metadata()) {
        return Err(format!("未対応の要素 {}", other.tag));
    }
    let mut layout = Layout { in_words: node.flag("isBitDesignation")?, ..Layout::default() };
    layout.walk(element)?;
    let words = run(node, "word", Type::Int, count, layout.words)?;
    // With the bit designation, GX Works3 does not use the bit start.
    let bits = if layout.in_words {
        if words.is_none() {
            return Err("ビット指定には wordAddress が必要です".into());
        }
        None
    } else {
        run(node, "bit", Type::Bool, count, layout.bits)?
    };
    let mut devices = Vec::with_capacity(layout.places.len() * count as usize);
    for index in 0..i64::from(count) {
        devices.extend(layout.places.iter().map(|(ty, place, bit)| {
            let of_bits = *ty == Type::Bool && bit.is_none();
            let (start, distance) = (if of_bits { &bits } else { &words }).as_ref()?;
            let first = start.first + index * distance + place;
            Some(Address { area: start.area.clone(), first, points: points(*ty), bit: *bit })
        }));
    }
    Ok(devices)
}
