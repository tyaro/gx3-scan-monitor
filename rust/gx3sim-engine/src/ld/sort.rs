//! SORTD comparison budgets and SORTTBL jobs published at END.
use super::{Arg, Code, LabelShapes, Memory, Result, Scalar};
use gx3sim_ir::Instruction;
use std::collections::HashMap;

pub(super) enum Sort {
    Table {
        source: Span,
        target: Span,
        rows: Arg,
        columns: Arg,
        key: Arg,
        slot: Slot,
    },
    Incremental {
        source: Span,
        count: Arg,
        budget: Arg,
        done: Arg,
        work: Arg,
    },
}

pub(super) struct Span {
    base: Arg,
    code: Code,
    stride: u32,
}

impl Span {
    fn new(raw: &str, code: Code, write: bool, table: bool, labels: &LabelShapes) -> Result<Self> {
        let wide = matches!(code, Code::Signed32 | Code::Unsigned32);
        if table && wide {
            if let Some(base) = Arg::dword_array_block(raw, code, labels)? {
                return Ok(Self {
                    base,
                    code,
                    stride: 1,
                });
            }
        }
        Ok(Self {
            base: Arg::word_block(raw, "A16", write, labels)?,
            code,
            stride: if wide { 2 } else { 1 },
        })
    }

    fn cells(&self, mem: &Memory, count: u32) -> Result<(Vec<Arg>, Vec<Arg>)> {
        if count == 0 {
            return Ok((Vec::new(), Vec::new()));
        }
        let n = count * self.stride;
        mem.validate_word_block(&self.base, n)?;
        let words = (0..n)
            .map(|i| mem.resolve_word_address(&mem.block_word_arg(&self.base, i)?))
            .collect::<Result<Vec<_>>>()?;
        let entries = words
            .iter()
            .step_by(self.stride as usize)
            .cloned()
            .map(|mut word| {
                word.code = self.code;
                word
            })
            .collect();
        Ok((entries, words))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) enum Slot {
    Columns,
    Rows,
    WideRows,
}
impl Slot {
    fn bits(self) -> (u16, u16) {
        match self {
            Self::Columns => (1 << 2, 1),
            Self::Rows => (1 << 8, 1 << 6),
            Self::WideRows => (1 << 11, 1 << 9),
        }
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Job {
    ends: u32,
    result: Vec<(Arg, Scalar)>,
}
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Runtime {
    tables: Vec<(Slot, Option<Job>)>,
    // None means the sort completed while the rung remains powered.
    incremental: HashMap<usize, Option<(usize, usize)>>,
}

impl Runtime {
    pub(crate) fn finish(mem: &mut Memory) -> Result<()> {
        if mem.sort_runtime.tables.is_empty() {
            return Ok(());
        }
        let register = Arg::parse("SD774", "A16u", true)?;
        let old = mem.read(&register)?.integer()? as u16;
        let mut status = old & !(1 | (1 << 6) | (1 << 9));
        mem.sort_runtime.tables.retain(|(_, job)| job.is_some());
        let mut ready = Vec::new();
        for (slot, job) in &mut mem.sort_runtime.tables {
            let running = job.as_mut().unwrap();
            running.ends -= 1;
            if running.ends == 0 {
                let (busy, done) = slot.bits();
                status = (status & !busy) | done;
                ready.push(job.take().unwrap());
            }
        }
        for job in ready {
            for (target, value) in job.result {
                mem.write(&target, value)?;
            }
        }
        if status != old {
            mem.write(&register, Scalar::Int(status.into()))?;
        }
        Ok(())
    }
}

impl Sort {
    pub(super) fn compile(i: &Instruction, types: &[&str], labels: &LabelShapes) -> Result<Self> {
        let raw = |n: usize| i.operands[n].operand.as_str();
        let arg = |n, code, write| Arg::for_ld(raw(n), code, write, labels);
        let word = |n| arg(n, "A16", false);
        let invalid = || format!("unsupported sort signature: {}", i.ld_operation);
        if i.condition != "a" {
            return Err(invalid());
        }
        match (i.operation.as_str(), types) {
            ("SORTD", [ty, "A16", "A16", "Abl", "A16a"])
                if matches!(*ty, "A16s" | "A16u" | "A32s" | "A32u") =>
            {
                let name = format!(
                    "{}SORTD{}",
                    if ty.starts_with("A32") { "D" } else { "" },
                    if ty.ends_with('u') { "_U" } else { "" }
                );
                if i.ld_operation != name {
                    return Err(invalid());
                }
                Ok(Self::Incremental {
                    source: Span::new(raw(0), Code::parse(ty)?, true, false, labels)?,
                    count: word(1)?,
                    budget: word(2)?,
                    done: arg(3, "Abl", true)?,
                    work: Arg::word_block(raw(4), "A16", true, labels)?,
                })
            }
            (op @ ("SORTTBL" | "SORTTBL2"), [src, "A16", "A16", dst, "A16"]) if src == dst => {
                let (slot, code) = match (op, *src) {
                    ("SORTTBL", "A16") => (Slot::Columns, Code::Signed16),
                    ("SORTTBL", "A16u") => (Slot::Columns, Code::Unsigned16),
                    ("SORTTBL2", "A16") => (Slot::Rows, Code::Signed16),
                    ("SORTTBL2", "A16u") => (Slot::Rows, Code::Unsigned16),
                    ("SORTTBL2", "A32") => (Slot::WideRows, Code::Signed32),
                    ("SORTTBL2", "A32u") => (Slot::WideRows, Code::Unsigned32),
                    _ => return Err(invalid()),
                };
                let expected = format!(
                    "{}{op}{}",
                    if slot == Slot::WideRows { "D" } else { "" },
                    if src.ends_with('u') { "_U" } else { "" }
                );
                if i.ld_operation != expected {
                    return Err(invalid());
                }
                let known = |i| Arg::constant_word(raw(i)).ok();
                let (rows, columns, key) = (known(1), known(2), known(4));
                for (value, maximum, label) in [
                    (rows, 32, "rows"),
                    (columns, 6, "columns"),
                    (key, columns.unwrap_or(6), "key column"),
                ] {
                    if let Some(v) = value {
                        if !(1..=maximum).contains(&v) {
                            return Err(format!("sort_table_shape: 3405H: {label}={v}"));
                        }
                    }
                }
                let minimum = rows.unwrap_or(1) * columns.or(key).unwrap_or(1);
                let source = Span::new(raw(0), code, false, true, labels)?;
                let target = Span::new(raw(3), code, true, true, labels)?;
                for span in [&source, &target] {
                    let words = minimum * span.stride;
                    span.base.check_member_count(words)?;
                    span.base.word_at(words - 1)?;
                }
                Ok(Self::Table {
                    source,
                    target,
                    rows: word(1)?,
                    columns: word(2)?,
                    key: word(4)?,
                    slot,
                })
            }
            _ => Err(invalid()),
        }
    }

    pub(super) fn nonexecuted(&self, edges: &mut [bool], site: usize) {
        if matches!(self, Self::Table { .. }) {
            edges[site] = false;
        }
    }

    pub(super) fn run(
        &self,
        mem: &mut Memory,
        site: usize,
        edges: &mut [bool],
        enabled: bool,
    ) -> Result<()> {
        match self {
            Self::Table {
                source,
                target,
                rows,
                columns,
                key,
                slot,
            } => {
                let old = std::mem::replace(&mut edges[site], enabled);
                if old || !enabled {
                    return Ok(());
                }
                let register = Arg::parse("SD774", "A16u", true)?;
                let status = mem.read(&register)?.integer()? as u16;
                let (busy, _) = slot.bits();
                let index = mem.sort_runtime.tables.iter().position(|(s, _)| s == slot);
                if status & busy != 0
                    || index.is_some_and(|i| mem.sort_runtime.tables[i].1.is_some())
                {
                    return Ok(());
                }
                let rows = mem.read(rows)?.integer()? as usize;
                let cols = mem.read(columns)?.integer()? as usize;
                let key = mem.read(key)?.integer()? as usize;
                for (v, max, label) in [
                    (rows, 32, "rows"),
                    (cols, 6, "columns"),
                    (key, cols, "key column"),
                ] {
                    if !(1..=max).contains(&v) {
                        return Err(format!("sort_table_shape: 3405H: {label}={v}"));
                    }
                }
                let n = (rows * cols) as u32;
                let (sources, sw) = source.cells(mem, n)?;
                let (targets, tw) = target.cells(mem, n)?;
                if !mem.same_storage_cells(&sw, &tw)? {
                    mem.validate_disjoint_words(&sw, &tw)?;
                }
                let values = sources
                    .iter()
                    .map(|c| mem.read(c)?.integer())
                    .collect::<Result<Vec<_>>>()?;
                let descending = mem.read(&Arg::parse("SM774", "Abl", false)?)?.bit()?;
                let column_major = *slot == Slot::Columns;
                let at = |r: usize, c: usize| {
                    if column_major {
                        c * rows + r
                    } else {
                        r * cols + c
                    }
                };
                let mut order: Vec<_> = (0..rows).collect();
                order.sort_by_key(|&r| {
                    if descending {
                        -values[at(r, key - 1)]
                    } else {
                        values[at(r, key - 1)]
                    }
                });
                let result = targets
                    .into_iter()
                    .enumerate()
                    .map(|(i, arg)| {
                        let (r, c) = if column_major {
                            (i % rows, i / rows)
                        } else {
                            (i / cols, i % cols)
                        };
                        (arg, Scalar::Int(values[at(order[r], c)]))
                    })
                    .collect();
                mem.write(&register, Scalar::Int(i64::from(status | busy)))?;
                let job = Some(Job {
                    ends: rows as u32,
                    result,
                });
                if let Some(i) = index {
                    mem.sort_runtime.tables[i].1 = job;
                } else {
                    mem.sort_runtime.tables.push((*slot, job));
                }
            }
            Self::Incremental {
                source,
                count,
                budget,
                done,
                work,
            } => {
                if !enabled {
                    mem.sort_runtime.incremental.remove(&site);
                    return Ok(());
                }
                let previous = mem.sort_runtime.incremental.get(&site).copied();
                if previous == Some(None) {
                    return Ok(());
                }
                let count = mem.read(count)?.integer()? as usize;
                let budget = mem.read(budget)?.integer()? as usize;
                if budget == 0 {
                    return Err("cpu_sort_budget: 0".into());
                }
                let (entries, words) = source.cells(mem, count as u32)?;
                let work = mem.resolve_word_address(work)?;
                let scratch = [mem.block_word_arg(&work, 0)?, mem.block_word_arg(&work, 1)?];
                mem.validate_disjoint_words(&words, &scratch)?;
                let (mut outer, mut index) = previous.flatten().unwrap_or((1, 1));
                if previous.is_some() {
                    let saved = (
                        mem.read(&scratch[0])?.integer()? as usize,
                        mem.read(&scratch[1])?.integer()? as usize,
                    );
                    if saved != (outer, index) || outer >= count {
                        return Err(format!("cpu_sort_work_invalid: {saved:?}"));
                    }
                }
                let descending = mem.read(&Arg::parse("SM703", "Abl", false)?)?.bit()?;
                let mut changed = std::collections::BTreeMap::new();
                for _ in 0..budget {
                    if outer >= count {
                        break;
                    }
                    let value = |n| -> Result<i64> {
                        match changed.get(&n) {
                            Some(value) => Ok(*value),
                            None => mem.read(&entries[n])?.integer(),
                        }
                    };
                    let (a, b) = (value(index - 1)?, value(index)?);
                    if (descending && a < b) || (!descending && a > b) {
                        changed.insert(index - 1, b);
                        changed.insert(index, a);
                    }
                    index -= 1;
                    if index == 0 {
                        outer += 1;
                        index = outer;
                    }
                }
                let complete = outer >= count;
                for (n, v) in changed {
                    mem.write(&entries[n], Scalar::Int(v))?;
                }
                mem.sort_runtime
                    .incremental
                    .insert(site, (!complete).then_some((outer, index)));
                for (cell, n) in scratch.iter().zip([outer, index]) {
                    mem.write(cell, Scalar::Int(if complete { 0 } else { n as i64 }))?;
                }
                mem.write(done, Scalar::Bool(complete))?;
            }
        }
        Ok(())
    }
}
