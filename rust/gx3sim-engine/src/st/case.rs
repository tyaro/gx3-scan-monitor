//! The saved CASE copies its selector once with MOV A16, then reads that
//! word as A16s in a StEqOp or an EQ load contact. Only the first matching block executes.
use super::{Compiler, Expression, Result, StMemory, StNode, StProgram};

pub(super) struct WordCase {
    selector: Expression,
    branches: Vec<(Vec<Label>, StProgram)>,
    otherwise: StProgram,
}

enum Label {
    Value(Expression),
    /// Both ends are included.
    Range(Expression, Expression),
}

impl Label {
    fn matches(&self, word: i64, mem: &mut impl StMemory) -> Result<bool> {
        Ok(match self {
            Self::Value(value) => word == value.read(mem)?.integer()?,
            Self::Range(low, high) => low.read(mem)?.integer()? <= word && word <= high.read(mem)?.integer()?,
        })
    }
}

impl WordCase {
    pub(super) fn run(&self, mem: &mut impl StMemory, edges: &mut [bool]) -> Result<super::Flow> {
        let word = self.selector.read(mem)?.integer()? as i16;
        for (arm, (labels, branch)) in self.branches.iter().enumerate() {
            let mut matched = false;
            for label in labels {
                if label.matches(i64::from(word), mem)? {
                    matched = true;
                    break;
                }
            }
            crate::fc_trace::statement(branch.block_span, || {
                crate::fc_trace::branch(
                    "CASE",
                    if matched { "taken" } else { "false" },
                    Some(arm + 1),
                    Some(i64::from(word)),
                )
            });
            if matched {
                return branch.run_block(mem, edges);
            }
        }
        crate::fc_trace::branch(
            "CASE",
            if self.otherwise.block_span.is_some() || !self.otherwise.statements.is_empty() {
                "else"
            } else {
                "no_match"
            },
            None,
            Some(i64::from(word)),
        );
        self.otherwise.run_block(mem, edges)
    }
}

impl Compiler<'_> {
    pub(super) fn word_case(&mut self, node: &StNode) -> Result<WordCase> {
        let (selector, branches) = node
            .children
            .split_first()
            .ok_or("missing ST CASE selector")?;
        let transfer = self
            .transfers
            .remove(&(selector.start, selector.end))
            .ok_or("unbound ST CASE selector")?;
        let statement = (node.start, node.end);
        if (transfer.statement_start, transfer.statement_end) != statement
            || transfer.role != "case_selector"
            || transfer.position <= 0
        {
            return Err("unsupported ST CASE selector transfer".into());
        }
        let selector = match (transfer.status.as_str(), transfer.operation.as_str()) {
            ("transfer", "MOV") if transfer.operand_types == ["A16", "A16"] => {
                self.source(selector, "A16", &transfer.source_kind, None)?
            }
            ("operator", _) if transfer.source_kind.is_empty() && transfer.operand_types == ["A16s"; 3] => {
                let op = self
                    .operators
                    .get(&(selector.start, selector.end))
                    .ok_or("unbound ST CASE selector expression")?;
                if op.operation != transfer.operation || op.operand_types != transfer.operand_types {
                    return Err("ST CASE selector expression differs from transfer".into());
                }
                self.source(selector, "A16s", "assignment_target", Some(transfer.position))?
            }
            _ => return Err("unsupported ST CASE selector transfer".into()),
        };
        let mut cases = Vec::new();
        let mut otherwise = StProgram::default();
        let mut previous = transfer.position;
        for (i, branch) in branches.iter().enumerate() {
            match (branch.kind.as_str(), branch.children.as_slice()) {
                ("case_branch", [labels, block]) if labels.kind == "case_labels" => {
                    let mut values = Vec::new();
                    let mut gate = None;
                    for label in &labels.children {
                        let (value, marker) = self.word_case_label(label, statement, previous)?;
                        if gate.replace(marker).is_some_and(|old| old != marker) {
                            return Err("ST CASE labels differ in branch marker".into());
                        }
                        values.push(value);
                    }
                    let mut body = self.block(block)?;
                    body.block_span = Some((branch.start, branch.end));
                    cases.push((values, body));
                    previous = gate.ok_or("empty ST CASE labels")?;
                }
                ("else_branch", [block]) if i + 1 == branches.len() => {
                    otherwise = self.block(block)?;
                }
                _ => return Err("invalid ST CASE branch".into()),
            }
        }
        Ok(WordCase {
            selector,
            branches: cases,
            otherwise,
        })
    }

    fn word_case_label(
        &mut self,
        label: &StNode,
        statement: super::Span,
        previous: i64,
    ) -> Result<(Label, i64)> {
        let compare = self
            .constructs
            .remove(&(label.start, label.end))
            .ok_or("unbound ST CASE label")?;
        let condition = self
            .conditions
            .remove(&(label.start, label.end))
            .ok_or("unbound ST CASE condition")?;
        let (head, kinds) = compare
            .operand_kinds
            .split_first()
            .ok_or("invalid ST CASE operand kinds")?;
        let comparison_load = match (compare.operation.as_str(), compare.result.as_str()) {
            ("EQ", "condition") => {
                condition.source_kind == "condition"
                    && condition.writer == condition.load
                    && condition.writer == compare.position
            }
            // Several labels are joined after their comparisons, so the condition may be written later.
            ("StEqOp" | "BitAndOp", "temporary") => {
                condition.source_kind == "temporary"
                    && condition.writer < condition.load
                    && condition.writer >= compare.position
            }
            _ => false,
        };
        if (compare.statement_start, compare.statement_end) != statement
            || compare.role != "case_label"
            || compare.status != "bound"
            || !comparison_load
            || head != "case_selector"
            || compare.operand_types != ["A16s", "A16s", "Abl"]
            || (condition.statement_start, condition.statement_end) != statement
            || condition.status != "bound"
            || condition.role != "case_label"
            || condition.operand_type != "Abl"
            || !(previous < compare.position && condition.load < condition.marker)
        {
            return Err("unsupported ST CASE comparison or condition".into());
        }
        let value = match (label.kind.as_str(), label.children.as_slice(), kinds) {
            ("case_range", [low, high], [low_kind, high_kind]) if compare.operation == "BitAndOp" => Label::Range(
                self.source(low, "A16s", low_kind, None)?,
                self.source(high, "A16s", high_kind, None)?,
            ),
            ("number" | "name", [], [kind]) if compare.operation != "BitAndOp" => {
                Label::Value(self.source(label, "A16s", kind, None)?)
            }
            _ => return Err("unsupported ST CASE label".into()),
        };
        Ok((value, condition.marker))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{Arg, Memory, Scalar};
    use crate::st::{frame::Address, Statement};

    #[test]
    fn word_case_reads_signed_labels_in_order_and_writes_only_the_selected_branch() {
        let selector = Arg::parse("D0", "A16", false).unwrap();
        let output = Arg::parse("D1", "A16", true).unwrap();
        let store = |value| StProgram {
            positions: Vec::new(),
            block_span: None,
            source: None,
            statements: vec![Statement::Move(
                Address::Shared(output.clone()),
                Expression::Literal(Scalar::Int(value)),
            )],
        };
        let literal = |n| Expression::Literal(Scalar::Int(n));
        let label = |n| Label::Value(literal(n));
        let case = WordCase {
            selector: Expression::Address(Address::Shared(selector.clone())),
            branches: vec![
                (vec![label(2), label(3)], store(22)),
                (vec![label(-1)], store(33)),
                (vec![label(2)], store(44)),
                (vec![label(20), Label::Range(literal(-9), literal(-7))], store(55)),
            ],
            otherwise: store(11),
        };
        let mut mem = Memory::default();
        for (word, expected) in [(2, 22), (3, 22), (65535, 33), (0, 11), (32768, 11), (65526, 11), (65527, 55), (65529, 55), (65530, 11), (20, 55)] {
            mem.write(&selector, Scalar::Int(word)).unwrap();
            case.run(&mut mem, &mut []).unwrap();
            assert_eq!(mem.read(&output).unwrap(), Scalar::Int(expected));
        }
    }
}
