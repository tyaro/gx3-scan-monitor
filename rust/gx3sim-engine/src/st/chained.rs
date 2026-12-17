//! References that chain members and indexes (`STORE[i].ARR[j].3`), and BMOV/FMOV on arrays.
use super::frame::{Address, StMemory};
use super::{Compiler, Result};
use crate::memory::{Arg, Memory, Scalar};
use crate::st_expression::Expression;
use gx3sim_ir::st::{StCallBinding, StNode};

const PLACEHOLDER: &str = "c{s=K_1:v=0:t=0:si=s}";

/// A saved operand whose indexes are evaluated at each access.
pub(crate) struct Chained {
    /// The operand text around the indexes: one more part than `indexes`.
    parts: Vec<String>,
    indexes: Vec<(Expression, i64, i64)>,
    code: String,
}

impl Chained {
    /// The cell `offset` elements after the one the last index names.
    pub(super) fn element(&self, memory: &mut Memory, offset: i64) -> Result<Arg> {
        self.element_with(memory, offset, &[])
    }

    /// The values of the indexes that have an operation of their own.
    pub(super) fn calculated(&self, memory: &mut Memory) -> Result<Vec<Option<i64>>> {
        self.indexes
            .iter()
            .map(|(index, ..)| calculated_index(index, memory))
            .collect()
    }

    /// `element` with the index values `calculated` gave earlier.
    pub(super) fn element_with(
        &self,
        memory: &mut Memory,
        offset: i64,
        calculated: &[Option<i64>],
    ) -> Result<Arg> {
        let mut key = self.parts[0].clone();
        for (i, (index, first, count)) in self.indexes.iter().enumerate() {
            let mut value = match calculated.get(i) {
                Some(Some(value)) => *value,
                _ => index.read(memory)?.integer()?,
            };
            if i + 1 == self.indexes.len() {
                value += offset;
            }
            if !value
                .checked_sub(*first)
                .is_some_and(|offset| (0..*count).contains(&offset))
            {
                return Err(format!("index_out_of_range: {key}[{value}]"));
            }
            key.push_str(&format!("c{{s=K_1:v={value}:t={value}:si=s}}"));
            key.push_str(&self.parts[i + 1]);
        }
        Arg::parse(&key, &self.code, false)
    }

    /// Whether the reference ends at an array element, so that the next one follows it.
    fn ends_at_element(&self) -> bool {
        self.parts.last().is_some_and(|tail| tail == "]}")
    }
}

/// The value of an index that has an operation of its own; None for a constant or a label, which
/// the saved MIL reads together with the element.
pub(super) fn calculated_index(index: &Expression, memory: &mut Memory) -> Result<Option<i64>> {
    match index {
        Expression::Literal(_) | Expression::Address(_) => Ok(None),
        index => Ok(Some(index.read(memory)?.integer()?)),
    }
}

/// The index nodes of a chained reference, left to right. None for a plain `array[index]`,
/// a name, or members without an index.
pub(crate) fn index_nodes(node: &StNode) -> Option<Vec<&StNode>> {
    let mut indexes = Vec::new();
    let (mut base, mut members) = (node, 0);
    loop {
        match (base.kind.as_str(), base.children.as_slice()) {
            ("member", [child]) => {
                members += 1;
                base = child;
            }
            ("index", [child, index]) => {
                indexes.push(index);
                base = child;
            }
            ("name", []) => break,
            _ => return None,
        }
    }
    indexes.reverse();
    (members > 0 && !indexes.is_empty()).then_some(indexes)
}

/// Whether an index of the reference needs an operation of its own, as in `LIST[Base + 1]`.
pub(super) fn has_calculated_index(node: &StNode) -> bool {
    match (node.kind.as_str(), node.children.as_slice()) {
        ("member", [base]) => has_calculated_index(base),
        ("index", [base, index]) => {
            !matches!(index.kind.as_str(), "number" | "name") || has_calculated_index(base)
        }
        _ => false,
    }
}

impl Compiler<'_> {
    pub(crate) fn chained_address(
        &self,
        node: &StNode,
        code: &str,
        indexes: Vec<Expression>,
    ) -> Result<Address> {
        let (raw, kind) = self.name_binding(node)?;
        if kind != "member" || !self.call_stack.is_empty() {
            return Err(format!("unsupported ST reference {raw}"));
        }
        // Fix the indexes before binding an instance, which only renames labels outside them.
        let mut template = String::new();
        let mut bounds = Vec::new();
        let mut rest = raw;
        while let Some((before, after)) = rest.split_once(":i=[") {
            let (_, after) = after.split_once(']').ok_or("invalid ST array operand")?;
            let id = before
                .rsplit_once("l{id=")
                .map(|(_, id)| id.trim_end_matches('}'))
                .ok_or("invalid ST array operand")?;
            let Some((_, dims)) = self.labels.declarations.get(id) else {
                return Err(format!("array_shape_unmodelled: {id}"));
            };
            let [bound] = dims.as_slice() else {
                return Err(format!("array_shape_unmodelled: {id}"));
            };
            bounds.push(*bound);
            template.push_str(before);
            template.push_str(":i=[");
            template.push_str(PLACEHOLDER);
            template.push(']');
            rest = after;
        }
        template.push_str(rest);
        let bound = self.bound_label(&template)?;
        let parts: Vec<_> = bound.split(PLACEHOLDER).map(str::to_owned).collect();
        if bounds.len() != indexes.len() || parts.len() != indexes.len() + 1 {
            return Err(format!("ST index count differs from {raw}"));
        }
        let chained = Chained {
            parts,
            indexes: indexes
                .into_iter()
                .zip(bounds)
                .map(|(index, (first, count))| (index, first, count))
                .collect(),
            code: code.into(),
        };
        if chained
            .indexes
            .iter()
            .all(|(index, ..)| matches!(index, Expression::Literal(_)))
        {
            // Refuse an index or a type that can never be read before the trial starts.
            chained.element(&mut Memory::default(), 0)?;
        }
        Ok(Address::Chained(Box::new(chained)))
    }

    /// The type of a label used as an index: DINT, or INT.
    pub(super) fn index_code(&self, index: &StNode) -> Result<&'static str> {
        let (label, _) = self.name_binding(index)?;
        Ok(match self.labels.declarations.get(label) {
            Some((Some(5), _)) => "A32s",
            _ => "A16s",
        })
    }

    /// An index whose value needs no operation of its own.
    pub(crate) fn plain_index(&self, index: &StNode) -> Result<Option<Expression>> {
        Ok(match index.kind.as_str() {
            "number" if index.children.is_empty() => {
                let value = index
                    .value
                    .parse::<i32>()
                    .map_err(|_| "invalid ST array index")?;
                Some(Expression::Literal(Scalar::Int(i64::from(value))))
            }
            "name" => Some(Expression::Address(
                self.address(index, self.index_code(index)?, false, None)?.0,
            )),
            _ => None,
        })
    }
}

/// One side of a block transfer.
enum Block {
    /// A device, a label, or an array element with a constant index.
    Fixed(Arg),
    /// An array element whose index is evaluated when the transfer starts.
    Elements(Address),
}

impl Block {
    fn words(&self, memory: &mut Memory, count: u16) -> Result<Vec<Arg>> {
        match self {
            Self::Fixed(block) => {
                let block = block.resolve_word_block(memory, count)?;
                block.check_member_count(u32::from(count))?;
                (0..u32::from(count)).map(|n| block.word_at(n)).collect()
            }
            Self::Elements(address) => (0..i64::from(count))
                .map(|n| address.element(memory, n))
                .collect(),
        }
    }
}

enum Source {
    Block(Block),
    Fill(Expression),
}

/// BMOV and FMOV written as statements.
pub(super) struct BlockTransfer {
    enable: Expression,
    source: Source,
    count: Expression,
    target: Block,
}

impl BlockTransfer {
    pub(super) fn run(&self, caller: &mut impl StMemory) -> Result<()> {
        let memory = caller.shared_memory()?;
        if !self.enable.read(memory)?.bit()? {
            return Ok(());
        }
        let count =
            u16::try_from(self.count.read(memory)?.integer()?).map_err(|_| "invalid word count")?;
        if let (Source::Block(Block::Fixed(source)), Block::Fixed(target)) =
            (&self.source, &self.target)
        {
            if memory.try_physical_word_block(source, target, count, false)? {
                return Ok(());
            }
        }
        let targets = self.target.words(memory, count)?;
        // Read every source word first: the two ranges may overlap.
        let values = match &self.source {
            Source::Fill(value) => vec![value.read(memory)?; targets.len()],
            Source::Block(block) => block
                .words(memory, count)?
                .iter()
                .map(|word| memory.read(word))
                .collect::<Result<_>>()?,
        };
        for (target, value) in targets.iter().zip(values) {
            memory.write(target, value)?;
        }
        Ok(())
    }
}

impl Compiler<'_> {
    pub(super) fn block_transfer(
        &mut self,
        call: &StNode,
        binding: &StCallBinding,
    ) -> Result<BlockTransfer> {
        let [callee, syntax @ ..] = call.children.as_slice() else {
            return Err("invalid ST block transfer".into());
        };
        let ([enable, source, count, target], [en, s, n, d]) =
            (syntax, binding.arguments.as_slice())
        else {
            return Err("invalid ST block transfer arguments".into());
        };
        if call.kind != "call"
            || callee.kind != "name"
            || !callee.value.eq_ignore_ascii_case(&binding.callee)
            || binding.status != "bound"
            || binding.callee_origin != "external"
            || !binding.result_reads.is_empty()
            || !binding.eno_reads.is_empty()
            || ![
                (enable, en, -2, "input", "Abl"),
                (source, s, 1, "input", "A16"),
                (count, n, 2, "input", "A16"),
                (target, d, 3, "output", "A16"),
            ]
            .into_iter()
            .all(|(syntax, actual, row, direction, code)| {
                syntax.kind == "argument"
                    && syntax.children.len() == 1
                    && (actual.start, actual.end) == (syntax.start, syntax.end)
                    && actual.formal_row == row
                    && actual.direction == direction
                    && actual.move_types.as_slice() == [code, code]
            })
        {
            return Err("ST block transfer binding differs".into());
        }
        let enable = self.call_input(&enable.children[0], "Abl", en)?;
        let source = if binding.callee.eq_ignore_ascii_case("FMOV") {
            Source::Fill(self.call_input(&source.children[0], "A16", s)?)
        } else {
            Source::Block(self.block_operand(&source.children[0], &s.actual_operand, false)?)
        };
        let count = self.call_input(&count.children[0], "A16", n)?;
        let target = self.block_operand(&target.children[0], &d.actual_operand, true)?;
        Ok(BlockTransfer {
            enable,
            source,
            count,
            target,
        })
    }

    fn block_operand(&mut self, node: &StNode, saved: &str, target: bool) -> Result<Block> {
        if !self.call_stack.is_empty() {
            return Err("ST block transfer in a function is unsupported".into());
        }
        let fixed = match (node.kind.as_str(), node.children.as_slice()) {
            ("name", []) => {
                let (raw, _) = self.name_binding(node)?;
                if raw != saved {
                    return Err("ST block operand differs".into());
                }
                Some(self.bound_label(raw)?)
            }
            ("index", [base, index]) if base.kind == "name" && index.kind == "number" => {
                self.address(node, "A16", target, Some(saved))?;
                let index = index.value.parse().map_err(|_| "invalid ST array index")?;
                let label = self.bound_label(self.name_binding(base)?.0)?;
                Some(crate::memory::element_key(&label, index))
            }
            _ => None,
        };
        if let Some(raw) = fixed {
            return Ok(Block::Fixed(Arg::word_block(
                &raw,
                "A16",
                target,
                self.labels,
            )?));
        }
        let address = self.reference(node, "A16", target)?;
        match &address {
            Address::Indexed { .. } => {}
            Address::Chained(chained) if chained.ends_at_element() => {}
            _ => return Err(format!("unsupported ST block operand {saved}")),
        }
        Ok(Block::Elements(address))
    }
}
