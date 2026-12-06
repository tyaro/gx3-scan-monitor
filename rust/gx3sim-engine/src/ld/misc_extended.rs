//! Comment file reads and event recording triggers on the trial service image.
use super::{text_conversion, Arg, LabelShapes, Memory, Result, Scalar};
use gx3sim_ir::Instruction;

pub(super) enum Misc {
    Recording(Arg),
    Comment(Box<Comment>),
}

pub(super) struct Comment {
    source: Arg,
    target: Arg,
    busy: Arg,
    full: Arg,
    terminate: Arg,
    count: Arg,
    complete: Arg,
}
impl Misc {
    pub(super) fn compile(i: &Instruction, types: &[&str], labels: &LabelShapes) -> Result<Self> {
        let arg = |raw: &str, code, write| Arg::for_ld(raw, code, write, labels);
        match (i.operation.as_str(), i.condition.as_str(), types) {
            ("DATATRG", "a", ["A16"]) => {
                Ok(Self::Recording(arg(&i.operands[0].operand, "A16s", false)?))
            }
            ("COMRD", "a" | "p", ["Aea", "Asd"]) => {
                let source = &i.operands[0].operand;
                Ok(Self::Comment(Box::new(Comment {
                    source: arg(source, "A16", false).or_else(|_| arg(source, "Abl", false))?,
                    target: Arg::word_block(&i.operands[1].operand, "A16", true, labels)?,
                    busy: arg("SM753", "Abl", true)?,
                    full: arg("SM763", "Abl", false)?,
                    terminate: arg("SM701", "Abl", false)?,
                    count: arg("SD763", "A16", true)?,
                    complete: arg("SM762", "Abl", true)?,
                })))
            }
            _ => Err(format!("unsupported misc signature: {}", i.ld_operation)),
        }
    }
    pub(super) fn run(&self, mem: &mut Memory) -> Result<()> {
        match self {
            Self::Recording(number) => {
                let n = mem.read(number)?.integer()?;
                if !(1..=4).contains(&n) {
                    return Err("recording_number: 3405H".into());
                }
                if let Some(flag) = mem
                    .service
                    .as_mut()
                    .and_then(|im| im.recordings.get_mut(&(n as u16)))
                {
                    *flag = true;
                }
            }
            Self::Comment(comment) => {
                let Comment {
                    source,
                    target,
                    busy,
                    full,
                    terminate,
                    count,
                    complete,
                } = comment.as_ref();
                if mem.read(busy)?.bit()? {
                    return Ok(());
                }
                let comments = mem
                    .service
                    .as_ref()
                    .and_then(|im| im.comment_file.as_ref())
                    .ok_or("comment_file_unconfigured: 2840H")?;
                let key = mem.held_devices(source).map(|(a, i, _)| (a, i));
                let comment = key
                    .as_ref()
                    .and_then(|k| comments.get(k))
                    .ok_or("comment_not_found: 3405H")?;
                let full = mem.read(full)?.bit()?;
                let mut words = if full {
                    comment
                        .encode_utf16()
                        .take(1025)
                        .map(i64::from)
                        .collect::<Vec<_>>()
                } else {
                    let mut words = comment
                        .encode_utf16()
                        .take(16)
                        .map(i64::from)
                        .collect::<Vec<_>>();
                    words.resize(16, 32);
                    words
                };
                if words.len() > 1024 {
                    return Err("comment_length: 2820H".into());
                }
                let len = if full { words.len() } else { 0 };
                if mem.read(terminate)?.bit()? {
                    words.push(0)
                }
                if !words.is_empty() {
                    text_conversion::write_words(mem, target, &words)?;
                }
                mem.write(count, Scalar::Int(len as i64))?;
                mem.write(busy, Scalar::Bool(true))?;
                let im = mem.service.as_mut().unwrap();
                im.file_busy = true;
                im.pending_bits.push((complete.clone(), true));
            }
        }
        Ok(())
    }
}
