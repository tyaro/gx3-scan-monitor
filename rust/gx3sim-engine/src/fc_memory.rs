//! Tracks which function formals were written by the current call.
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub(crate) struct Layout {
    table: String,
    inputs: HashSet<i64>,
}

impl Layout {
    pub fn new(table: &str, classes: &[(i64, String)]) -> Self {
        Self {
            table: table.into(),
            inputs: classes
                .iter()
                .filter_map(|(row, class)| {
                    (class.eq_ignore_ascii_case("VAR_INPUT")
                        || class.eq_ignore_ascii_case("VAR_IN_OUT"))
                    .then_some(*row)
                })
                .collect(),
        }
    }
}

#[derive(Clone)]
struct Frame {
    layout: Arc<Layout>,
    written: HashMap<String, u64>,
}

#[derive(Clone, Default)]
pub(crate) struct FunctionMemory {
    active: Vec<Frame>,
    completed: Vec<HashMap<String, Frame>>,
}

impl FunctionMemory {
    pub(crate) fn is_idle(&self) -> bool {
        self.active.is_empty() && self.completed.is_empty()
    }

    pub fn push_scope(&mut self) {
        self.completed.push(HashMap::new());
    }

    pub fn pop_scope(&mut self) {
        self.completed.pop();
    }

    pub fn begin_call(&mut self, layout: &Arc<Layout>) {
        if let Some(scope) = self.completed.last_mut() {
            scope.remove(&layout.table);
        }
        self.active.push(Frame {
            layout: layout.clone(),
            written: HashMap::new(),
        });
    }

    pub fn end_call(&mut self, completed: bool) {
        if let (Some(frame), Some(scope)) = (self.active.pop(), self.completed.last_mut()) {
            if completed {
                scope.insert(frame.layout.table.clone(), frame);
            }
        }
    }

    pub fn write(&mut self, label: &str, mask: u64) {
        if self.active.is_empty() {
            return;
        }
        if let Some((table, _)) = root(label) {
            for frame in self
                .active
                .iter_mut()
                .filter(|frame| frame.layout.table == table)
            {
                *frame.written.entry(label.into()).or_default() |= mask;
            }
        }
    }

    /// For a local or output that has not been fully written by this call,
    /// return the bits it did write. A plain FBD MOV may carry those bits.
    pub fn unwritten(&self, label: &str, mask: u64) -> Option<u64> {
        let completed = self.completed.last().filter(|scope| !scope.is_empty());
        if (self.active.is_empty() && completed.is_none()) || !label.contains("_lid/") {
            return None;
        }
        let (table, row) = root(label)?;
        let active = self
            .active
            .iter()
            .filter(|frame| frame.layout.table == table);
        let missing = |frame: &Frame| {
            let known = frame.written.get(label).copied().unwrap_or_default() & mask;
            (row != -2 && !frame.layout.inputs.contains(&row) && known != mask).then_some(known)
        };
        active
            .chain(
                completed
                    .and_then(|scope| scope.get(table))
                    .filter(|_| row != -3),
            )
            .find_map(missing)
    }

    pub fn read(&self, label: &str, mask: u64) -> Result<(), String> {
        match self.unwritten(label, mask) {
            Some(_) => Err(format!("indeterminate_value_used: {label}")),
            None => Ok(()),
        }
    }
}

fn root(label: &str) -> Option<(&str, i64)> {
    let (_, label) = label.split_once("_lid/")?;
    let (table, row) = label.split_once('/')?;
    let digits = row
        .strip_prefix('-')
        .unwrap_or(row)
        .bytes()
        .take_while(u8::is_ascii_digit)
        .count();
    let sign = usize::from(row.starts_with('-'));
    Some((table, row.get(..digits + sign)?.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unread_outputs_do_not_inherit_previous_calls() {
        let layout = Arc::new(Layout::new("10", &[(1, "VAR_INPUT".into())]));
        let mut memory = FunctionMemory::default();
        memory.push_scope();
        memory.begin_call(&layout);
        memory.push_scope();
        assert!(memory.read("_lid/10/1", u64::MAX).is_ok());
        assert!(memory.read("_lid/10/-3", u64::MAX).is_err());
        memory.write("_lid/10/2", 2);
        assert!(memory.read("_lid/10/2", 2).is_ok());
        assert!(memory.read("_lid/10/2", 0xffff).is_err());
        memory.pop_scope();
        memory.end_call(true);
        assert!(memory.read("_lid/10/2", 2).is_ok());
        assert!(memory.read("_lid/10/-3", u64::MAX).is_ok());
        memory.begin_call(&layout);
        assert!(memory.read("_lid/10/2", 2).is_err());
        memory.end_call(false);
        memory.pop_scope();
        assert!(memory.read("_lid/10/2", u64::MAX).is_ok());
    }
}
