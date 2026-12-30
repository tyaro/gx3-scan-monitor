//! Three or more terms joined by the same AND, OR or XOR.
//!
//! GX Works3 joins them in an order of its own, through parentheses too: `NOT a AND b <> 0 AND c[i] <> b`
//! is saved as `(c[i] <> b AND b <> 0) AND NOT a` (ST_CHAIN of samples/st-operation-order.gx3). The terms
//! are therefore matched as a list, each used once, and the source keeps the grouping it is written with.
use super::conditional::Entries;
use super::expression::{mnemonic, starts_with, Arithmetic, Calculated, Expr, Output};
use super::*;

/// The terms of the chain from left to right, if the expression joins three or more.
pub(super) fn terms<'e, 'a>(expr: &'e Expr<'a>) -> Option<Vec<&'e Expr<'a>>> {
    let Expr::Op { op, .. } = expr else { return None };
    let operation = mnemonic(op).filter(|_| matches!(*op, "AND" | "&" | "OR" | "XOR"))?;
    let mut found = Vec::new();
    collect(expr, operation, &mut found);
    (found.len() > 2).then_some(found)
}

fn collect<'e, 'a>(expr: &'e Expr<'a>, operation: &str, found: &mut Vec<&'e Expr<'a>>) {
    match joined(expr, operation) {
        Some(children) => children.iter().for_each(|child| collect(child, operation, found)),
        None => found.push(expr),
    }
}

/// The two sides, if the expression is this operation, in parentheses or not.
fn joined<'e, 'a>(expr: &'e Expr<'a>, operation: &str) -> Option<&'e [Expr<'a>]> {
    match expr {
        Expr::Paren(_, _, inner) => joined(inner, operation),
        Expr::Op { op, children, .. } if children.len() == 2 && mnemonic(op) == Some(operation) => Some(children),
        _ => None,
    }
}

enum Term {
    /// Not calculated yet, or a leaf whose index has not been.
    Waiting,
    Leaf(Calculated),
    Value(Output),
    Used(Value, &'static str, Option<usize>, Option<LeafRead>),
}

/// Where a leaf is read, and how many calls were bound up to there.
#[derive(Clone, Copy)]
struct LeafRead {
    position: usize,
    calls: usize,
}

/// What the source tree is built from once every term is bound.
struct Chain<'s> {
    terms: std::vec::IntoIter<Term>,
    operation: &'s str,
    position: usize,
    types: &'s [String],
    /// Source range of the operator whose sides are being written.
    range: (usize, usize),
}

impl Arithmetic {
    pub(super) fn bind_chain(
        &mut self,
        expr: &Expr<'_>,
        sources: &[&Expr<'_>],
        entries: &mut Entries,
        bindings: &mut Bindings<'_>,
        result_kind: &str,
    ) -> Result<Output> {
        let Expr::Op { start, op, .. } = expr else {
            return Err("expected ST operator".into());
        };
        let expected = mnemonic(op).ok_or("expected ST operator")?;
        let mut terms = Vec::new();
        for source in sources {
            terms.push(match source.leaf() {
                Some(span) if super::path::indexes(span.raw).is_empty() => Term::Leaf(Calculated::default()),
                _ => Term::Waiting,
            });
        }
        // Results of the operations of this chain that no other one has used.
        let mut partial: Vec<(String, usize)> = Vec::new();
        for left in (0..sources.len() - 1).rev() {
            let (position, operands, operand_types) = loop {
                if let Some(MilEntry::Instruction { operation, operands, operand_types, .. }) = entries.peek() {
                    if operation == expected
                        && operands.len() == 3
                        && operand_types.len() == 3
                        && self.both(operands, &operand_types[0], sources, &terms, &partial, bindings)
                    {
                        let Some(MilEntry::Instruction { position, kind, logic_type, condition, operands, operand_types, .. }) =
                            entries.next()
                        else {
                            unreachable!()
                        };
                        if kind != "cl"
                            || condition != "a"
                            || !logic_type.is_empty()
                            || !matches!(operand_types[0].as_str(), "Abl" | "A16u" | "A32u")
                            || operand_types.iter().any(|ty| *ty != operand_types[0])
                        {
                            return Err(format!("ST位置{start}の {op} とMIL {expected} が不一致"));
                        }
                        break (position, operands, operand_types);
                    }
                }
                let next = entries.peek().and_then(|entry| {
                    (0..sources.len()).find(|&i| {
                        matches!(terms[i], Term::Waiting) && starts_with(sources[i], entry, bindings)
                    })
                });
                let Some(i) = next.or_else(|| {
                    // A leaf that needs nothing calculated, such as a[i], is read where it is used.
                    (0..sources.len()).find(|&i| matches!(terms[i], Term::Waiting) && sources[i].leaf().is_some())
                }) else {
                    let found = match entries.peek() {
                        Some(MilEntry::Instruction { operation, .. }) => operation.as_str(),
                        _ => "",
                    };
                    return Err(format!("ST位置{start}の {op} とMIL {found} が不一致"));
                };
                terms[i] = match sources[i].leaf() {
                    Some(span) => Term::Leaf(self.calculated_indexes(span, entries, bindings)?),
                    None => Term::Value(self.bind(sources[i], entries, bindings, "temporary")?),
                };
            };
            let ty = &operand_types[0];
            for operand in &operands[..2] {
                let found = self
                    .find(operand, ty, sources, &terms, &partial, bindings, None)
                    .ok_or_else(|| format!("ST位置{start}の一時変数が生成元と不一致"))?;
                let Found::Term(i) = found else {
                    partial.retain(|(name, _)| name != operand);
                    continue;
                };
                terms[i] = match std::mem::replace(&mut terms[i], Term::Waiting) {
                    Term::Leaf(calculated) => {
                        self.still_hold(&calculated)?;
                        let leaf = sources[i].leaf().ok_or("expected ST operand")?;
                        let (value, kind) = leaf.source(operand, ty, bindings)?;
                        let read = LeafRead { position, calls: self.calls.len() };
                        Term::Used(sources[i].wrap_leaf(value), kind, None, Some(read))
                    }
                    Term::Value(value) => Term::Used(value.node, "temporary", value.call, None),
                    _ => return Err("ST operand is used twice".into()),
                };
            }
            let result = operands[2].clone();
            if left > 0 || result_kind == "temporary" {
                let declared = super::expression::declared_type(ty);
                if !self.holds(&result, declared) {
                    return Err("ST temporary destination type mismatch".into());
                }
                self.wrote(&result, position);
            }
            if left > 0 {
                partial.push((result, position));
                continue;
            }
            let mut chain = Chain {
                terms: terms.into_iter(),
                operation: expected,
                position,
                types: &operand_types,
                range: expr.range(),
            };
            let (node, ..) = self.written(expr, &mut chain, result_kind)?;
            let code = ty.clone();
            return Ok(Output {
                node,
                call: None,
                operand: result,
                code,
                position,
                operation: expected.into(),
                types: operand_types,
            });
        }
        Err("expected ST operator".into())
    }

    /// Whether the two operands read two different values. The same name is two values only where the
    /// source has it twice, as in `a XOR a XOR b`.
    fn both(
        &self,
        operands: &[String],
        ty: &str,
        sources: &[&Expr<'_>],
        terms: &[Term],
        partial: &[(String, usize)],
        bindings: &mut Bindings<'_>,
    ) -> bool {
        let left = match self.find(&operands[0], ty, sources, terms, partial, bindings, None) {
            Some(Found::Term(i)) => Some(i),
            Some(Found::Partial) if operands[0] != operands[1] => None,
            _ => return false,
        };
        self.find(&operands[1], ty, sources, terms, partial, bindings, left).is_some()
    }

    /// The unused result or term that the saved operand reads, other than the term `except`.
    #[allow(clippy::too_many_arguments)]
    fn find(
        &self,
        operand: &str,
        ty: &str,
        sources: &[&Expr<'_>],
        terms: &[Term],
        partial: &[(String, usize)],
        bindings: &mut Bindings<'_>,
        except: Option<usize>,
    ) -> Option<Found> {
        if partial.iter().any(|(name, position)| name == operand && self.written_at(name, *position)) {
            return Some(Found::Partial);
        }
        let folded = bindings.folded.len();
        let found = terms.iter().zip(sources).enumerate().position(|(i, (term, source))| match term {
            _ if except == Some(i) => false,
            Term::Value(value) => {
                value.operand == operand
                    && (value.code == ty || value.code == super::expression::declared_type(ty))
                    && self.written_at(operand, value.position)
            }
            Term::Leaf(_) => source.leaf().is_some_and(|leaf| leaf.source(operand, ty, bindings).is_ok()),
            _ => false,
        });
        bindings.folded.truncate(folded);
        found.map(Found::Term)
    }

    /// The tree as it is written. Every operator in it is done when the last saved one is.
    fn written(&mut self, expr: &Expr<'_>, chain: &mut Chain<'_>, result: &str) -> Result<(Value, &'static str, usize)> {
        if joined(expr, chain.operation).is_none() {
            let Some(Term::Used(node, kind, call, read)) = chain.terms.next() else {
                return Err("ST operand is not used".into());
            };
            if let Some(call) = call {
                let (start, end) = chain.range;
                self.calls[call]["result_uses"] = json!([[chain.position, chain.operation, start, end]]);
            }
            // A call bound after the leaf was read may change it.
            let read = read.filter(|read| read.calls < self.calls.len()).map_or(0, |read| read.position);
            return Ok((node, kind, read));
        }
        match expr {
            Expr::Paren(start, end, inner) => {
                let (node, kind, read) = self.written(inner, chain, result)?;
                Ok((super::node("paren", *start, *end, "", vec![node]), kind, read))
            }
            Expr::Op { start, end, op, children } => {
                let (mut nodes, mut kinds, mut reads) = (Vec::new(), Vec::new(), Vec::new());
                for child in children {
                    chain.range = (*start, *end);
                    let (node, kind, read) = self.written(child, chain, "temporary")?;
                    nodes.push(node);
                    kinds.push(kind);
                    reads.push(read);
                }
                let mut operator = json!({"start":start,"end":end,"operator":op,"arity":2,"status":"bound","position":chain.position,"operation":chain.operation,"operand_kinds":kinds,"result":result,"operand_types":chain.types,"reason":""});
                if reads.iter().any(|read| *read > 0) {
                    operator["read_positions"] = json!(reads);
                }
                self.operators.push(operator);
                Ok((super::node("binary", *start, *end, op, nodes), "temporary", 0))
            }
            _ => Err("expected ST operator".into()),
        }
    }
}

enum Found {
    Partial,
    Term(usize),
}
