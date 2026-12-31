//! Moves of whole arrays and structures: `Copy := STORE[i];`, and the arguments of a function.
use super::chained::{all_index_nodes, named};
use super::frame::{Address, StMemory};
use super::{Compiler, Result};
use crate::memory::Arg;
use crate::st_expression::Expression;
use gx3sim_ir::fbd::Aggregates;
use gx3sim_ir::st::StNode;

/// The saved types of a structure (or an array of them), a word array and a bit array.
pub(crate) fn is_whole(code: &str) -> bool {
    matches!(code, "Ast" | "Awa" | "Aba")
}

/// One scalar of the array or structure: the operand text before and after that of the whole.
struct Leaf {
    before: String,
    after: String,
    code: &'static str,
    /// The same for the elements of one array, which are copied at once.
    block: usize,
}

enum Side {
    Fixed(Vec<Arg>),
    /// An element whose indexes are evaluated at each move.
    Element(Address),
}

pub(crate) struct WholeMove {
    source: Side,
    target: Side,
    leaves: Vec<Leaf>,
}

/// The scalars of a structure given to an FB, to compare with its other arguments.
pub(super) struct WholeCells {
    side: Side,
    leaves: Vec<Leaf>,
}

impl WholeCells {
    pub(super) fn cells(&self, memory: &mut impl StMemory) -> Result<Vec<Arg>> {
        Ok(self.side.cells(&self.leaves, memory)?.into_owned())
    }

    #[cfg(test)]
    pub(super) fn fixed(cells: Vec<Arg>) -> Self {
        Self { side: Side::Fixed(cells), leaves: vec![] }
    }
}

impl WholeMove {
    pub(super) fn run(&self, memory: &mut impl StMemory) -> Result<()> {
        let source = self.source.cells(&self.leaves, memory)?;
        let target = self.target.cells(&self.leaves, memory)?;
        let mut first = 0;
        // Member by member: one can lie on the device of a later one.
        for block in self.leaves.chunk_by(|one, next| one.block == next.block) {
            let cells = first..first + block.len();
            first = cells.end;
            let values = source[cells.clone()].iter().map(|cell| memory.load_cell(cell)).collect::<Result<Vec<_>>>()?;
            target[cells].iter().zip(values).try_for_each(|(cell, value)| memory.store_cell(cell, value))?;
        }
        Ok(())
    }

    /// Copy an argument of the caller to the input of a function.
    pub(super) fn pass(&self, caller: &mut impl StMemory, function: &mut impl StMemory) -> Result<()> {
        let source = self.source.cells(&self.leaves, caller)?;
        let target = self.target.cells(&self.leaves, function)?;
        source.iter().zip(target.iter()).try_for_each(|(from, to)| function.store_cell(to, caller.load_cell(from)?))
    }
}

impl Side {
    fn cells(&self, leaves: &[Leaf], memory: &mut impl StMemory) -> Result<std::borrow::Cow<'_, [Arg]>> {
        Ok(match self {
            Self::Fixed(cells) => cells.into(),
            Self::Element(address) => {
                let element = address.cell(memory)?;
                let name = element.label_name().ok_or("ST structure element is not a label")?;
                let cells = leaves.iter().map(|leaf| leaf.of(name)).collect::<Result<Vec<_>>>()?;
                cells.into()
            }
        })
    }
}

impl Leaf {
    fn of(&self, whole: &str) -> Result<Arg> {
        Arg::parse(&format!("{}{whole}{}", self.before, self.after), self.code, false)
    }
}

/// List the scalars of the declaration `key`, or of one of its elements when it is `indexed`.
fn leaves(
    key: &str,
    indexed: bool,
    block: Option<usize>,
    before: String,
    after: String,
    shapes: &Aggregates,
    depth: usize,
    found: &mut Vec<Leaf>,
) -> Result<()> {
    let unknown = || format!("aggregate_shape_unresolved: {key}");
    let (kind, dims, table) = shapes.declarations.get(key).ok_or_else(unknown)?;
    if !indexed && !dims.is_empty() {
        let [(first, count)] = dims.as_slice() else {
            return Err(format!("aggregate_shape_unresolved: {key} has several indexes"));
        };
        let block = (*kind != Some(99)).then_some(found.len());
        for index in *first..first.saturating_add(*count) {
            let before = format!("A{{a={before}");
            let after = format!("{after}:i=[c{{s=K_1:v={index}:t={index}:si=s}}]}}");
            leaves(key, true, block, before, after, shapes, depth, found)?;
        }
        return Ok(());
    }
    let code = match kind {
        Some(1) => "Abl",
        Some(2 | 4) => "A16",
        Some(3 | 5) => "A32",
        Some(6) => "Ar32",
        Some(7) => "Ar64",
        Some(99) => {
            let table = table.as_deref().ok_or_else(unknown)?;
            // A structure cannot contain itself. The limit is for a damaged file.
            if depth == 0 {
                return Err(unknown());
            }
            for member in shapes.structures.get(table).ok_or_else(unknown)? {
                let member = format!("_lid/{table}/{member}");
                let (before, after) = (format!("I{{b={before}"), format!("{after}:m=pl{{id={member}}}}}"));
                leaves(&member, false, None, before, after, shapes, depth - 1, found)?;
            }
            return Ok(());
        }
        _ => return Err(format!("aggregate_member_type_unmodelled: {key}")),
    };
    let block = block.unwrap_or(found.len());
    found.push(Leaf { before, after, code, block });
    Ok(())
}

/// The label an operand starts from: `STORE` of `STORE[1].SPOT`.
pub(super) fn root(raw: &str) -> &str {
    raw.split_once("l{id=")
        .and_then(|(_, rest)| rest.split_once('}'))
        .map_or(raw, |(label, _)| label)
}

impl<'a> Compiler<'a> {
    fn aggregates(&self) -> Result<&'a Aggregates> {
        self.functions
            .section
            .and_then(|section| section.aggregates.as_ref())
            .ok_or_else(|| "aggregate_shape_unresolved".into())
    }

    /// The array or structure a saved operand names: its declaration, and whether it is an element.
    fn whole_shape<'s>(&self, raw: &'s str) -> (&'s str, bool) {
        (named(raw), raw.starts_with("A{"))
    }

    fn whole_side(&self, raw: &str, address: Option<Address>, leaves: &[Leaf]) -> Result<Side> {
        if let Some(address) = address {
            return Ok(Side::Element(address));
        }
        let whole = if raw.starts_with("_lid/") { format!("l{{id={raw}}}") } else { raw.to_owned() };
        leaves
            .iter()
            .map(|leaf| {
                let operand = self.bound_label(&format!("{}{whole}{}", leaf.before, leaf.after))?;
                Arg::parse(&operand, leaf.code, false)
            })
            .collect::<Result<_>>()
            .map(Side::Fixed)
    }

    /// The saved operand a node names and, with an index in it, the address of the element.
    fn whole_operand(&mut self, node: &StNode) -> Result<(&'a str, Option<Address>)> {
        let (raw, kind) = self.name_binding(node)?;
        if kind == "device" {
            return Err(format!("unsupported ST array or structure {raw}"));
        }
        let indexes = all_index_nodes(node).ok_or("unsupported ST array or structure")?;
        if indexes.is_empty() {
            return Ok((raw, None));
        }
        let mut operators = std::mem::take(&mut self.operators);
        let mut calls = std::mem::take(&mut self.calls);
        let indexes = Expression::indexes(indexes, &mut operators, &mut calls, self);
        self.operators = operators;
        self.calls = calls;
        // The code only has to be one a label can have. The scalars have their own.
        Ok((raw, Some(self.chained_address(node, "A16", indexes?)?)))
    }

    /// The scalars both operands have, after checking that their declarations agree.
    fn whole_leaves(&self, code: &str, from: &str, to: &str) -> Result<Vec<Leaf>> {
        let shapes = self.aggregates()?;
        let shape = |raw: &str| {
            let (key, indexed) = self.whole_shape(raw);
            let (kind, dims, table) = shapes.declarations.get(key)
                .ok_or_else(|| format!("aggregate_shape_unresolved: {key}"))?;
            Ok::<_, String>((*kind, if indexed { &[][..] } else { dims.as_slice() }, table))
        };
        let (source, target) = (shape(from)?, shape(to)?);
        let saved_as = match source.0 {
            Some(99) => "Ast",
            _ if source.1.is_empty() => "",
            Some(1) => "Aba",
            _ => "Awa",
        };
        if source != target || code != saved_as {
            return Err(format!("aggregate_shape_mismatch: {from} {to} as {code}"));
        }
        let (key, indexed) = self.whole_shape(to);
        let mut found = Vec::new();
        leaves(key, indexed, None, String::new(), String::new(), shapes, 16, &mut found)?;
        for leaf in &found {
            // Refuse a type or a nesting that memory has no cell for before the trial starts.
            leaf.of("l{id=_lid/1/1}")?;
        }
        Ok(found)
    }

    fn whole_move(
        &self,
        code: &str,
        (from, from_address): (&str, Option<Address>),
        (to, to_address): (&str, Option<Address>),
    ) -> Result<WholeMove> {
        let found = self.whole_leaves(code, from, to)?;
        Ok(WholeMove {
            source: self.whole_side(from, from_address, &found)?,
            target: self.whole_side(to, to_address, &found)?,
            leaves: found,
        })
    }

    /// The moves into and out of a structure port of an FB, and the cells of the argument. `callee` names the port as its body does.
    pub(super) fn whole_port(
        &mut self,
        callee: &Compiler<'_>,
        node: &StNode,
        port: &gx3sim_ir::st::StArgumentBinding,
        table: &str,
    ) -> Result<(WholeMove, WholeMove, WholeCells)> {
        let formal = format!("_lid/{table}/{}", port.formal_row);
        let (actual, address) = self.whole_operand(node)?;
        let (_, again) = self.whole_operand(node)?;
        let (_, compared) = self.whole_operand(node)?;
        if actual != port.actual_operand {
            return Err("ST FB structure binding differs".into());
        }
        let inward = self.whole_leaves("Ast", actual, &formal)?;
        let outward = self.whole_leaves("Ast", &formal, actual)?;
        let cells = self.whole_leaves("Ast", &formal, actual)?;
        Ok((
            WholeMove {
                source: self.whole_side(actual, address, &inward)?,
                target: callee.whole_side(&formal, None, &inward)?,
                leaves: inward,
            },
            WholeMove {
                source: callee.whole_side(&formal, None, &outward)?,
                target: self.whole_side(actual, again, &outward)?,
                leaves: outward,
            },
            WholeCells {
                side: self.whole_side(actual, compared, &cells)?,
                leaves: cells,
            },
        ))
    }

    /// The operand of a structure for the body of a macro type FB. An array of them has one only where `arrays` says
    /// so, and only without an index: `STORE[1].SPOTS` has not been compared with GX Works3.
    /// The indexes are constant. An element goes by its own key, which differs from the saved text.
    pub(super) fn structure_key(&mut self, node: &StNode, arrays: bool) -> Result<Option<String>> {
        let (raw, address) = self.whole_operand(node)?;
        let (key, indexed) = self.whole_shape(raw);
        let array = !indexed && self.aggregates()?.declarations.get(key).is_none_or(|(_, dims, _)| !dims.is_empty());
        if array && (!arrays || address.is_some()) {
            return Ok(None);
        }
        let Some(address) = address else {
            return self.bound_label(raw).map(Some);
        };
        let element = address.cell(&mut crate::memory::Memory::default())?;
        let name = element.label_name().ok_or("ST structure element is not a label")?;
        Ok(Some(name.to_owned()))
    }

    pub(super) fn whole_assignment(&mut self, target: &StNode, source: &StNode, code: &str) -> Result<WholeMove> {
        let from = self.whole_operand(source)?;
        let to = self.whole_operand(target)?;
        self.whole_move(code, from, to)
    }

    /// An array or a structure given to a function, whose input is the label `formal`.
    pub(crate) fn whole_argument(
        &self,
        input: &StNode,
        saved: &str,
        formal: &str,
        code: &str,
        address: Option<Address>,
    ) -> Result<WholeMove> {
        let (raw, kind) = self.name_binding(input)?;
        if raw != saved || kind == "device" || raw.contains(":m=l{id=") {
            return Err(format!("unsupported ST array or structure {saved}"));
        }
        self.whole_move(code, (raw, address), (formal, None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_structure_array_is_listed_down_to_the_elements_of_its_array_members() {
        let shapes = Aggregates {
            declarations: [
                ("_lid/1/1".into(), (Some(99), vec![(1, 2)], Some("4".into()))),
                ("_lid/4/1".into(), (Some(4), vec![], None)),
                ("_lid/4/2".into(), (Some(1), vec![(5, 4)], None)),
            ]
            .into(),
            structures: [("4".into(), vec![1, 2])].into(),
        };
        let mut found = Vec::new();
        leaves("_lid/1/1", false, None, String::new(), String::new(), &shapes, 16, &mut found).unwrap();
        // Two elements of ID and FLAG[5..8].
        assert_eq!(found.len(), 10);
        let blocks: Vec<_> = found.iter().map(|leaf| leaf.block).collect();
        assert_eq!(blocks, [0, 1, 1, 1, 1, 5, 6, 6, 6, 6]);
        let index = |n: i32| format!("c{{s=K_1:v={n}:t={n}:si=s}}");
        let cell = found[9].of("l{id=_lid/1/1}").unwrap();
        assert_eq!(found[9].code, "Abl");
        assert_eq!(
            cell.label_name(),
            Some(format!(
                "A{{a=I{{b=A{{a=l{{id=_lid/1/1}}:i=[{}]}}:m=pl{{id=_lid/4/2}}}}:i=[{}]}}",
                index(2), index(8)
            ).as_str())
        );
        let mut one = Vec::new();
        leaves("_lid/1/1", true, None, String::new(), String::new(), &shapes, 16, &mut one).unwrap();
        assert_eq!(one.len(), 5);
    }
}
