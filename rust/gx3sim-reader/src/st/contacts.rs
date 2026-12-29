//! Conditions that GX Works3 saves as contacts, as in a ladder: `NE a l`, `B b a`, `EQ c o`, `ORB`.
//!
//! An IF has them at both optimization levels, and level 2 saves an assignment to a bit this way too
//! (level 1 calculates it through temporaries). The contacts are loaded in an order of their own:
//! `NOT a AND b <> 0 AND c[i] <> b` is `NE c[i] b`, `NE b 0`, `B a` (samples/st-operation-order-level2.gx3).
//! They are therefore read as a tree of AND and OR and matched with the source term by term, each
//! contact used once. The source keeps the grouping it is written with.
use super::conditional::{Entries, Statements};
use super::expression::Expr;
use super::*;

pub(super) struct Contact {
    position: usize,
    operation: String,
    operands: Vec<String>,
    types: Vec<String>,
}

pub(super) enum Tree {
    Contact(Contact),
    /// Three or more contacts in series or in parallel are one list.
    Join(Logic, Vec<Tree>),
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Logic {
    And,
    Or,
}

impl Logic {
    fn of(op: &str) -> Option<Self> {
        match op {
            "AND" | "&" => Some(Self::And),
            "OR" => Some(Self::Or),
            _ => None,
        }
    }

    fn operation(self) -> &'static str {
        match self {
            Self::And => "AND_CONTACTS",
            Self::Or => "OR_CONTACTS",
        }
    }
}

impl Tree {
    fn join(logic: Logic, left: Self, right: Self) -> Self {
        let mut all = Vec::new();
        for side in [left, right] {
            match side {
                Self::Join(inner, children) if inner == logic => all.extend(children),
                side => all.push(side),
            }
        }
        Self::Join(logic, all)
    }

    /// Read the contacts up to the instruction they enable.
    fn read(entries: &mut Entries) -> Result<Self> {
        let mut stack = Vec::new();
        while matches!(entries.peek(), Some(MilEntry::Instruction { kind, operation, .. })
            if kind == "lct" || kind == "sct" && matches!(operation.as_str(), "ORB" | "ANB"))
        {
            let Some(MilEntry::Instruction { position, kind, operation, logic_type, condition, operands, operand_types: types }) =
                entries.next()
            else {
                unreachable!()
            };
            if condition != "a" {
                return Err(format!("unsupported ST contact condition {condition}"));
            }
            if kind == "sct" {
                let (Some(right), Some(left)) = (stack.pop(), stack.pop()) else {
                    return Err(format!("ST contact group {operation} has no two branches"));
                };
                if !logic_type.is_empty() || !operands.is_empty() {
                    return Err(format!("invalid ST contact group {operation}"));
                }
                stack.push(Self::join(if operation == "ORB" { Logic::Or } else { Logic::And }, left, right));
                continue;
            }
            let contact = Self::Contact(Contact { position, operation, operands, types });
            let logic = match logic_type.as_str() {
                "l" => {
                    stack.push(contact);
                    continue;
                }
                "a" => Logic::And,
                "o" => Logic::Or,
                _ => return Err(format!("unsupported ST contact logic {logic_type}")),
            };
            let left = stack.pop().ok_or("ST contact has nothing to join")?;
            stack.push(Self::join(logic, left, contact));
        }
        match (stack.pop(), stack.is_empty()) {
            (Some(tree), true) => Ok(tree),
            (None, _) => Err("missing ST contact".into()),
            _ => Err("ST contact groups are not joined".into()),
        }
    }
}

/// The two sides and the operator, if the expression is an AND or OR, in parentheses or not.
fn joined<'e, 'a>(expr: &'e Expr<'a>) -> Option<(Logic, &'e [Expr<'a>])> {
    match expr {
        Expr::Paren(_, _, inner) => joined(inner),
        Expr::Op { op, children, .. } if children.len() == 2 => Some((Logic::of(op)?, children)),
        _ => None,
    }
}

fn terms<'e, 'a>(expr: &'e Expr<'a>, logic: Logic, found: &mut Vec<&'e Expr<'a>>) {
    match joined(expr) {
        Some((inner, children)) if inner == logic => {
            children.iter().for_each(|child| terms(child, logic, found));
        }
        _ => found.push(expr),
    }
}

fn comparison(op: &str) -> Option<&'static str> {
    Some(match op {
        ">" => "GT",
        ">=" => "GE",
        "<" => "LT",
        "<=" => "LE",
        "=" => "EQ",
        "<>" => "NE",
        _ => return None,
    })
}

/// The operands of the term with the operation and the type its contact must have.
fn operands<'e, 'a>(expr: &'e Expr<'a>, contact: &Contact) -> Result<Vec<&'e Span<'a>>> {
    let differs = || format!("ST位置{}の条件とMIL {} が不一致", expr.range().0, contact.operation);
    if let Expr::Paren(_, _, inner) = expr {
        return operands(inner, contact);
    }
    let (expected, sources) = match expr {
        Expr::Leaf(span) => ("A", vec![span]),
        Expr::Op { op: "NOT", children, .. } => ("B", children.iter().filter_map(Expr::leaf).collect()),
        Expr::Op { op, children, .. } => {
            (comparison(op).ok_or_else(differs)?, children.iter().filter_map(Expr::leaf).collect())
        }
        _ => return Err(differs()),
    };
    let ty = contact.types.first().map(String::as_str).unwrap_or_default();
    let known = match expected {
        "A" | "B" => ty == "Abl" && contact.operands.len() == 1,
        "GT" | "GE" => matches!(ty, "Ar32" | "Ar64" | "A16s" | "A16u" | "A32s" | "A32u") && contact.operands.len() == 2,
        _ => matches!(ty, "Ar32" | "A16s" | "A16u" | "A32s" | "A32u") && contact.operands.len() == 2,
    };
    if contact.operation != expected
        || !known
        || sources.len() != contact.operands.len()
        || contact.types.len() != contact.operands.len()
        || contact.types.iter().any(|t| t != ty)
    {
        return Err(differs());
    }
    Ok(sources)
}

/// The contacts in the order of the source terms. Two contacts that fit the same term read the same
/// values, so the first free one is as good as any other.
fn arrange<'t>(expr: &Expr<'_>, tree: &'t Tree, bindings: &mut Bindings<'_>, found: &mut Vec<&'t Contact>) -> bool {
    match (joined(expr), tree) {
        (Some((logic, _)), Tree::Join(saved, branches)) if logic == *saved => {
            let mut sources = Vec::new();
            terms(expr, logic, &mut sources);
            let mut free: Vec<_> = branches.iter().collect();
            sources.len() == free.len()
                && sources.iter().all(|source| {
                    let before = found.len();
                    let place = free.iter().position(|branch| {
                        found.truncate(before);
                        arrange(source, branch, bindings, found)
                    });
                    place.map(|i| free.remove(i)).is_some()
                })
        }
        (None, Tree::Contact(contact)) => {
            let fits = operands(expr, contact).is_ok_and(|sources| {
                sources.iter().zip(&contact.operands).zip(&contact.types).all(|((source, operand), ty)| {
                    source.source(operand, ty, bindings).is_ok()
                })
            });
            if fits {
                found.push(contact);
            }
            fits
        }
        _ => false,
    }
}

impl Statements {
    /// Bind a condition to its contacts: the position of the last one, the source tree and its kind.
    pub(super) fn contacts(
        &mut self,
        expr: &Expr<'_>,
        entries: &mut Entries,
        bindings: &mut Bindings<'_>,
    ) -> Result<(usize, Value, &'static str)> {
        let tree = Tree::read(entries)?;
        let mut found = Vec::new();
        let opened = expr.opened();
        let mut expr = expr;
        // Trying a term must not record its folded literals or its place on the monitor.
        let folded = bindings.folded.len();
        let monitor = bindings.monitor.take();
        let mut arranged = arrange(expr, &tree, bindings, &mut found);
        if let Some(opened) = opened.as_ref().filter(|_| !arranged) {
            // `NOT (a AND b = 9)` is saved as `B a`, `NE b 9` in parallel.
            found.clear();
            arranged = arrange(opened, &tree, bindings, &mut found);
            expr = opened;
        }
        bindings.monitor = monitor;
        bindings.folded.truncate(folded);
        if !arranged {
            return Err(format!("ST位置{}の条件と接点の並びを照合できない", expr.range().0));
        }
        self.contact_terms(expr, &mut found.into_iter(), bindings)
    }

    /// The tree as it is written. An operator is done at the last of its contacts.
    fn contact_terms<'t>(
        &mut self,
        expr: &Expr<'_>,
        found: &mut impl Iterator<Item = &'t Contact>,
        bindings: &mut Bindings<'_>,
    ) -> Result<(usize, Value, &'static str)> {
        if let Expr::Paren(start, end, inner) = expr {
            let (position, value, kind) = self.contact_terms(inner, found, bindings)?;
            return Ok((position, node("paren", *start, *end, "", vec![value]), kind));
        }
        let (start, end) = expr.range();
        if let (Some((logic, children)), Expr::Op { op, .. }) = (joined(expr), expr) {
            let (mut position, mut values, mut kinds) = (0, Vec::new(), Vec::new());
            for child in children {
                let (at, value, kind) = self.contact_terms(child, found, bindings)?;
                position = position.max(at);
                values.push(value);
                kinds.push(kind);
            }
            self.contact_operator((start, end), op, position, logic.operation(), &kinds, &["Abl"; 3]);
            return Ok((position, node("binary", start, end, op, values), "condition"));
        }
        let contact = found.next().ok_or("missing ST contact")?;
        let position = contact.position;
        let (mut values, mut kinds) = (Vec::new(), Vec::new());
        for ((source, operand), ty) in operands(expr, contact)?.into_iter().zip(&contact.operands).zip(&contact.types) {
            let (value, kind) = source.source(operand, ty, bindings)?;
            values.push(value);
            kinds.push(kind);
        }
        let Expr::Op { op, children, .. } = expr else {
            let (Some(value), Some(kind)) = (values.pop(), kinds.pop()) else {
                return Err("missing ST contact operand".into());
            };
            return Ok((position, value, kind));
        };
        let values = children.iter().zip(values).map(|(child, value)| child.wrap_leaf(value)).collect();
        let mut types: Vec<_> = contact.types.iter().map(String::as_str).collect();
        types.push("Abl");
        let (shape, operation) = if *op == "NOT" { ("unary", "NOT_CONTACT") } else { ("binary", contact.operation.as_str()) };
        self.contact_operator((start, end), op, position, operation, &kinds, &types);
        Ok((position, node(shape, start, end, op, values), "condition"))
    }

    fn contact_operator(
        &mut self,
        (start, end): (usize, usize),
        op: &str,
        position: usize,
        operation: &str,
        kinds: &[&str],
        types: &[&str],
    ) {
        self.arithmetic.operators.push(json!({"start":start,"end":end,"operator":op,"arity":kinds.len(),"status":"bound","reason":"","position":position,"operation":operation,"operand_kinds":kinds,"result":"condition","operand_types":types}));
    }
}
