//! Pairs the steps of two blocks, leaving steps that only one unit has.
use super::Step;

/// Cells of the alignment table (4 bytes each) for one pair of blocks.
const MAX_CELLS: usize = 40_000_000;

/// The order-preserving pairing with the highest total score. `score`
/// returns 0 for steps that must not be paired. `None` if too large.
pub(super) fn align(
    one: &[Step],
    two: &[Step],
    score: impl Fn(&Step, &Step) -> u32,
) -> Option<Vec<(usize, usize)>> {
    let width = two.len() + 1;
    let cells = (one.len() + 1).checked_mul(width)?;
    if cells > MAX_CELLS {
        return None;
    }
    // best[i][j] is the best total for the tails one[i..] and two[j..].
    let mut best = vec![0_u32; cells];
    for i in (0..one.len()).rev() {
        for j in (0..two.len()).rev() {
            let skip = best[(i + 1) * width + j].max(best[i * width + j + 1]);
            let gain = score(&one[i], &two[j]);
            best[i * width + j] = if gain == 0 {
                skip
            } else {
                skip.max(gain + best[(i + 1) * width + j + 1])
            };
        }
    }
    let (mut i, mut j, mut pairs) = (0, 0, Vec::new());
    while i < one.len() && j < two.len() {
        let here = best[i * width + j];
        let gain = score(&one[i], &two[j]);
        if gain != 0 && here == gain + best[(i + 1) * width + j + 1] {
            pairs.push((i, j));
            i += 1;
            j += 1;
        } else if here == best[(i + 1) * width + j] {
            i += 1;
        } else {
            j += 1;
        }
    }
    Some(pairs)
}
