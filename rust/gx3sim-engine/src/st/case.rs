//! The saved CASE copies its selector once with MOV A16, then reads that
//! word as A16s in a StEqOp or an EQ load contact. Only the first matching block executes.
use super::{Compiler, Expression, Result, StMemory, StNode, StProgram};

pub(super) struct WordCase {
    selector: Expression,
    branches: Vec<(Vec<Expression>, StProgram)>,
    otherwise: StProgram,
}

impl WordCase {
    pub(super) fn run(&self, mem: &mut impl StMemory, edges: &mut [bool]) -> Result<super::Flow> {
        let word = self.selector.read(mem)?.integer()? as i16;
        for (arm, (labels, branch)) in self.branches.iter().enumerate() {
            let mut matched = false;
            for label in labels {
                if i64::from(word) == label.read(mem)?.integer()? {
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
            || transfer.status != "transfer"
            || transfer.operation != "MOV"
            || transfer.operand_types != ["A16", "A16"]
            || transfer.position <= 0
        {
            return Err("unsupported ST CASE selector transfer".into());
        }
        let selector = self.source(selector, "A16", &transfer.source_kind, None)?;
        let mut cases = Vec::new();
        let mut otherwise = StProgram::default();
        let mut previous = transfer.position;
        for (i, branch) in branches.iter().enumerate() {
            match (branch.kind.as_str(), branch.children.as_slice()) {
                ("case_branch", [labels, block]) if labels.kind == "case_labels" => {
                    let mut values = Vec::new();
                    let mut last_writer = previous;
                    let mut gate = None;
                    for label in &labels.children {
                        let (value, writer, marker) =
                            self.word_case_label(label, statement, last_writer)?;
                        if gate.replace(marker).is_some_and(|old| old != marker) {
                            return Err("ST CASE labels differ in branch marker".into());
                        }
                        last_writer = writer;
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
    ) -> Result<(Expression, i64, i64)> {
        let compare = self
            .constructs
            .remove(&(label.start, label.end))
            .ok_or("unbound ST CASE label")?;
        let condition = self
            .conditions
            .remove(&(label.start, label.end))
            .ok_or("unbound ST CASE condition")?;
        let [head, kind] = compare.operand_kinds.as_slice() else {
            return Err("invalid ST CASE operand kinds".into());
        };
        let comparison_load = match (compare.operation.as_str(), compare.result.as_str()) {
            ("EQ", "condition") => {
                condition.source_kind == "condition" && condition.writer == condition.load
            }
            ("StEqOp", "temporary") => {
                condition.source_kind == "temporary" && condition.writer < condition.load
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
            || condition.writer != compare.position
            || !(previous < condition.writer && condition.load < condition.marker)
        {
            return Err("unsupported ST CASE comparison or condition".into());
        }
        Ok((
            self.source(label, "A16s", kind, None)?,
            condition.writer,
            condition.marker,
        ))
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
        let label = |n| Expression::Literal(Scalar::Int(n));
        let case = WordCase {
            selector: Expression::Address(Address::Shared(selector.clone())),
            branches: vec![
                (vec![label(2), label(3)], store(22)),
                (vec![label(-1)], store(33)),
                (vec![label(2)], store(44)),
            ],
            otherwise: store(11),
        };
        let mut mem = Memory::default();
        for (word, expected) in [(2, 22), (3, 22), (65535, 33), (0, 11), (32768, 11)] {
            mem.write(&selector, Scalar::Int(word)).unwrap();
            case.run(&mut mem, &mut []).unwrap();
            assert_eq!(mem.read(&output).unwrap(), Scalar::Int(expected));
        }
    }
}
