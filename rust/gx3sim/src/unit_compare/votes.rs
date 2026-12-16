//! How names and device numbers of unit 1 usually appear in unit 2, learned
//! from the paired circuits themselves.
use std::collections::{BTreeMap, BTreeSet};

/// Devices this close to each other are expected to move by the same distance.
const NEAR: i64 = 128;
/// Distinct nearby devices that must agree before they count as a rule.
pub(super) const ENOUGH: usize = 3;

/// A 1 or 2 in a name that may be a unit number, with the word it is in:
/// `AU1_RUN` gives `AU#`, `RUN_1` gives `RUN_#`. In a longer number only the
/// digit after a leading zero counts: loop `TIC_0101` of unit 1 gives `0#01`.
pub(super) struct Mark {
    pub at: usize,
    pub unit: char,
    pub family: String,
}

pub(super) fn marks(name: &str) -> Vec<Mark> {
    let chars: Vec<char> = name.chars().collect();
    let digit = |at: usize| chars.get(at).is_some_and(|ch| ch.is_numeric());
    let edge = |ch: char| matches!(ch, '_' | '.' | '[' | ']' | ' ' | '\u{3000}');
    let mut found = Vec::new();
    for (at, &ch) in chars.iter().enumerate() {
        let unit = match ch {
            '1' | '１' => '1',
            '2' | '２' => '2',
            _ => continue,
        };
        let first = (0..at).rev().take_while(|&index| digit(index)).last();
        let length = (at..chars.len()).take_while(|&index| digit(index)).count();
        let alone = first.is_none() && length == 1;
        let padded = first == at.checked_sub(1) && chars.get(at.wrapping_sub(1)) == Some(&'0');
        if !(alone || padded && first.is_some() && (length == 1 || length >= 3)) {
            continue;
        }
        let mut start = at;
        while start > 0 && !edge(chars[start - 1]) {
            start -= 1;
        }
        let mut end = at + 1;
        while end < chars.len() && !edge(chars[end]) {
            end += 1;
        }
        // A bare number says nothing alone, so it takes the word before it.
        if start == at && end == at + 1 && start > 1 {
            start -= 1;
            while start > 0 && !edge(chars[start - 1]) {
                start -= 1;
            }
        }
        let family = (start..end)
            .map(|index| if index == at { '#' } else { chars[index] })
            .collect();
        found.push(Mark { at, unit, family });
    }
    found
}

/// The name without its unit marks, to see whether two names correspond.
pub(super) fn unmarked(name: &str) -> String {
    let mut chars: Vec<char> = name.chars().collect();
    for mark in marks(name) {
        chars[mark.at] = '#';
    }
    chars.into_iter().collect()
}

/// `name` with the given marks turned to the other unit.
fn turned(name: &str, at: &[usize]) -> String {
    name.chars()
        .enumerate()
        .map(|(index, ch)| match ch {
            _ if !at.contains(&index) => ch,
            '1' => '2',
            '2' => '1',
            '１' => '２',
            '２' => '１',
            _ => ch,
        })
        .collect()
}

#[derive(Default)]
pub(super) struct Names {
    /// Distinct names per family that change, and that stay, between units.
    changes: BTreeMap<String, BTreeSet<String>>,
    stays: BTreeMap<String, BTreeSet<String>>,
}

impl Names {
    pub fn add(&mut self, one: &str, two: &str) {
        if unmarked(one) != unmarked(two) {
            return;
        }
        for (a, b) in marks(one).into_iter().zip(marks(two)) {
            let side = if a.unit == b.unit {
                &mut self.stays
            } else {
                &mut self.changes
            };
            side.entry(a.family).or_default().insert(unmarked(one));
        }
    }

    /// Whether some mark that differs between the two names usually stays.
    pub fn unusual(&self, one: &str, two: &str) -> bool {
        marks(one).into_iter().zip(marks(two)).any(|(a, b)| {
            let count = |side: &BTreeMap<String, BTreeSet<String>>| {
                side.get(&a.family).map_or(0, BTreeSet::len)
            };
            let stays = count(&self.stays);
            a.unit != b.unit && stays >= ENOUGH && stays > count(&self.changes)
        })
    }

    /// The same name for the other unit, if the name carries a unit number.
    pub fn counterpart(&self, name: &str) -> Option<String> {
        let count = |side: &BTreeMap<String, BTreeSet<String>>, family: &str| {
            side.get(family).map_or(0, BTreeSet::len)
        };
        let at: Vec<usize> = marks(name)
            .into_iter()
            .filter(|mark| {
                let changes = count(&self.changes, &mark.family);
                changes >= ENOUGH && changes > count(&self.stays, &mark.family)
                    || self
                        .changes
                        .get(&mark.family)
                        .is_some_and(|names| names.contains(&unmarked(name)))
            })
            .map(|mark| mark.at)
            .collect();
        (!at.is_empty()).then(|| turned(name, &at))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum DeviceView {
    Usual,
    /// Nearby devices move by this distance, this one does not.
    Unlike(i64),
    /// The same device in both units, where nearby ones are separate.
    Shared(i64),
    /// The number of one side lies among the numbers of the other unit. Holds
    /// the number expected in unit 1 or in unit 2.
    OtherSide(Option<i64>, Option<i64>),
    /// Elsewhere this device is paired with another one, given here.
    Elsewhere(i64),
    /// Too few nearby devices to learn from.
    Unknown,
}

/// Device pairs of one area: numbers in unit 1 and in unit 2.
#[derive(Default)]
pub(super) struct Devices {
    by_one: BTreeMap<String, BTreeSet<(i64, i64)>>,
    by_two: BTreeMap<String, BTreeSet<(i64, i64)>>,
}

impl Devices {
    pub fn add(&mut self, area: &str, one: i64, two: i64) {
        let pairs = self.by_one.entry(area.into()).or_default();
        pairs.insert((one, two));
        let pairs = self.by_two.entry(area.into()).or_default();
        pairs.insert((two, one));
    }

    /// Distances of the pairs near `number`, other than pairs of `number`.
    fn near(&self, area: &str, number: i64, second: bool) -> BTreeMap<i64, usize> {
        let mut counts = BTreeMap::new();
        let side = if second { &self.by_two } else { &self.by_one };
        let range = (number - NEAR, i64::MIN)..=(number + NEAR, i64::MAX);
        let Some(all) = side.get(area) else {
            return counts;
        };
        for &(here, there) in all.range(range) {
            if here != number {
                let distance = if second { here - there } else { there - here };
                *counts.entry(distance).or_default() += 1;
            }
        }
        counts
    }

    fn best(counts: &BTreeMap<i64, usize>, same: bool) -> Option<(i64, usize)> {
        counts
            .iter()
            .filter(|(distance, _)| same || **distance != 0)
            .map(|(distance, count)| (*distance, *count))
            .max_by_key(|(distance, count)| (*count, std::cmp::Reverse(distance.abs())))
    }

    /// The number of the same device in the other unit.
    pub fn counterpart(&self, area: &str, number: i64, second: bool) -> Option<i64> {
        let (distance, count) = Self::best(&self.near(area, number, second), true)?;
        (count >= ENOUGH).then_some(if second {
            number - distance
        } else {
            number + distance
        })
    }

    /// Another device that `number` is paired with, unless that one is also
    /// used unchanged by both units.
    fn elsewhere(&self, area: &str, number: i64) -> Option<i64> {
        let pairs = self.by_one.get(area)?;
        [&self.by_one, &self.by_two]
            .into_iter()
            .filter_map(|side| side.get(area))
            .flat_map(|side| side.range((number, i64::MIN)..=(number, i64::MAX)))
            .map(|&(_, other)| other)
            .find(|&other| other != number && !pairs.contains(&(other, other)))
    }

    pub fn view(&self, area: &str, one: i64, two: i64) -> DeviceView {
        let distance = two - one;
        let first = self.near(area, one, false);
        let second = self.near(area, two, true);
        let separate =
            |counts: &BTreeMap<i64, usize>| Self::best(counts, false).map_or(0, |(_, count)| count);
        // Unit 1 uses a number from the range of unit 2, or the reverse.
        let one_side = self.near(area, one, true);
        let two_side = self.near(area, two, false);
        let strange = |there: &BTreeMap<i64, usize>, here: &BTreeMap<i64, usize>| {
            separate(there) >= ENOUGH && separate(here) < ENOUGH
        };
        // Moving by the same distance as the neighbours is never strange:
        // unit 2 may start where the range of unit 1 ends.
        if strange(&one_side, &first) {
            let usual = Self::best(&one_side, false).map(|(usual, _)| usual);
            if usual.is_some_and(|usual| usual != distance) {
                return DeviceView::OtherSide(usual.map(|usual| one - usual), None);
            }
        }
        if strange(&two_side, &second) {
            let usual = Self::best(&two_side, false).map(|(usual, _)| usual);
            if usual.is_some_and(|usual| usual != distance) {
                return DeviceView::OtherSide(None, usual.map(|usual| two + usual));
            }
        }
        let own = first.get(&distance).copied().unwrap_or(0);
        match Self::best(&first, true) {
            Some((usual, count)) if count >= ENOUGH && usual != distance && own * 2 < count => {
                return DeviceView::Unlike(usual);
            }
            _ => {}
        }
        if distance == 0 {
            if let Some(other) = self.elsewhere(area, one) {
                return DeviceView::Elsewhere(other);
            }
            return match Self::best(&first, false) {
                Some((usual, count)) if count >= ENOUGH => DeviceView::Shared(usual),
                _ => DeviceView::Usual,
            };
        }
        let everywhere = self.by_one.get(area).map_or(0, |pairs| {
            pairs.iter().filter(|(a, b)| b - a == distance).count()
        });
        if everywhere < ENOUGH {
            DeviceView::Unknown
        } else {
            DeviceView::Usual
        }
    }
}
