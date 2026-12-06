//! R08ENCPU database instructions on decoded, detached WORD-column tables.
use super::{
    registers::wide,
    text_conversion::{read_words, write_words},
    Arg, LabelShapes, Memory, Result, Scalar,
};
use gx3sim_ir::{
    database::{Database, Record, Table},
    Instruction,
};

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Runtime {
    image: Database,
    busy: bool,
    pending: Vec<(Arg, bool)>,
    active: Vec<Arg>,
}
impl Runtime {
    pub(crate) fn new(image: Database) -> Self {
        Self {
            image,
            ..Self::default()
        }
    }
    pub(crate) fn finish(mem: &mut Memory) -> Result<()> {
        let Some(mut db) = mem.database.take() else {
            return Ok(());
        };
        let result = (|| {
            if db.busy {
                mem.write(&Arg::parse("SM753", "Abl", true)?, Scalar::Bool(false))?;
                db.busy = false;
            }
            for bit in db.active.drain(..) {
                mem.write(&bit, Scalar::Bool(false))?;
            }
            for (bit, value) in db.pending.drain(..) {
                mem.write(&bit, Scalar::Bool(value))?;
                db.active.push(bit);
            }
            Ok(())
        })();
        mem.database = Some(db);
        result
    }
}

#[derive(Debug)]
enum Failure {
    Status(u16),
    Runtime(String),
}
impl From<String> for Failure {
    fn from(e: String) -> Self {
        Self::Runtime(e)
    }
}
type DbResult<T> = std::result::Result<T, Failure>;
fn require(ok: bool, status: u16) -> DbResult<()> {
    if ok {
        Ok(())
    } else {
        Err(Failure::Status(status))
    }
}
fn text(words: &[u16]) -> DbResult<String> {
    String::from_utf16(words.split(|&w| w == 0).next().unwrap_or_default())
        .map_err(|_| Failure::Status(0x0954))
}
fn lookup<'a>(
    names: impl IntoIterator<Item = &'a String>,
    key: &str,
    code: u16,
) -> DbResult<String> {
    let key = fold(key);
    names
        .into_iter()
        .find(|n| fold(n) == key)
        .cloned()
        .ok_or(Failure::Status(code))
}
// Uppercase expansion followed by lowercase provides a common comparison key.
// Default Unicode folding keeps dotless i distinct and expands capital sharp S.
fn fold(s: &str) -> String {
    let mut key = String::new();
    for ch in s.chars() {
        match ch {
            'ı' => key.push(ch),
            'ẞ' => key.push_str("ss"),
            _ => key.extend(ch.to_uppercase().flat_map(char::to_lowercase)),
        }
    }
    key
}
pub(super) struct Command {
    op: String,
    args: Vec<Arg>,
    done: [Arg; 2],
    status: Arg,
}
impl Command {
    pub(super) fn compile(i: &Instruction, types: &[&str], labels: &LabelShapes) -> Result<Self> {
        let op = i.operation.as_str();
        let forms: &[&str] = match op {
            "DBIMPORT" | "DBEXPORT" => &["Asd", "Aba", "A16"],
            "DBOPEN" => &["Asd", "A16", "Aba", "A16"],
            "DBCLOSE" | "DBTRANS" | "DBCOMMIT" | "DBROLBAK" => &["A16", "Aba", "A16"],
            "DBINSERT" => &["A16", "Asd", "A16", "A16", "Aba", "A16"],
            "DBUPDATE" | "DBSELECT" => &["A16", "Asd", "A16", "A16", "A16", "Aba", "A16"],
            "DBDELETE" => &["A16", "Asd", "A16", "Aba", "A16"],
            _ => return Err("unsupported database operation".into()),
        };
        if types != forms
            || !matches!(i.condition.as_str(), "a" | "p")
            || i.ld_operation != format!("{op}{}", if i.condition == "p" { "P" } else { "" })
        {
            return Err("unsupported database signature".into());
        }
        let raw = |n: usize| i.operands[n].operand.as_str();
        let end = types.len() - 2;
        let mut args = Vec::new();
        for n in 0..end {
            let write = (op == "DBOPEN" && n == 1) || (op == "DBSELECT" && n == 4);
            let count = match (op, n) {
                ("DBSELECT", 3) => 4,
                ("DBINSERT" | "DBUPDATE", 3) | ("DBDELETE", 2) | ("DBUPDATE", 4) => 2,
                _ => 1,
            };
            let a = Arg::word_block(raw(n), "A16", write, labels)?;
            a.check_member_count(count)?;
            a.word_at(count - 1)?;
            args.push(a);
        }
        let base = Arg::for_ld(raw(end), "Abl", true, labels)?;
        let done = if let Some(cells) = base.declared_bit_cells(labels)? {
            [
                cells.first().cloned().ok_or("bit_block_unresolved")?,
                cells.get(1).cloned().ok_or("bit_block_unresolved")?,
            ]
        } else {
            [base.bit_span_at(0)?, base.bit_span_at(1)?]
        };
        Ok(Self {
            op: op.into(),
            args,
            done,
            status: Arg::for_ld(raw(end + 1), "A16u", true, labels)?,
        })
    }
    pub(super) fn run(&self, mem: &mut Memory) -> Result<()> {
        let mut db = mem.database.take().unwrap_or_default();
        let result = (|| {
            if db.image.check_startup_flag
                && !mem.read(&Arg::parse("SM1498", "Abl", false)?)?.bit()?
            {
                return Ok(());
            }
            let busy = Arg::parse("SM753", "Abl", true)?;
            let status = if db.busy {
                0x0104
            } else {
                if mem.read(&busy)?.bit()? {
                    return Ok(());
                }
                let status = match self.perform(mem, &mut db.image) {
                    Ok(()) => 0,
                    Err(Failure::Status(s)) => s,
                    Err(Failure::Runtime(e)) => return Err(e),
                };
                db.busy = true;
                mem.write(&busy, Scalar::Bool(true))?;
                status
            };
            mem.write(&self.status, Scalar::Int(status.into()))?;
            db.pending.extend([
                (self.done[0].clone(), true),
                (self.done[1].clone(), status != 0),
            ]);
            Ok(())
        })();
        mem.database = Some(db);
        result
    }

    fn perform(&self, mem: &mut Memory, image: &mut Database) -> DbResult<()> {
        let op = self.op.as_str();
        let args = &self.args;
        if matches!(op, "DBIMPORT" | "DBEXPORT" | "DBOPEN") {
            let path = text(&wide(mem, &args[0])?)?.replace('\\', "/");
            require(path.starts_with("2:/"), 0x0107)?;
            let (dir, name) = path.rsplit_once('/').unwrap();
            require(path.chars().count() <= 128 && !name.is_empty(), 0x094a)?;
            if op == "DBIMPORT" {
                require(image.handles.is_empty(), 0x1022)?;
                let key = lookup(image.text_files.keys(), &path, 0x1000)?;
                let (base, tables) = &image.text_files[&key];
                let new = format!("{dir}/{base}");
                let target = lookup(image.databases.keys(), &new, 0).unwrap_or(new);
                image.databases.insert(target, tables.clone());
                return Ok(());
            }
            require(image.transaction.is_none(), 0x1014)?;
            let path = lookup(image.databases.keys(), &path, 0x094b)?;
            if op == "DBEXPORT" {
                let name = path.rsplit('/').next().unwrap().to_owned();
                image.text_files.insert(
                    format!("{path}.txt"),
                    (name, image.databases[&path].clone()),
                );
            } else {
                require(!image.handles.values().any(|p| p == &path), 0x1021)?;
                let h = (1..=4)
                    .find(|n| !image.handles.contains_key(n))
                    .ok_or(Failure::Status(0x1002))?;
                mem.write(&mem.block_word_arg(&args[1], 0)?, Scalar::Int(h.into()))?;
                image.handles.insert(h, path);
            }
            return Ok(());
        }
        let h = mem.read(&mem.block_word_arg(&args[0], 0)?)?.integer()? as u16;
        require((1..=4).contains(&h), 0x1004)?;
        let path = image
            .handles
            .get(&h)
            .ok_or(Failure::Status(0x1003))?
            .clone();
        let tables = image
            .databases
            .get_mut(&path)
            .ok_or(Failure::Status(0x094b))?;
        match op {
            "DBTRANS" => {
                require(image.handles.len() == 1, 0x1015)?;
                require(image.transaction.is_none(), 0x0984)?;
                image.transaction = Some((h, tables.clone()));
            }
            "DBCLOSE" => {
                image.handles.remove(&h);
                image.transaction = None;
            }
            "DBCOMMIT" | "DBROLBAK" => {
                require(
                    image
                        .transaction
                        .as_ref()
                        .is_some_and(|(owner, _)| *owner == h),
                    0x1011,
                )?;
                let (_, saved) = image.transaction.take().unwrap();
                if op == "DBROLBAK" {
                    *tables = saved;
                }
            }
            _ => {
                let name = lookup(tables.keys(), &text(&wide(mem, &args[1])?)?, 0x0942)?;
                self.records(mem, tables.get_mut(&name).unwrap())?;
            }
        }
        Ok(())
    }
    fn records(&self, mem: &mut Memory, table: &mut Table) -> DbResult<()> {
        let args = &self.args;
        let op = self.op.as_str();
        if op == "DBDELETE" {
            let (matches, _) = filter(mem, &args[2], table, false)?;
            let mut i = 0;
            table.rows.retain(|_| {
                let keep = matches.binary_search(&i).is_err();
                i += 1;
                keep
            });
            return Ok(());
        }
        let count = mem.read(&mem.block_word_arg(&args[2], 0)?)?.integer()? as usize;
        let columns = if count == 0 {
            require(op != "DBUPDATE", 0x1007)?;
            table.fields.clone()
        } else {
            require(count <= 128.min(table.fields.len()), 0x1008)?;
            let data = words(mem, &args[2], 1 + 32 * count)?;
            let mut cols = Vec::new();
            for field in data[1..].as_chunks::<32>().0 {
                let name = lookup(&table.fields, &text(field)?, 0x094e)?;
                cols.push(name);
            }
            require(
                cols.iter().collect::<std::collections::BTreeSet<_>>().len() == count,
                0x094d,
            )?;
            cols
        };
        let width = columns.len();
        require(width != 0, 0x1007)?;
        if op == "DBSELECT" {
            let (rows, header) = filter(mem, &args[3], table, true)?;
            let (size, limit) = (header[2] as usize, header[3] as usize);
            require(size <= 32768, 0x1030)?;
            require(limit <= 64, 0x1031)?;
            let n = rows
                .len()
                .min(if limit == 0 { 16 } else { limit })
                .min((if size == 0 { 1024 } else { size }) / width);
            let mut out = vec![n as i64];
            for r in &rows[..n] {
                for col in &columns {
                    out.push(i64::from(
                        table.rows[*r]
                            .get(col)
                            .copied()
                            .flatten()
                            .unwrap_or_default(),
                    ));
                }
            }
            write_words(mem, &args[4], &out)?;
            return Ok(());
        }
        let head = words(mem, &args[3], 2)?;
        let count = head[0] as usize;
        let size = head[1] as usize;
        if op == "DBUPDATE" {
            require(count == width, 0x1012)?;
            let (rows, _) = filter(mem, &args[4], table, false)?;
            let data = words(mem, &args[3], 2 + width)?;
            for r in rows {
                for (col, v) in columns.iter().zip(&data[2..]) {
                    table.rows[r].insert(col.clone(), Some(*v));
                }
            }
        } else {
            require(count > 0, 0x1009)?;
            require(size == width, 0x1012)?;
            require(count * width <= 32768, 0x1040)?;
            let data = words(mem, &args[3], 2 + count * width)?;
            for row in data[2..].chunks_exact(width) {
                table.rows.push(
                    columns
                        .iter()
                        .cloned()
                        .zip(row.iter().copied().map(Some))
                        .collect(),
                );
            }
        }
        Ok(())
    }
}
fn words(mem: &Memory, base: &Arg, n: usize) -> DbResult<Vec<u16>> {
    Ok(read_words(mem, base, n)?
        .into_iter()
        .map(|w| w as u16)
        .collect())
}
struct Condition {
    field: String,
    op: u16,
    join: u16,
    value: u16,
}
impl Condition {
    fn matches(&self, row: &Record) -> bool {
        let v = row.get(&self.field).copied().flatten();
        match (self.op, v) {
            (7, v) => v.is_none(),
            (8, v) => v.is_some(),
            (_, None) => false,
            (1, Some(v)) => v == self.value,
            (2, Some(v)) => v != self.value,
            (3, Some(v)) => v < self.value,
            (4, Some(v)) => v > self.value,
            (5, Some(v)) => v <= self.value,
            (6, Some(v)) => v >= self.value,
            _ => unreachable!(),
        }
    }
}
fn filter(
    mem: &Memory,
    base: &Arg,
    table: &Table,
    select: bool,
) -> DbResult<(Vec<usize>, Vec<u16>)> {
    let h = words(mem, base, if select { 4 } else { 2 })?;
    let (first, second) = (h[0], h[1]);
    if first == 0 {
        require(select && second == 0, 0x101b)?;
        return Ok(((0..table.rows.len()).collect(), h));
    }
    require(first == 1 && second <= 1, 0x102e)?;
    let data = words(mem, base, h.len() + 35 * (1 + usize::from(second)))?;
    let mut conditions = Vec::new();
    for chunk in data[h.len()..].as_chunks::<35>().0 {
        let field = lookup(&table.fields, &text(&chunk[..32])?, 0x094e)?;
        let (op, join, value) = (chunk[32], chunk[33], chunk[34]);
        require((1..=8).contains(&op), 0x100e)?;
        require(join <= 2, 0x101e)?;
        conditions.push(Condition {
            field,
            op,
            join,
            value,
        });
    }
    let join = conditions[0].join;
    require(conditions.last().unwrap().join == 0, 0x101f)?;
    require(second == 0 || join != 0, 0x100f)?;
    let mut rows = Vec::new();
    for (i, row) in table.rows.iter().enumerate() {
        let mut matches = conditions.iter().map(|c| c.matches(row));
        if if join == 2 {
            matches.any(|v| v)
        } else {
            matches.all(|v| v)
        } {
            rows.push(i)
        }
    }
    Ok((rows, h))
}
