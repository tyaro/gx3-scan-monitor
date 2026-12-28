//! Every place that keeps a value, with all values that the circuits put
//! into it. An instruction that is not followed makes its results unknown;
//! it never makes a value look closer than it is.
use super::value::{limits, Cell, Origin, Range};
use crate::cause_table::{constant, is_indirect, span};
use gx3sim_ir::TrialIr;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Times a value may move before the way it moves counts as endless.
const MOVES: usize = 8;

/// Where an index is used, or where a value from outside is read.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Spot {
    pub program: String,
    pub block: String,
    pub place: String,
}

/// An index that can leave its array.
#[derive(Debug, PartialEq)]
pub(super) struct Hit {
    pub spot: Spot,
    /// The array as the IR spells it, and its axis.
    pub array: String,
    pub axis: usize,
    pub first: i64,
    pub count: i64,
    pub range: Range,
}

#[derive(Default)]
struct Held {
    range: Option<Range>,
    moved: usize,
}

pub(super) struct World<'a> {
    ir: &'a TrialIr,
    /// Label tables of functions of the library: every call uses the same
    /// rows, so their values belong to one call.
    pub shared: BTreeSet<String>,
    /// Label tables of the functions and function blocks that are read.
    pub bodies: BTreeSet<String>,
    held: BTreeMap<Cell, Held>,
    /// The widest place in each area. An assigned array is one place.
    widest: BTreeMap<String, u32>,
    /// Written, but not in a way that is followed: devices from and to.
    blurred: BTreeMap<(String, u32), u32>,
    blurred_labels: BTreeSet<String>,
    cells: RefCell<HashMap<(String, String), Cell>>,
    reached: RefCell<BTreeMap<Cell, bool>>,
    /// What the unit that runs now reads and writes, and whether it has an
    /// index to check.
    pub reads: BTreeSet<Cell>,
    pub writes: BTreeSet<Cell>,
    pub indexed: bool,
    /// Every place in the text that writes a cell.
    writers: BTreeMap<Cell, BTreeSet<Spot>>,
    /// The first pass only learns which places are written.
    pub learning: bool,
    /// The last pass reports; the ones before it only compute.
    pub reporting: bool,
    /// Places with a new value, whose readers have to run again.
    pub moved: BTreeSet<Cell>,
    pub spot: Spot,
    pub hits: Vec<Hit>,
    /// Indexes that were checked, and those with nothing to check against.
    pub checked: BTreeSet<(Spot, String)>,
    pub unknown: BTreeSet<(Spot, String)>,
    pub readers: BTreeMap<Cell, BTreeSet<Spot>>,
}

/// Every label id in an operand, such as `_lid/12/3`.
fn ids(operand: &str) -> impl Iterator<Item = &str> {
    operand.match_indices("_lid/").map(|(at, _)| {
        let text = &operand[at..];
        &text[..text.find(['}', ':', ']', ',']).unwrap_or(text.len())]
    })
}

fn table(id: &str) -> Option<&str> {
    Some(id.strip_prefix("_lid/")?.split_once('/')?.0)
}

/// The text up to the bracket that closes the one `text` starts in.
fn enclosed(text: &str) -> Option<&str> {
    let mut depth = 0_i32;
    for (at, ch) in text.char_indices() {
        match ch {
            '{' | '[' => depth += 1,
            '}' | ']' if depth == 0 => return Some(&text[..at]),
            '}' | ']' => depth -= 1,
            _ => {}
        }
    }
    None
}

fn parts(text: &str) -> Vec<&str> {
    let (mut depth, mut start, mut found) = (0_i32, 0, Vec::new());
    for (at, ch) in text.char_indices() {
        match ch {
            '{' | '[' => depth += 1,
            '}' | ']' => depth -= 1,
            ',' if depth == 0 => {
                found.push(&text[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    found.push(&text[start..]);
    found
}

/// Arrays with their indexes in an operand: `A{a=<array>:i=[<index>,…]}`.
pub(super) fn elements(operand: &str) -> Vec<(&str, Vec<&str>)> {
    let starts = operand.match_indices("A{a=");
    starts
        .filter_map(|(at, mark)| {
            let body = enclosed(&operand[at + mark.len()..])?;
            // The index of this array, not one of an array inside its name.
            let (at, mark) = body.rmatch_indices(":i=[").find(|(at, _)| {
                let head = &body[..*at];
                head.matches(['{', '[']).count() == head.matches(['}', ']']).count()
            })?;
            Some((&body[..at], parts(enclosed(&body[at + mark.len()..])?)))
        })
        .collect()
}

/// How many items a function writes through each of its outputs. `inputs` are
/// the ones after the enable input; `None` when the number is not known.
pub(super) fn width(name: &str, inputs: &[Option<Range>]) -> Option<u32> {
    let name = name.to_ascii_uppercase();
    let name = name.strip_suffix("_E").unwrap_or(&name);
    match name.strip_suffix('P').unwrap_or(name) {
        "BMOV" | "FMOV" | "WTOB" | "BTOW" => fixed(inputs.get(1)?.as_ref()?),
        "DATERD" => Some(7),
        _ => Some(1),
    }
}

/// The device that an index register moves on from: the first one in
/// `D210Z0`, and in the saved form of a ladder.
fn moved_from(operand: &str) -> Option<&str> {
    if is_indirect(operand) {
        return None;
    }
    if ["s=Zs:", "s=LZs:"].iter().any(|by| operand.contains(by)) {
        let base = &operand[operand.find("d{s=")?..];
        return Some(&base[..=base.find('}')?]);
    }
    let (base, by) = operand.rsplit_once('Z')?;
    let base = base.strip_suffix('L').unwrap_or(base);
    let whole = !by.is_empty() && by.bytes().all(|digit| digit.is_ascii_digit());
    (whole && base.ends_with(|c: char| c.is_ascii_hexdigit())).then_some(base)
}

/// Whether only a run says which device the operand is.
fn is_chosen(operand: &str) -> bool {
    ids(operand).next().is_none() && (is_indirect(operand) || moved_from(operand).is_some())
}

/// The number of items that a constant says.
pub(super) fn fixed(count: &Range) -> Option<u32> {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    (count.lo >= count.hi).then(|| count.hi.clamp(0.0, 65535.0) as u32)
}

/// The operand with every element replaced by its array.
fn folded(operand: &str) -> String {
    let Some(at) = operand.find("A{a=") else {
        return operand.to_owned();
    };
    let body = &operand[at + 4..];
    let Some(inside) = enclosed(body) else {
        return operand.to_owned();
    };
    let array = elements(&operand[at..])
        .first()
        .map_or(inside, |(array, _)| *array);
    let rest = &body[inside.len() + 1..];
    format!("{}{}{}", &operand[..at], folded(array), folded(rest))
}

pub(super) fn plain(operand: &str) -> &str {
    let inner = operand.strip_prefix("l{id=");
    inner.and_then(|id| id.strip_suffix('}')).unwrap_or(operand)
}

/// The value of a real constant, which the IR keeps as its bits.
fn real_constant(operand: &str) -> Option<f64> {
    let body = operand.strip_prefix("c{s=E")?.strip_suffix('}')?;
    let bits = body.split(':').find_map(|field| field.strip_prefix("v="))?;
    let value = u64::from_str_radix(bits, 16).ok()?;
    Some(match u32::try_from(value) {
        Ok(short) if bits.len() <= 8 => f64::from(f32::from_bits(short)),
        _ => f64::from_bits(value),
    })
}

impl<'a> World<'a> {
    pub fn new(ir: &'a TrialIr) -> Self {
        Self {
            ir,
            shared: BTreeSet::new(),
            bodies: BTreeSet::new(),
            held: BTreeMap::new(),
            widest: BTreeMap::new(),
            blurred: BTreeMap::new(),
            blurred_labels: BTreeSet::new(),
            cells: RefCell::default(),
            reached: RefCell::default(),
            learning: true,
            reporting: false,
            moved: BTreeSet::new(),
            reads: BTreeSet::new(),
            writes: BTreeSet::new(),
            indexed: false,
            writers: BTreeMap::new(),
            spot: Spot {
                program: String::new(),
                block: String::new(),
                place: String::new(),
            },
            hits: Vec::new(),
            checked: BTreeSet::new(),
            unknown: BTreeSet::new(),
            readers: BTreeMap::new(),
        }
    }

    /// The saved type of the label that an operand ends in.
    pub fn code(&self, operand: &str) -> Option<&'static str> {
        if ids(operand).next().is_none() {
            let real = [":vt=r}", ":vt=lr}"].iter().any(|v| operand.contains(v));
            let wide = [":vt=d}", ":vt=ud}"].iter().any(|v| operand.contains(v));
            return Some(match (real, wide) {
                (true, _) => "Ar32",
                (_, true) => "A32",
                _ => "A16",
            });
        }
        let (kind, _) = self.ir.labels.declarations.get(self.leaf(operand)?)?;
        Some(match (*kind)? {
            1 => "Abl",
            2 => "A16u",
            3 => "A32u",
            4 => "A16s",
            5 => "A32s",
            6 => "Ar32",
            7 => "Ar64",
            _ => return None,
        })
    }

    /// Whether the operand is a label, which has a type of its own.
    pub fn is_label(&self, operand: &str) -> bool {
        ids(operand).next().is_some()
    }

    /// The label or member whose declaration describes the operand.
    fn leaf<'o>(&self, operand: &'o str) -> Option<&'o str> {
        let array = operand.strip_prefix("A{a=");
        let array = array
            .and_then(|rest| rest.rsplit_once(":i=["))
            .map(|(a, _)| a);
        ids(array.unwrap_or(operand)).last()
    }

    /// The one place that an operand names. All elements of an array are one.
    pub fn cell(&self, operand: &str, code: &str) -> Cell {
        let key = (operand.to_owned(), code.to_owned());
        if let Some(found) = self.cells.borrow().get(&key) {
            return found.clone();
        }
        let found = self.placed(operand, code);
        self.cells.borrow_mut().insert(key, found.clone());
        found
    }

    fn placed(&self, operand: &str, code: &str) -> Cell {
        // ST names an array without the index of the element.
        if operand.contains("A{a=") || (code != "?" && self.items(operand).is_some()) {
            // All elements count as one, so which one it is does not matter.
            let whole = folded(operand);
            let items = self.items(operand).unwrap_or(1);
            return match span(self.ir, &whole, code, Some(items)) {
                Some(found) if !whole.contains("I{") => {
                    Cell::Device(found.area, found.start, found.units.unwrap_or(1))
                }
                _ => self.placed(&whole, "?"),
            };
        }
        let found = span(self.ir, operand, code, Some(1)).filter(|_| code != "?");
        if let Some(found) = found {
            if !found.name.contains('.') {
                return Cell::Device(found.area, found.start, found.units.unwrap_or(1));
            }
            return Cell::Label(found.name);
        }
        // The rows of a function block are the same in all its instances.
        if let Some((_, member)) = operand
            .strip_prefix("I{b=")
            .and_then(|rest| rest.strip_suffix('}'))
            .and_then(|rest| rest.rsplit_once(":m="))
        {
            let row = plain(member);
            if table(row).is_some_and(|table| self.is_block(table)) {
                return Cell::Label(row.to_owned());
            }
        }
        Cell::Label(plain(operand).to_owned())
    }

    fn is_block(&self, table: &str) -> bool {
        self.ir.labels.fb_tables.iter().any(|known| known == table)
    }

    fn move_to(&mut self, cell: Cell, code: &str, range: Option<Range>) {
        if self.learning {
            self.writes.insert(cell.clone());
            let spots = self.writers.entry(cell.clone()).or_default();
            spots.insert(self.spot.clone());
            if let Cell::Device(area, _, units) = &cell {
                let widest = self.widest.entry(area.clone()).or_default();
                *widest = (*units).max(*widest);
            }
        }
        let held = self.held.entry(cell.clone()).or_default();
        let Some(range) = range else {
            return;
        };
        let Some(old) = &held.range else {
            held.range = Some(range);
            self.moved.insert(cell);
            return;
        };
        let mut new = old.join(&range);
        if new == *old {
            return;
        }
        if new.lo < old.lo || new.hi > old.hi {
            held.moved += 1;
        }
        if held.moved > MOVES {
            let (lo, hi, _) = limits(code);
            if new.lo < old.lo {
                new.lo = lo.min(new.lo);
                new.low.insert(Origin::Growing(cell.clone()));
            }
            if new.hi > old.hi {
                new.hi = hi.max(new.hi);
                new.high.insert(Origin::Growing(cell.clone()));
            }
        }
        held.range = Some(new);
        self.moved.insert(cell);
    }

    /// Something puts `range` into the operand; `None` is not known yet.
    pub fn store(&mut self, operand: &str, code: &str, range: Option<Range>) {
        let own = self.code(operand).filter(|own| !own.is_empty());
        let code = if code.is_empty() {
            own.unwrap_or_default()
        } else {
            code
        };
        if is_chosen(operand) {
            self.blur(operand, code, Some(1));
            return;
        }
        let range = range.map(|range| range.stored(if code.is_empty() { "Ar64" } else { code }));
        if self.learning && operand.contains("I{b=A{") {
            // The devices of one element, if it has any.
            if let Some(found) = span(self.ir, operand, code, Some(1)) {
                let end = found.start + found.units.unwrap_or(1);
                self.blurred.insert((found.area, found.start), end);
            }
        }
        self.move_to(self.cell(operand, code), code, range);
    }

    pub fn store_as(&mut self, operand: Option<&str>, range: Option<Range>) {
        if let Some(operand) = operand {
            let code = self.code(operand).unwrap_or_default();
            self.store(operand, code, range);
        }
    }

    /// Whether the body behind a label table is one that is read here.
    pub fn is_followed(&self, table: &str) -> bool {
        self.bodies.contains(table)
    }

    /// Something writes the operand in a way that is not followed.
    /// `items` is `None` when it can be any number of them.
    pub fn blur(&mut self, operand: &str, code: &str, items: Option<u32>) {
        if operand.starts_with("c{") || operand.starts_with("tl{") {
            return;
        }
        // The places that are written do not depend on any value.
        if !self.learning {
            return;
        }
        let (code, items) = self.several(operand, code, items);
        // Of the devices that an index register can choose only the first.
        let first = moved_from(operand).filter(|_| ids(operand).next().is_none());
        if let Some(found) = span(self.ir, first.unwrap_or(operand), code, items) {
            // Without a known width it can reach the end of the area.
            let end = found
                .units
                .map_or(u32::MAX, |units| found.start.saturating_add(units.max(1)));
            let known = self.blurred.entry((found.area, found.start)).or_insert(0);
            *known = end.max(*known);
            return;
        }
        if operand.contains("s=Dots") {
            self.blurred_labels.extend(ids(operand).map(str::to_owned));
            return;
        }
        for (array, _) in elements(operand) {
            self.blur(array, code, items);
        }
        let label = plain(operand).to_owned();
        let row = match self.cell(operand, code) {
            Cell::Label(row) => row,
            Cell::Device(..) => return,
        };
        self.blurred_labels.insert(label);
        self.blurred_labels.insert(row);
    }

    /// `A16a` is several items of `A16`.
    fn several<'c>(
        &self,
        operand: &str,
        code: &'c str,
        items: Option<u32>,
    ) -> (&'c str, Option<u32>) {
        match code.strip_suffix('a') {
            Some(element) => {
                let element = if element == "Aw" { "A16" } else { element };
                (element, self.items(operand).or(items))
            }
            None => (code, items),
        }
    }

    /// The devices that an operand covers: from and to in an area.
    fn extent(&self, operand: &str, code: &str, items: Option<u32>) -> Option<(String, u32, u32)> {
        let (code, mut items) = self.several(operand, code, items);
        let whole = folded(operand);
        if whole != operand || self.items(operand).is_some() {
            items = self.items(operand);
        }
        let found = span(self.ir, &whole, code, items)?;
        let end = found
            .units
            .map_or(u32::MAX, |units| found.start.saturating_add(units.max(1)));
        Some((found.area, found.start, end))
    }

    /// Whether a write of `items` items through `target` can change what
    /// `operand` reads, or which element or device it is.
    pub fn touches(&self, target: &str, code: &str, items: Option<u32>, operand: &str) -> bool {
        let chosen = elements(operand).into_iter().flat_map(|(_, by)| by);
        std::iter::once(operand)
            .chain(chosen)
            .any(|part| self.overlaps(target, code, items, part))
    }

    fn overlaps(&self, target: &str, code: &str, items: Option<u32>, part: &str) -> bool {
        if part.starts_with("c{") || part.starts_with("tl{") {
            return false;
        }
        let own = self.code(target).filter(|own| !own.is_empty());
        let code = if code.is_empty() {
            own.unwrap_or_default()
        } else {
            code
        };
        // A whole structure, whose members can be devices.
        if code.is_empty() {
            return true;
        }
        let read = self.code(part).unwrap_or_default();
        let one = self.extent(target, code, items);
        let two = self.extent(part, read, Some(1));
        match (one, two) {
            (Some((area, start, end)), Some((other, from, to))) => {
                area == other && start < to && from < end
            }
            (None, None) => {
                let (one, two) = (folded(target), folded(part));
                let (one, two): (Vec<_>, Vec<_>) = (ids(&one).collect(), ids(&two).collect());
                if one.is_empty() && !two.is_empty() {
                    // An index register only moves on to other devices, and a
                    // label without one is none. A pointer can reach it.
                    return is_indirect(target);
                }
                // An index register or a pointer chooses the device.
                two.is_empty()
                    || one.starts_with(&two)
                    || two.starts_with(&one)
                    || one.last() == two.last()
            }
            (Some(_), None) => ids(part).next().is_none(),
            (None, Some(_)) => ids(target).next().is_none(),
        }
    }

    /// Whether only the body with this label table can write the operand.
    pub fn is_local(&self, operand: &str, table: &str) -> bool {
        let code = self.code(operand).unwrap_or_default();
        self.extent(operand, code, Some(1)).is_none()
            && ids(operand).next().and_then(self::table) == Some(table)
    }

    /// A bit is no index itself, but it can be a part of a word that is one.
    pub fn blur_bit(&mut self, operand: &str) {
        if self.learning
            && (operand.contains("s=Dots") || span(self.ir, operand, "Abl", Some(1)).is_some())
        {
            self.blur(operand, "Abl", Some(1));
        }
    }

    /// The number of elements that the declaration of an array gives.
    fn items(&self, operand: &str) -> Option<u32> {
        let (_, shape) = self.ir.labels.declarations.get(self.leaf(operand)?)?;
        let count: i64 = shape.iter().map(|(_, count)| count).product();
        (!shape.is_empty()).then(|| u32::try_from(count).ok())?
    }

    /// Whether nothing but the steps at `places` of this circuit writes it.
    pub fn written_only_at(&self, operand: &str, places: &[String]) -> bool {
        let here = places.iter().map(|place| Spot {
            place: place.clone(),
            ..self.spot.clone()
        });
        let writers = self.writers.get(&self.cell(operand, ""));
        !self.learning && writers.is_some_and(|spots| *spots == here.collect())
    }

    /// Whether another circuit than the one that runs writes the operand.
    pub fn written_elsewhere(&self, operand: &str) -> bool {
        let code = self.code(operand).unwrap_or_default();
        let writers = self.writers.get(&self.cell(operand, code));
        writers
            .into_iter()
            .flatten()
            .any(|spot| (&spot.program, &spot.block) != (&self.spot.program, &self.spot.block))
    }

    /// Whether every write of the operand is one that is followed.
    pub fn is_clear(&self, operand: &str) -> bool {
        !self.learning && !self.is_blurred(&self.cell(operand, ""))
    }

    /// Whether a write that is not followed can reach the place.
    fn is_blurred(&self, cell: &Cell) -> bool {
        // The places that are written are all known by now.
        if let Some(found) = self.reached.borrow().get(cell) {
            return *found;
        }
        let found = self.reaches(cell);
        self.reached.borrow_mut().insert(cell.clone(), found);
        found
    }

    fn reaches(&self, cell: &Cell) -> bool {
        match cell {
            Cell::Device(area, start, units) => {
                let end = start + units;
                let before = (area.clone(), 0)..(area.clone(), end);
                self.blurred.range(before).any(|(_, reach)| reach > start)
                    || self.near(area, *start, end).any(|(other, _)| other != cell)
            }
            Cell::Label(label) => {
                // The label itself, or the structure that it is a part of.
                self.blurred_labels.contains(label)
                    || (label.contains('{')
                        && ids(label)
                            .next()
                            .is_some_and(|id| self.blurred_labels.contains(id)))
            }
        }
    }

    /// Followed places that share a device with `start..end`.
    fn near<'s>(
        &'s self,
        area: &str,
        start: u32,
        end: u32,
    ) -> impl Iterator<Item = (&'s Cell, &'s Held)> {
        let widest = self.widest.get(area).copied().unwrap_or_default();
        let low = Cell::Device(area.to_owned(), start.saturating_sub(widest), 0);
        let high = Cell::Device(area.to_owned(), end, 0);
        self.held.range(low..high).filter(
            move |(cell, _)| matches!(cell, Cell::Device(_, from, units) if from + units > start),
        )
    }

    pub fn constant(&self, operand: &str) -> Option<Range> {
        let text = || {
            let context = self.ir.fbd.as_ref()?;
            context.st.constant_labels.get(plain(operand)).cloned()
        };
        #[allow(clippy::cast_precision_loss)]
        if let Some(value) = constant(operand) {
            return Some(Range::point(value as f64));
        }
        if let Some(value) = real_constant(operand) {
            let mut found = Range::point(value);
            found.real = true;
            return Some(found);
        }
        number(&text()?)
    }

    /// All values that the operand can have; `None` when nothing that writes
    /// it has been computed yet.
    pub fn load(&mut self, operand: &str, code: &str) -> Option<Range> {
        if let Some(found) = self.constant(operand) {
            return Some(found);
        }
        let own = self.code(operand);
        let code = match own {
            Some(own) if ids(operand).next().is_some() || code.is_empty() => own,
            _ => code,
        };
        let cell = self.cell(operand, code);
        self.reads.insert(cell.clone());
        if self.learning {
            return None;
        }
        if is_chosen(operand) || self.is_blurred(&cell) {
            return Some(Range::any(code, Origin::Untracked(cell)));
        }
        if let Some(held) = self.held.get(&cell) {
            let clip = |range: &Range| {
                if code.is_empty() {
                    range.clone()
                } else {
                    range.stored(code)
                }
            };
            return held.range.as_ref().map(clip);
        }
        if self.reporting {
            let spots = self.readers.entry(cell.clone()).or_default();
            spots.insert(self.spot.clone());
        }
        Some(Range::any(code, Origin::Outside(cell)))
    }

    /// Places that only ever get a value made from their own start at zero.
    pub fn start_the_rest(&mut self, wanted: &BTreeSet<Cell>) {
        for (cell, held) in &mut self.held {
            if held.range.is_none() && wanted.contains(cell) {
                held.range = Some(Range::point(0.0));
                self.moved.insert(cell.clone());
            }
        }
    }

    /// Holds one index against the array. `range` is the value of the index.
    pub fn check(
        &mut self,
        array: &str,
        shape: Option<&[(i64, i64)]>,
        axis: usize,
        range: Option<Range>,
    ) {
        self.indexed = true;
        if !self.reporting {
            return;
        }
        let declared = self
            .leaf(array)
            .and_then(|leaf| self.ir.labels.declarations.get(leaf))
            .map(|(_, shape)| shape.as_slice());
        let bounds = shape
            .or(declared)
            .and_then(|shape| shape.get(axis))
            .copied();
        let mark = (self.spot.clone(), format!("{array}#{axis}"));
        let (Some((first, count)), Some(range)) = (bounds, range) else {
            self.unknown.insert(mark);
            return;
        };
        self.checked.insert(mark);
        #[allow(clippy::cast_precision_loss)]
        let inside = range.lo >= first as f64 && range.hi <= (first + count - 1) as f64;
        let hit = Hit {
            spot: self.spot.clone(),
            array: array.to_owned(),
            axis,
            first,
            count,
            range,
        };
        if !inside && !self.hits.contains(&hit) {
            self.hits.push(hit);
        }
    }

    /// Checks the indexes inside an operand of an instruction.
    pub fn check_operand(
        &mut self,
        operand: &str,
        value: impl Fn(&mut Self, &str) -> Option<Range>,
    ) {
        if !(self.reporting || self.learning) || !operand.contains("A{a=") {
            return;
        }
        for (array, indexes) in elements(operand) {
            for (axis, index) in indexes.into_iter().enumerate() {
                if !index.starts_with("c{") {
                    let range = value(self, index);
                    self.check(array, None, axis, range);
                }
            }
        }
    }
}

/// A number as ST or a constant label writes it: `10`, `K10`, `16#1F`, `2.5`.
pub(super) fn number(text: &str) -> Option<Range> {
    let text = text.trim().replace('_', "").to_ascii_uppercase();
    let (sign, body) = match text.strip_prefix('-') {
        Some(rest) => (-1.0, rest),
        None => (1.0, text.strip_prefix('+').unwrap_or(&text)),
    };
    // `INT#10` and `K10` say the type in front.
    let body = match body.split_once('#') {
        Some((kind, rest)) if kind.starts_with(|c: char| c.is_ascii_alphabetic()) => rest,
        _ => body,
    };
    let based = body
        .strip_prefix('H')
        .map(|digits| (16, digits))
        .or_else(|| {
            Some((
                body.split_once('#')?.0.parse().ok()?,
                body.split_once('#')?.1,
            ))
        });
    if let Some((base, digits)) = based {
        let value = (2..=36)
            .contains(&base)
            .then(|| u32::from_str_radix(digits, base))?;
        return Some(Range::point(sign * f64::from(value.ok()?)));
    }
    let written = body.strip_prefix(['K', 'E']).unwrap_or(body);
    if !written.starts_with(|c: char| c.is_ascii_digit() || c == '-' || c == '+' || c == '.') {
        return None;
    }
    let mut found = Range::point(sign * written.parse::<f64>().ok()?);
    found.real = body.starts_with('E') || written.contains(['.', 'E']);
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_range_finds_the_index_of_each_array() {
        let one = "A{a=l{id=_lid/1/2}:i=[l{id=_lid/1/3},c{s=K_1:v=4:si=s}]}";
        assert_eq!(
            elements(one),
            [(
                "l{id=_lid/1/2}",
                vec!["l{id=_lid/1/3}", "c{s=K_1:v=4:si=s}"]
            )]
        );
        // A member of an element that another element chooses.
        let two =
            "I{b=A{a=l{id=_lid/1/2}:i=[A{a=l{id=_lid/1/5}:i=[tl{id=_iid/1}]}]}:m=pl{id=_lid/9/1}}";
        let found = elements(two);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].1, ["A{a=l{id=_lid/1/5}:i=[tl{id=_iid/1}]}"]);
        assert_eq!(found[1], ("l{id=_lid/1/5}", vec!["tl{id=_iid/1}"]));
        assert_eq!(folded(two), "I{b=l{id=_lid/1/2}:m=pl{id=_lid/9/1}}");
    }

    #[test]
    fn index_range_finds_the_device_before_an_index_register() {
        assert_eq!(moved_from("D210Z0"), Some("D210"));
        assert_eq!(moved_from("W1FLZ2"), Some("W1F"));
        assert_eq!(moved_from("ZR100Z1"), Some("ZR100"));
        let saved = "M{b=d{s=D:a=212:vt=nn}:m=d{s=Zs:a=1:vt=nn}}";
        assert_eq!(moved_from(saved), Some("d{s=D:a=212:vt=nn}"));
        for other in ["Z0", "LZ0", "ZR100", "D210", "@D0", "c{s=K_1:v=4:si=s}"] {
            assert_eq!(moved_from(other), None, "{other}");
        }
        let far = "M{b=M{b=d{s=R:a=8:vt=nn}:m=d{s=Zs:a=1:vt=nn}}:m=c{s=Ats:v=0}}";
        assert!(moved_from(far).is_none() && is_chosen(far));
    }

    #[test]
    fn index_range_reads_numbers_as_they_are_written() {
        let value = |text| number(text).map(|found| (found.lo, found.real));
        assert_eq!(value("K24"), Some((24.0, false)));
        assert_eq!(value("-1"), Some((-1.0, false)));
        assert_eq!(value("16#1F"), Some((31.0, false)));
        assert_eq!(value("H1F"), Some((31.0, false)));
        assert_eq!(value("INT#7"), Some((7.0, false)));
        assert_eq!(value("E120"), Some((120.0, true)));
        assert_eq!(value("0.5"), Some((0.5, true)));
        assert_eq!(value("TRUE"), None);
        assert_eq!(real_constant("c{s=E_2n:v=41480000:t=12.5}"), Some(12.5));
    }
}
