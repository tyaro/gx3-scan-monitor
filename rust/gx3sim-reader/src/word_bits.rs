//! Where GX Works3 puts the values of a structure whose BOOLs take bits of the words (the bit designation).
//! The rules are those of the CPU simulator of GX Works3 1.130 (R08EN).
use crate::Result;

#[derive(Default)]
pub(crate) struct WordBits {
    /// The words so far.
    pub(crate) words: i64,
    /// The used bits of the word that the last BOOLs went to.
    open: Option<u8>,
    /// The bit that the next word for BOOLs starts with.
    start: u8,
    /// Whether a structure of BOOLs alone has just ended.
    ended: bool,
}

impl WordBits {
    /// The first of `count` words.
    pub(crate) fn take_words(&mut self, count: i64) -> Option<i64> {
        let first = self.words;
        self.words = first.checked_add(count)?;
        (self.open, self.start, self.ended) = (None, 0, false);
        Some(first)
    }

    /// The word and the bit of the first of `count` BOOLs, 1 or more. They go on in the word of the BOOLs
    /// before them, and from its last bit to the next word.
    pub(crate) fn take_bits(&mut self, count: i64) -> Result<(i64, u8)> {
        if self.ended {
            return Err(ONLY_BITS.into());
        }
        let first = match self.open {
            Some(used) if used < 16 => (self.words - 1, used),
            _ => {
                self.words += 1;
                (self.words - 1, self.start)
            }
        };
        let last = count.checked_add(i64::from(first.1) - 1).ok_or("BOOL の配列が大きすぎます")?;
        self.words = first.0.checked_add(last / 16 + 1).ok_or("BOOL の配列が大きすぎます")?;
        (self.open, self.start) = (Some((last % 16) as u8 + 1), 0);
        Ok(first)
    }

    /// The first BOOLs of a structure share the word of those before it.
    pub(crate) fn begin(&self, only_bits: bool) -> Result<()> {
        // GX Works3 has not been compared.
        if only_bits && (self.open.is_some() || self.ended) { Err(ONLY_BITS.into()) } else { Ok(()) }
    }

    /// What follows a structure starts a new word.
    pub(crate) fn end(&mut self, only_bits: bool) {
        (self.open, self.ended) = (None, only_bits);
    }

    /// The bit that every element of an array of structures starts with, before the first one.
    pub(crate) fn first_bit(&self) -> u8 {
        self.open.map_or(self.start, |used| used % 16)
    }

    /// Before each element after the first one.
    pub(crate) fn next_element(&mut self, first_bit: u8) {
        (self.open, self.start) = (None, first_bit);
    }
}

const ONLY_BITS: &str = "ビット指定で、BOOL だけの構造体の前後に BOOL が続く割付は未対応です";

#[cfg(test)]
mod tests {
    use super::*;

    /// GX Works3 1.130, R08EN: lead BOOL; part (BOOL, INT, BOOL); BOOL; ARRAY[0..1] OF part; INT.
    #[test]
    fn a_structure_shares_its_first_word_and_not_its_last() {
        let mut place = WordBits::default();
        let part = |place: &mut WordBits| {
            place.begin(false).unwrap();
            let own = (place.take_bits(1).unwrap(), place.take_words(1).unwrap(), place.take_bits(1).unwrap());
            place.end(false);
            own
        };
        assert_eq!(place.take_bits(1), Ok((0, 0)));
        assert_eq!(part(&mut place), ((0, 1), 1, (2, 0)));
        assert_eq!(place.take_bits(1), Ok((3, 0)));
        let first = place.first_bit();
        assert_eq!(part(&mut place), ((3, 1), 4, (5, 0)));
        place.next_element(first);
        assert_eq!(part(&mut place), ((6, 1), 7, (8, 0)));
        assert_eq!(place.take_words(1), Some(9));
    }

    #[test]
    fn bools_go_on_in_the_next_word() {
        let mut place = WordBits::default();
        assert_eq!(place.take_words(1), Some(0));
        assert_eq!(place.take_bits(18), Ok((1, 0)));
        assert_eq!(place.take_bits(1), Ok((2, 2)));
        assert_eq!(place.take_words(1), Some(3));
        assert_eq!(place.take_bits(16), Ok((4, 0)));
        assert_eq!(place.first_bit(), 0);
        assert_eq!(place.take_bits(1), Ok((5, 0)));
        assert!(place.begin(true).is_err());
        place.end(true);
        assert!(place.take_bits(1).is_err());
        assert_eq!(place.take_words(2), Some(6));
        assert!(place.begin(true).is_ok());
    }
}
