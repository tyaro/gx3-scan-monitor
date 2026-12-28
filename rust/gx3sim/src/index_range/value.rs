//! The values a variable can take, as a lowest and a highest one, and what
//! is to blame for each of the two.
use std::collections::BTreeSet;

/// A place that keeps a value from one instruction to another.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Cell {
    /// Area, first device and how many of them hold the value.
    Device(String, u32, u32),
    /// A label, a member or an array as a whole, as the IR spells it.
    Label(String),
}

/// Why a value has no closer limit.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Origin {
    /// No circuit writes it: a screen, another station or an input unit does.
    Outside(Cell),
    /// Something writes it in a way that is not followed.
    Untracked(Cell),
    /// The result of an instruction or a function that is not followed.
    Result(String),
    /// It moves a little further each time it is computed.
    Growing(Cell),
}

type Blame = BTreeSet<Origin>;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Range {
    pub lo: f64,
    pub hi: f64,
    /// A whole-number division drops the fraction.
    pub real: bool,
    pub low: Blame,
    pub high: Blame,
}

/// Lowest and highest value of a saved type, and whether it is real.
pub(crate) fn limits(code: &str) -> (f64, f64, bool) {
    match code {
        "Abl" => (0.0, 1.0, false),
        "A16u" => (0.0, 65535.0, false),
        "A32u" => (0.0, f64::from(u32::MAX), false),
        "A16" | "A16s" => (f64::from(i16::MIN), f64::from(i16::MAX), false),
        "A32" | "A32s" => (f64::from(i32::MIN), f64::from(i32::MAX), false),
        _ => (f64::NEG_INFINITY, f64::INFINITY, true),
    }
}

/// Causes kept for one side of a value. Those from outside come first.
pub(super) const BLAMED: usize = 12;

fn both(one: &Blame, two: &Blame) -> Blame {
    one.union(two).take(BLAMED).cloned().collect()
}

/// `f64` arithmetic without the undefined results of infinities.
fn product(one: f64, two: f64) -> f64 {
    if one == 0.0 || two == 0.0 {
        0.0
    } else {
        one * two
    }
}

impl Range {
    pub fn new(lo: f64, hi: f64) -> Self {
        Self {
            lo,
            hi,
            real: false,
            low: Blame::new(),
            high: Blame::new(),
        }
    }

    pub fn point(value: f64) -> Self {
        Self::new(value, value)
    }

    /// Any value of the type, because of `origin`.
    pub fn any(code: &str, origin: Origin) -> Self {
        let (lo, hi, real) = limits(code);
        Self {
            lo,
            hi,
            real,
            low: Blame::from([origin.clone()]),
            high: Blame::from([origin]),
        }
    }

    pub fn join(&self, other: &Self) -> Self {
        let side = |same: bool, first: bool, one: &Blame, two: &Blame| match (same, first) {
            (true, _) => both(one, two),
            (_, true) => one.clone(),
            _ => two.clone(),
        };
        Self {
            lo: self.lo.min(other.lo),
            hi: self.hi.max(other.hi),
            real: self.real || other.real,
            low: side(
                self.lo == other.lo,
                self.lo < other.lo,
                &self.low,
                &other.low,
            ),
            high: side(
                self.hi == other.hi,
                self.hi > other.hi,
                &self.high,
                &other.high,
            ),
        }
    }

    pub fn negated(&self) -> Self {
        Self {
            lo: -self.hi,
            hi: -self.lo,
            real: self.real,
            low: self.high.clone(),
            high: self.low.clone(),
        }
    }

    pub fn plus(&self, other: &Self) -> Self {
        Self {
            lo: self.lo + other.lo,
            hi: self.hi + other.hi,
            real: self.real || other.real,
            low: both(&self.low, &other.low),
            high: both(&self.high, &other.high),
        }
    }

    pub fn minus(&self, other: &Self) -> Self {
        self.plus(&other.negated())
    }

    /// The span of the four corners, blamed on every part.
    fn corners(&self, other: &Self, apply: impl Fn(f64, f64) -> f64) -> Self {
        let ends = [
            apply(self.lo, other.lo),
            apply(self.lo, other.hi),
            apply(self.hi, other.lo),
            apply(self.hi, other.hi),
        ];
        // A factor that is one known value keeps the sides of the other apart.
        let (low, high) = if other.lo == other.hi && other.lo >= 0.0 {
            (self.low.clone(), self.high.clone())
        } else if self.lo == self.hi && self.lo >= 0.0 {
            (other.low.clone(), other.high.clone())
        } else {
            let all = both(&both(&self.low, &self.high), &both(&other.low, &other.high));
            (all.clone(), all)
        };
        Self {
            lo: ends.iter().copied().fold(f64::INFINITY, f64::min),
            hi: ends.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            real: self.real || other.real,
            low,
            high,
        }
    }

    pub fn times(&self, other: &Self) -> Self {
        self.corners(other, product)
    }

    pub fn over(&self, other: &Self) -> Option<Self> {
        if other.lo <= 0.0 && other.hi >= 0.0 {
            // Close to zero a real divisor can give any value. A whole one
            // is at least 1 away from it, so the result is not larger.
            if self.real || other.real || (other.lo == 0.0 && other.hi == 0.0) {
                return None;
            }
            let far = self.lo.abs().max(self.hi.abs());
            let all = both(&self.low, &self.high);
            let mut found = Self::new(-far, far);
            if self.lo >= 0.0 && other.lo >= 0.0 {
                found.lo = 0.0;
            }
            (found.low, found.high) = (all.clone(), all);
            return Some(found);
        }
        let whole = !(self.real || other.real);
        Some(self.corners(other, |one, two| {
            let found = if two.is_infinite() { 0.0 } else { one / two };
            if whole {
                found.trunc()
            } else {
                found
            }
        }))
    }

    /// The remainder has the sign of the dividend.
    pub fn remainder(&self, other: &Self) -> Option<Self> {
        if other.lo != other.hi || other.lo == 0.0 || self.real {
            return None;
        }
        let last = other.lo.abs() - 1.0;
        if self.lo >= 0.0 && self.hi <= last {
            return Some(self.clone());
        }
        let mut found = Self::new(0.0, 0.0);
        if self.lo < 0.0 {
            found.lo = self.lo.max(-last);
            found.low.clone_from(&self.low);
        }
        if self.hi > 0.0 {
            found.hi = self.hi.min(last);
        }
        Some(found)
    }

    pub fn magnitude(&self) -> Self {
        if self.lo >= 0.0 {
            return self.clone();
        }
        if self.hi <= 0.0 {
            return self.negated();
        }
        let mut found = self.negated().join(self);
        found.lo = 0.0;
        found.low = Blame::new();
        found
    }

    pub fn at_least(&self, other: &Self) -> Self {
        let mut found = self.clone();
        if other.lo > self.lo {
            found.lo = other.lo;
            found.low.clone_from(&other.low);
        }
        if other.hi > self.hi {
            found.hi = other.hi;
            found.high.clone_from(&other.high);
        }
        found
    }

    pub fn at_most(&self, other: &Self) -> Self {
        self.negated().at_least(&other.negated()).negated()
    }

    /// The value as the type `code` holds it; a real is rounded.
    pub fn stored(&self, code: &str) -> Self {
        let (lo, hi, real) = limits(code);
        let mut found = self.clone();
        if !real && !self.real && (self.lo < lo || self.hi > hi) {
            // A whole number that does not fit starts again from the other end.
            (found.lo, found.hi) = (lo, hi);
            found.low = both(&self.low, &self.high);
            found.high.clone_from(&found.low);
            return found;
        }
        found.real = real;
        if real {
            if code == "Ar32" {
                // Rounding keeps the order, so the ends stay the ends.
                #[allow(clippy::cast_possible_truncation)]
                let short = |value: f64| f64::from(value as f32);
                (found.lo, found.hi) = (short(found.lo), short(found.hi));
            }
            return found;
        }
        if self.real {
            (found.lo, found.hi) = (found.lo.round(), found.hi.round());
        }
        (found.lo, found.hi) = (found.lo.clamp(lo, hi), found.hi.clamp(lo, hi));
        found
    }

    /// Only values of at least `other.lo`; `None` when there are none.
    pub fn above(&self, other: &Self, or_equal: bool) -> Option<Self> {
        let step = f64::from(!or_equal && !self.real && !other.real);
        let floor = other.lo + step;
        let mut found = self.clone();
        if floor > found.lo {
            found.lo = floor;
            found.low.clone_from(&other.low);
        }
        (found.lo <= found.hi).then_some(found)
    }

    /// Only values of at most `other.hi`; `None` when there are none.
    pub fn below(&self, other: &Self, or_equal: bool) -> Option<Self> {
        Some(self.negated().above(&other.negated(), or_equal)?.negated())
    }

    /// Without `other` when that is one value at an end.
    pub fn except(&self, other: &Self) -> Option<Self> {
        if other.lo != other.hi || self.real {
            return Some(self.clone());
        }
        let mut found = self.clone();
        if found.lo == other.lo {
            found.lo += 1.0;
            found.low.clear();
        }
        if found.hi == other.lo {
            found.hi -= 1.0;
            found.high.clear();
        }
        (found.lo <= found.hi).then_some(found)
    }
}

/// A conversion, a selection or an arithmetic function of the library by
/// its name, on inputs without the enable input. `None` when it is not one.
pub(crate) fn library(name: &str, inputs: &[Range], code: &str) -> Option<Range> {
    let name = name.to_ascii_uppercase();
    let name = name.strip_suffix("_E").unwrap_or(&name);
    let folded = |apply: fn(&Range, &Range) -> Range| {
        let (first, rest) = inputs.split_first()?;
        Some(
            rest.iter()
                .fold(first.clone(), |sum, next| apply(&sum, next)),
        )
    };
    let found = match (name, inputs) {
        ("LIMIT", [low, value, high]) => value.at_least(low).at_most(high),
        ("MIN", _) => folded(Range::at_most)?,
        ("MAX", _) => folded(Range::at_least)?,
        ("ADD", _) => folded(Range::plus)?,
        ("MUL", _) => folded(Range::times)?,
        ("SUB", [one, two]) => one.minus(two),
        ("DIV", [one, two]) => one.over(two)?,
        ("MOD", [one, two]) => one.remainder(two)?,
        ("ABS", [one]) => one.magnitude(),
        ("SEL" | "MUX", [_, first, rest @ ..]) => {
            rest.iter().fold(first.clone(), |sum, next| sum.join(next))
        }
        ("MOVE" | "MOV" | "MOVP" | "DMOV" | "DMOVP" | "EMOV" | "EMOVP", [one]) => one.clone(),
        ("INT2FLT" | "FLT2INT" | "DINT2FLT" | "FLT2DINT" | "INT2DINT" | "DINT2INT", [one]) => {
            one.clone()
        }
        // Bit strings and times keep their pattern, not their value.
        (convert, [one]) => {
            let number = |text: &str| matches!(text, "INT" | "DINT" | "REAL" | "LREAL");
            let bits = |text: &str| matches!(text, "WORD" | "DWORD" | "UINT" | "UDINT");
            let (from, to) = convert.split_once("_TO_")?;
            // A small positive value has the same pattern in all of them.
            let small = one.lo >= 0.0 && one.hi <= f64::from(i16::MAX);
            let same = |text: &str| number(text) || (small && bits(text));
            if !same(from) || !same(to) {
                return None;
            }
            one.clone()
        }
        _ => return None,
    };
    Some(if code.is_empty() {
        found
    } else {
        found.stored(code)
    })
}
