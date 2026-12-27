//! The devices of an array of structures, which GX Works3 assigns with one start and one distance.
use super::{points, read_address, Address, Node, Shape, Type};
use crate::{word_bits::WordBits, Result};

/// Where the values of one element go, from its start.
#[derive(Default)]
struct Layout {
    /// The BOOLs take bits of the words, in the order of the members.
    in_words: bool,
    words: WordBits,
    /// The bits of their own.
    bits: i64,
    /// The type, the place, and the bit of the word.
    places: Vec<(Type, i64, Option<u8>)>,
}

impl Layout {
    fn walk(&mut self, shape: &Shape) -> Result<()> {
        match shape {
            Shape::Scalar(ty) => self.value(*ty),
            Shape::Array { element, count, .. } => {
                let first_bit = self.words.first_bit();
                (0..*count).try_for_each(|at| {
                    if at > 0 && matches!(**element, Shape::Struct(_)) {
                        self.words.next_element(first_bit);
                    }
                    self.walk(element)
                })
            }
            Shape::Struct(ty) => {
                let mut leaves = Vec::new();
                shape.leaves(&mut leaves);
                let only_bits = self.in_words && leaves.iter().all(|leaf| *leaf == Type::Bool);
                self.words.begin(only_bits)?;
                ty.members.iter().try_for_each(|(_, _, shape)| self.walk(shape))?;
                self.words.end(only_bits);
                Ok(())
            }
        }
    }

    fn value(&mut self, ty: Type) -> Result<()> {
        let (place, bit) = if ty != Type::Bool {
            (self.words.take_words(points(ty)).ok_or("構造体が大きすぎます")?, None)
        } else if self.in_words {
            let (word, bit) = self.words.take_bits(1)?;
            (word, Some(bit))
        } else {
            self.bits += 1;
            (self.bits - 1, None)
        };
        self.places.push((ty, place, bit));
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
    let words = run(node, "word", Type::Int, count, layout.words.words)?;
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
