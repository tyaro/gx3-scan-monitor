//! The FOR loops of a saved LD body. Suspended calls retain their caller's loops.
use super::{Arg, JumpTarget, Memory, Result, RowFlow, Scalar};

pub(crate) enum LoopAction<'a> {
    Start(i16),
    Next,
    Break(&'a Arg, &'a JumpTarget),
}
/// How deep FOR may nest. The CPU simulator of GX Works3 stops an R08EN with error 3361H at the 17th.
pub(crate) const MAX_DEPTH: usize = 16;
/// Rows that one outermost loop may run, so that a trial ends where the CPU would stop on its watchdog.
const ROW_LIMIT: usize = 10_000_000;

#[derive(Default)]
pub(crate) struct BodyLoop {
    /// The first row in each open loop and its turns left, the innermost last.
    active: Vec<(usize, i16)>,
    rows: usize,
}
impl BodyLoop {
    pub(crate) fn is_open(&self) -> bool {
        !self.active.is_empty()
    }

    pub(crate) fn finish(&self) -> Result<()> {
        if self.is_open() {
            Err("for_unclosed".into())
        } else {
            Ok(())
        }
    }
    pub(crate) fn next(
        &mut self,
        flow: &RowFlow,
        index: usize,
        row_count: usize,
        memory: &mut Memory,
        subroutine: bool,
    ) -> Result<Option<usize>> {
        if self.is_open() {
            self.rows += 1;
            if self.rows > ROW_LIMIT {
                return Err(format!("loop_limit: {ROW_LIMIT} rows"));
            }
        } else {
            self.rows = 0;
        }
        let next = match flow {
            RowFlow::Next => index + 1,
            RowFlow::Jump(pointer) => {
                if self.is_open() {
                    return Err("jump_in_loop".into());
                }
                pointer.index()?
            }
            RowFlow::Loop(LoopAction::Start(count)) => {
                if self.active.len() == MAX_DEPTH {
                    return Err(format!("for_depth: {MAX_DEPTH}"));
                }
                self.active.push((index + 1, *count));
                index + 1
            }
            RowFlow::Loop(LoopAction::Next) => {
                let (start, left) = self.active.last_mut().ok_or("next_without_for")?;
                *left -= 1;
                if *left == 0 {
                    self.active.pop();
                    index + 1
                } else {
                    *start
                }
            }
            RowFlow::Loop(LoopAction::Break(target, pointer)) => {
                // Only the innermost loop ends.
                let (_, left) = self.active.pop().ok_or("break_without_for")?;
                let next = pointer.index()?;
                memory.write(target, Scalar::Int(i64::from(left)))?;
                next
            }
            RowFlow::GoEnd(target) => {
                if self.is_open() || subroutine {
                    return Err("goend_context".into());
                }
                target.unwrap_or(row_count)
            }
            RowFlow::Return if self.is_open() => return Err("ret_in_loop".into()),
            RowFlow::End if self.is_open() => return Err("fend_in_loop".into()),
            _ => return Ok(None),
        };
        Ok(Some(next))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OUTSIDE: usize = 3 * MAX_DEPTH;

    fn step(
        loops: &mut BodyLoop,
        flow: RowFlow,
        index: usize,
        memory: &mut Memory,
    ) -> Result<usize> {
        loops
            .next(&flow, index, OUTSIDE, memory, false)
            .map(|next| next.expect("a loop decides the next row"))
    }

    fn start(count: i16) -> RowFlow<'static> {
        RowFlow::Loop(LoopAction::Start(count))
    }

    fn end() -> RowFlow<'static> {
        RowFlow::Loop(LoopAction::Next)
    }

    #[test]
    fn an_inner_loop_runs_anew_in_each_turn_of_the_outer_one() {
        // 0: FOR 3, 1: FOR 4, 2: a row, 3: NEXT, 4: a row, 5: NEXT
        let mut memory = Memory::default();
        let mut loops = BodyLoop::default();
        let (mut index, mut inner, mut outer) = (0, 0, 0);
        while index < 6 {
            let flow = match index {
                0 => start(3),
                1 => start(4),
                3 | 5 => end(),
                _ => {
                    inner += usize::from(index == 2);
                    outer += usize::from(index == 4);
                    RowFlow::Next
                }
            };
            index = step(&mut loops, flow, index, &mut memory).unwrap();
        }
        assert_eq!((inner, outer), (12, 3));
        loops.finish().unwrap();
    }

    #[test]
    fn break_ends_the_innermost_loop_and_keeps_the_outer_one() {
        let target = Arg::parse("D0", "A16", true).unwrap();
        let pointer = JumpTarget::Row(4);
        let mut memory = Memory::default();
        let mut loops = BodyLoop::default();
        step(&mut loops, start(3), 0, &mut memory).unwrap();
        step(&mut loops, start(5), 1, &mut memory).unwrap();
        assert_eq!(step(&mut loops, end(), 3, &mut memory), Ok(2));
        let stop = || RowFlow::Loop(LoopAction::Break(&target, &pointer));
        assert_eq!(step(&mut loops, stop(), 2, &mut memory), Ok(4));
        assert_eq!(memory.read(&target).unwrap(), Scalar::Int(4));
        assert_eq!(
            step(&mut loops, end(), 5, &mut memory),
            Ok(1),
            "the outer loop goes on"
        );
        step(&mut loops, stop(), 2, &mut memory).unwrap();
        assert_eq!(memory.read(&target).unwrap(), Scalar::Int(2));
        loops.finish().unwrap();
        assert_eq!(
            step(&mut loops, stop(), 2, &mut memory),
            Err("break_without_for".into())
        );
    }

    #[test]
    fn loops_stop_at_the_deepest_level_and_at_the_row_limit() {
        let mut memory = Memory::default();
        let mut loops = BodyLoop::default();
        for level in 0..MAX_DEPTH {
            step(&mut loops, start(1), level, &mut memory).unwrap();
        }
        assert!(step(&mut loops, start(1), MAX_DEPTH, &mut memory)
            .unwrap_err()
            .starts_with("for_depth"));
        assert_eq!(loops.finish(), Err("for_unclosed".into()));
        for level in 0..MAX_DEPTH {
            step(&mut loops, end(), MAX_DEPTH + level, &mut memory).unwrap();
        }
        loops.finish().unwrap();

        step(&mut loops, start(i16::MAX), 0, &mut memory).unwrap();
        loops.rows = ROW_LIMIT;
        assert!(step(&mut loops, RowFlow::Next, 1, &mut memory)
            .unwrap_err()
            .starts_with("loop_limit"));
    }
}
