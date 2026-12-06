//! One FOR level per saved LD body. Suspended calls retain their caller's loop.
use super::{Arg, JumpTarget, Memory, Result, RowFlow, Scalar};

pub(crate) enum LoopAction<'a> {
    Start(i16),
    Next,
    Break(&'a Arg, &'a JumpTarget),
}
#[derive(Default)]
pub(crate) struct BodyLoop {
    active: Option<(usize, i16)>,
}
impl BodyLoop {
    pub(crate) fn finish(&self) -> Result<()> {
        if self.active.is_some() {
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
        let next = match flow {
            RowFlow::Next => index + 1,
            RowFlow::Jump(pointer) => {
                if self.active.is_some() {
                    return Err("jump_in_loop".into());
                }
                pointer.index()?
            }
            RowFlow::Loop(LoopAction::Start(count)) => {
                if self.active.is_some() {
                    return Err("for_nested".into());
                }
                self.active = Some((index + 1, *count));
                index + 1
            }
            RowFlow::Loop(LoopAction::Next) => {
                let (start, left) = self.active.as_mut().ok_or("next_without_for")?;
                *left -= 1;
                if *left == 0 {
                    self.active = None;
                    index + 1
                } else {
                    *start
                }
            }
            RowFlow::Loop(LoopAction::Break(target, pointer)) => {
                let (_, left) = self.active.ok_or("break_without_for")?;
                let next = pointer.index()?;
                memory.write(target, Scalar::Int(i64::from(left)))?;
                self.active = None;
                next
            }
            RowFlow::GoEnd(target) => {
                if self.active.is_some() || subroutine {
                    return Err("goend_context".into());
                }
                target.unwrap_or(row_count)
            }
            RowFlow::Return if self.active.is_some() => return Err("ret_in_loop".into()),
            RowFlow::End if self.active.is_some() => return Err("fend_in_loop".into()),
            _ => return Ok(None),
        };
        Ok(Some(next))
    }
}
