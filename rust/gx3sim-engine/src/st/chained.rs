//! References with several indexes (`STORE[i].ARR[j].3`, `GRID[i, j]`), and BMOV/FMOV on arrays.
use super::frame::{Address, StMemory};
use super::{Compiler, Result};
use crate::memory::{array_fields, Arg, Memory, Scalar};
use crate::st_expression::Expression;
use crate::units::fields as node_fields;
use gx3sim_ir::st::{StCallBinding, StNode};

/// Stands for an index of the reference while its labels are bound. No operand has it: an argument of a
/// macro type FB such as `STORE[0]` brings in indexes of its own.
const PLACEHOLDER: &str = "\0";

/// A saved operand whose indexes are evaluated at each access.
pub(crate) struct Chained {
    /// The operand text around the indexes: one more part than `indexes`.
    parts: Vec<String>,
    indexes: Vec<(Expression, i64, i64)>,
    /// How many of the indexes belong to the last array: more than one for `GRID[i, j]`.
    rank: usize,
    code: String,
}

impl Chained {
    /// The cell `offset` elements after the one the indexes of the last array name.
    pub(super) fn element(&self, memory: &mut impl StMemory, offset: i64) -> Result<Arg> {
        self.element_with(memory, offset, &[])
    }

    /// The values of the indexes that have an operation of their own.
    pub(super) fn calculated(&self, memory: &mut impl StMemory) -> Result<Vec<Held>> {
        self.indexes
            .iter()
            .map(|(index, ..)| calculated_index(index, memory))
            .collect()
    }

    /// `element` with the index values `calculated` gave earlier.
    pub(super) fn element_with(
        &self,
        memory: &mut impl StMemory,
        offset: i64,
        calculated: &[Held],
    ) -> Result<Arg> {
        let mut values = Vec::with_capacity(self.indexes.len());
        for (i, (index, ..)) in self.indexes.iter().enumerate() {
            values.push(calculated.get(i).unwrap_or(&Held::Plain).index(index, memory)?);
        }
        if offset != 0 {
            advance(&mut values, &self.indexes, self.rank, offset);
        }
        let mut key = self.parts[0].clone();
        for (i, (value, (_, first, count))) in values.into_iter().zip(&self.indexes).enumerate() {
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

/// Move to a later element of the last array. The last index moves fastest and carries into the
/// one before it, but the first is left to run out of its range.
fn advance(values: &mut [i64], indexes: &[(Expression, i64, i64)], rank: usize, offset: i64) {
    let mut carry = offset;
    let outermost = values.len() - rank;
    for i in (outermost..values.len()).rev() {
        let (_, first, count) = &indexes[i];
        let at = values[i] - first;
        if i == outermost || !(0..*count).contains(&at) {
            values[i] += carry;
            break;
        }
        values[i] = first + (at + carry) % count;
        carry = (at + carry) / count;
    }
}

/// What is known of an index before its element is used.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Held {
    /// A constant, a label or an element, which the saved MIL reads together with the element.
    Plain,
    /// The value of an index that has an operation of its own.
    Value(i64),
    /// An element used as an index, with an operation in its own indexes: `LIST[ORDER[Pos + 1]]`.
    Element(Vec<Held>),
}

impl Held {
    pub(super) fn index(&self, index: &Expression, memory: &mut impl StMemory) -> Result<i64> {
        match (self, index) {
            (Self::Value(value), _) => Ok(*value),
            (Self::Element(indexes), Expression::Address(address)) => {
                let element = address.element_with(memory, indexes)?;
                memory.load_cell(&element)?.scalar()?.integer()
            }
            _ => index.read(memory)?.integer(),
        }
    }
}

/// The part of an index that the saved MIL calculates before the element is used.
pub(super) fn calculated_index(index: &Expression, memory: &mut impl StMemory) -> Result<Held> {
    match index {
        Expression::Literal(_) => Ok(Held::Plain),
        Expression::Address(address) => {
            let indexes = address.calculated_indexes(memory)?;
            Ok(if indexes.iter().all(|index| *index == Held::Plain) {
                Held::Plain
            } else {
                Held::Element(indexes)
            })
        }
        index => Ok(Held::Value(index.read(memory)?.integer()?)),
    }
}

/// Whether an index is itself an element or a member, as in `LIST[ORDER[Pos]]`.
pub(crate) fn is_reference(index: &StNode) -> bool {
    matches!(index.kind.as_str(), "index" | "member")
}

/// The text up to the bracket that closes an index, and the text after it.
fn closing_bracket(text: &str) -> Option<(&str, &str)> {
    let mut depth = 0;
    let close = text.bytes().position(|byte| {
        match byte {
            b'[' => depth += 1,
            b']' => depth -= 1,
            _ => {}
        }
        depth < 0
    })?;
    Some((&text[..close], &text[close + 1..]))
}

/// How many indexes are saved between one pair of brackets.
fn saved_count(saved: &str) -> usize {
    let mut depth = 0;
    1 + saved
        .bytes()
        .filter(|byte| {
            match byte {
                b'{' => depth += 1,
                b'}' => depth -= 1,
                _ => {}
            }
            *byte == b':' && depth == 0
        })
        .count()
}

/// The label a saved reference takes its type from: the array, or the last member.
pub(super) fn named(saved: &str) -> &str {
    if let Some((base, _)) = array_fields(saved) {
        return named(base);
    }
    let name = node_fields(saved, "I").and_then(|fields| fields.get("m").copied()).unwrap_or(saved);
    let name = name.strip_prefix('p').unwrap_or(name);
    name.strip_prefix("l{id=").and_then(|name| name.strip_suffix('}')).unwrap_or(name)
}

/// The index nodes of a chained reference, `STORE[i].ID` or `GRID[i, j]`, left to right. None for a
/// plain `array[index]`, a name, or members without an index.
pub(crate) fn index_nodes(node: &StNode) -> Option<Vec<&StNode>> {
    written_indexes(node).and_then(|(indexes, chained)| (chained && !indexes.is_empty()).then_some(indexes))
}

/// The index nodes of any reference, left to right.
pub(crate) fn all_index_nodes(node: &StNode) -> Option<Vec<&StNode>> {
    written_indexes(node).map(|(indexes, _)| indexes)
}

/// The index nodes, and whether there are members or several indexes between a pair of brackets.
fn written_indexes(node: &StNode) -> Option<(Vec<&StNode>, bool)> {
    let mut indexes = Vec::new();
    let (mut base, mut chained) = (node, false);
    loop {
        match (base.kind.as_str(), base.children.as_slice()) {
            ("member", [child]) => {
                chained = true;
                base = child;
            }
            ("index", [child, written @ ..]) => {
                chained |= written.len() > 1;
                indexes.extend(written.iter().rev());
                base = child;
            }
            ("name", []) => break,
            _ => return None,
        }
    }
    indexes.reverse();
    Some((indexes, chained))
}

/// Whether an index of the reference needs an operation of its own, as in `LIST[Base + 1]`.
pub(super) fn has_calculated_index(node: &StNode) -> bool {
    match (node.kind.as_str(), node.children.as_slice()) {
        ("member", [base]) => has_calculated_index(base),
        ("index", [base, indexes @ ..]) => {
            let calculated = |index: &StNode| match index.kind.as_str() {
                "number" | "name" => false,
                _ if is_reference(index) => has_calculated_index(index),
                _ => true,
            };
            indexes.iter().any(calculated) || has_calculated_index(base)
        }
        _ => false,
    }
}

/// Whether the reference has an index that is itself an element or a member.
pub(super) fn has_element_index(node: &StNode) -> bool {
    match (node.kind.as_str(), node.children.as_slice()) {
        ("member", [base]) => has_element_index(base),
        ("index", [base, indexes @ ..]) => indexes.iter().any(is_reference) || has_element_index(base),
        _ => false,
    }
}

/// Whether an FB argument must name the same element all through the call: how GX Works3 treats a
/// change of its index has been compared for `LIST[No]` only. The others are `LIST[ORDER[Pos]]`, which
/// differs from the saved MIL then, and `GRID[Row, Col]`.
pub(super) fn must_stay(node: &StNode) -> bool {
    has_element_index(node)
        || match (node.kind.as_str(), node.children.as_slice()) {
            ("member", [base]) => must_stay(base),
            ("index", [base, indexes @ ..]) => {
                indexes.len() > 1 && indexes.iter().any(|index| index.kind == "name") || must_stay(base)
            }
            _ => false,
        }
}

/// Whether such an index has a calculated index of its own, as in `LIST[ORDER[Pos + 1]]`.
pub(super) fn has_calculated_element_index(node: &StNode) -> bool {
    match (node.kind.as_str(), node.children.as_slice()) {
        ("member", [base]) => has_calculated_element_index(base),
        ("index", [base, indexes @ ..]) => {
            indexes.iter().any(|index| is_reference(index) && has_calculated_index(index))
                || has_calculated_element_index(base)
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
        if kind != "member" {
            return Err(format!("unsupported ST reference {raw}"));
        }
        // Fix the indexes before binding an instance, which only renames labels outside them.
        let mut template = String::new();
        let mut bounds = Vec::new();
        let mut rank = 0;
        let mut rest = raw;
        while let Some((before, after)) = rest.split_once(":i=[") {
            let (saved, after) = closing_bracket(after).ok_or("invalid ST array operand")?;
            let id = before
                .rsplit_once("l{id=")
                .map(|(_, id)| id.trim_end_matches('}'))
                .ok_or("invalid ST array operand")?;
            let Some((_, dims)) = self.labels.declarations.get(id) else {
                return Err(format!("array_shape_unmodelled: {id}"));
            };
            rank = dims.len();
            if rank > 1 && self.in_function() {
                return Err(format!("unsupported ST multidimensional array in a function: {id}"));
            }
            if rank == 0 || saved_count(saved) != rank {
                return Err(format!("array_shape_unmodelled: {id}"));
            }
            bounds.extend(dims);
            template.push_str(before);
            template.push_str(":i=[");
            template.push_str(&vec![PLACEHOLDER; rank].join(":"));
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
            rank,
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

    /// The type of a label or an element used as an index: WORD, DINT, or INT.
    pub(crate) fn index_code(&self, index: &StNode) -> Result<&'static str> {
        let named_by = match (index.kind.as_str(), index.children.as_slice()) {
            // Only a chained element has a saved name of its own.
            ("index", [base, _]) if index_nodes(index).is_none() => base,
            _ => index,
        };
        let (label, _) = self.name_binding(named_by)?;
        Ok(match self.labels.declarations.get(named(label)) {
            Some((Some(2), _)) => "A16u",
            Some((Some(5), _)) => "A32s",
            _ => "A16s",
        })
    }

    /// Whether the saved operand names what this reference says. Of an index with an operation of its
    /// own only the temporary is known, which the reader has matched.
    pub(super) fn is_saved_as(&self, node: &StNode, saved: &str) -> Result<bool> {
        let [base, index] = node.children.as_slice() else {
            return Ok(self.name_binding(node)?.0 == saved);
        };
        if node.kind != "index" || index_nodes(node).is_some() {
            return Ok(self.name_binding(node)?.0 == saved);
        }
        let label = self.name_binding(base)?.0;
        let Some((array, saved_index)) = array_fields(saved) else {
            return Ok(false);
        };
        Ok(array == format!("l{{id={label}}}")
            && match index.kind.as_str() {
                "number" => {
                    let index = index.value.parse().map_err(|_| "invalid ST array index")?;
                    crate::memory::is_saved_element(saved, label, index)
                }
                "name" => match self.name_binding(index)? {
                    (device, "device") => crate::memory::is_saved_word(saved_index, device),
                    (label, _) => saved_index == format!("l{{id={label}}}"),
                },
                _ if is_reference(index) => self.is_saved_as(index, saved_index)?,
                _ => saved_index.starts_with("tl{"),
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
            "name" | "index" | "member" => Some(Expression::Address(
                self.address(index, self.index_code(index)?, false, None)?.0,
            )),
            _ => None,
        })
    }
}

/// One side of a block transfer.
pub(super) enum Block {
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
        let enabled = self.enable.read(memory)?.bit()?;
        // The compiled code calculates the inputs before the frame of the call, so also while EN is off.
        let fill = match &self.source {
            Source::Fill(value) => Some(value.read(memory)?),
            Source::Block(_) => None,
        };
        let count = self.count.read(memory)?.integer()?;
        if !enabled {
            return Ok(());
        }
        let count = u16::try_from(count).map_err(|_| "invalid word count")?;
        if let (Source::Block(Block::Fixed(source)), Block::Fixed(target)) =
            (&self.source, &self.target)
        {
            if memory.try_physical_word_block(source, target, count, false)? {
                return Ok(());
            }
        }
        let targets = self.target.words(memory, count)?;
        // Read every source word first: the two ranges may overlap.
        let values = match (&self.source, fill) {
            (Source::Fill(_), fill) => vec![fill.ok_or("missing ST fill value")?; targets.len()],
            (Source::Block(block), _) => block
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

    pub(super) fn block_operand(&mut self, node: &StNode, saved: &str, target: bool) -> Result<Block> {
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

#[cfg(test)]
mod tests {
    use super::{
        advance, closing_bracket, has_calculated_index, must_stay, named, saved_count, Block, BlockTransfer, Chained,
        Source, PLACEHOLDER,
    };
    use gx3sim_ir::st::StNode;
    use crate::memory::{Arg, Memory, Scalar};
    use crate::real::Real32;
    use crate::st_expression::{BinaryOp, Expression};

    fn constant(value: i64) -> Expression {
        Expression::Literal(Scalar::Int(value))
    }

    #[test]
    fn the_value_and_count_of_a_block_transfer_are_calculated_while_en_is_off() {
        let real = |value| Box::new(Expression::Literal(Scalar::Float(Real32::new(value).unwrap())));
        let fails = || Expression::Binary(BinaryOp::RealDivide, real(5.), real(0.));
        let run = |value, count| {
            let target = Arg::word_block("D0", "A16", true, &Default::default()).unwrap();
            let enable = Expression::Literal(Scalar::Bool(false));
            BlockTransfer { enable, source: Source::Fill(value), count, target: Block::Fixed(target) }
                .run(&mut Memory::default())
        };
        // A count that the instruction itself would refuse.
        run(constant(1), constant(-1)).unwrap();
        assert!(run(fails(), constant(1)).is_err());
        assert!(run(constant(1), fails()).is_err());
    }

    #[test]
    fn arguments_with_several_indexes_that_a_call_may_move_are_told_apart() {
        let node = |kind: &str, children: &[serde_json::Value]| {
            serde_json::json!({"kind": kind, "start": 0, "end": 0, "value": "", "children": children})
        };
        let (name, number) = (node("name", &[]), node("number", &[]));
        let sum = node("binary", &[name.clone(), number.clone()]);
        let element = node("index", &[name.clone(), name.clone()]);
        let kinds = |indexes: &[&serde_json::Value]| {
            let mut children = vec![name.clone()];
            children.extend(indexes.iter().map(|index| (*index).clone()));
            let node: StNode = serde_json::from_value(node("index", &children)).unwrap();
            (has_calculated_index(&node), must_stay(&node))
        };
        assert_eq!(kinds(&[&number, &number]), (false, false));
        assert_eq!(kinds(&[&name]), (false, false));
        assert_eq!(kinds(&[&name, &number]), (false, true));
        assert_eq!(kinds(&[&number, &element]), (false, true));
        assert_eq!(kinds(&[&sum, &number]), (true, false));
        // Refused as FB outputs and VAR_IN_OUT: only one of the indexes is kept from before the call.
        assert_eq!(kinds(&[&sum, &element]), (true, true));
        assert_eq!(kinds(&[&name, &sum]), (true, true));
    }

    #[test]
    fn the_next_element_of_a_multidimensional_array_carries_into_the_index_before() {
        // ARRAY[0..1, 5..7], after the index of another array.
        let bounds = [(constant(0), 0, 9), (constant(0), 0, 2), (constant(0), 5, 3)];
        let moved = |from: [i64; 3], offset| {
            let mut values = from;
            advance(&mut values, &bounds, 2, offset);
            values
        };
        assert_eq!(moved([4, 0, 6], 1), [4, 0, 7]);
        assert_eq!(moved([4, 0, 7], 1), [4, 1, 5]);
        assert_eq!(moved([4, 0, 5], 5), [4, 1, 7]);
        // Past the end, and an index that is out of range already: both are reported by the element.
        assert_eq!(moved([4, 1, 7], 1), [4, 2, 5]);
        assert_eq!(moved([4, 0, 8], 1), [4, 0, 9]);
    }

    /// `Item.SLOT[1]` in the body of a macro type FB called with `Item := STORE[0]`.
    #[test]
    fn the_index_of_an_argument_is_not_one_of_the_reference() {
        let store = "A{a=l{id=_lid/7/1}:i=[c{s=K_1:v=0:t=0:si=s}]}";
        let template = format!("A{{a=I{{b=l{{id=_lid/9/2}}:m=pl{{id=_lid/3/5}}}}:i=[{PLACEHOLDER}]}}");
        let arguments = [(2, store.to_owned())].into();
        let bound = crate::fb::bind_macro_operand(&template, "9", "_lid/5/1", &arguments).unwrap();
        let parts: Vec<_> = bound.split(PLACEHOLDER).map(str::to_owned).collect();
        assert_eq!(parts.len(), 2, "{bound}");
        let chained = Chained { parts, indexes: vec![(constant(1), 0, 4)], rank: 1, code: "A16s".into() };
        let element = chained.element(&mut Memory::default(), 0).unwrap();
        assert_eq!(
            element.label_name(),
            Some(format!("A{{a=I{{b={store}:m=pl{{id=_lid/3/5}}}}:i=[c{{s=K_1:v=1:t=1:si=s}}]}}").as_str())
        );
    }

    #[test]
    fn each_index_of_a_multidimensional_element_has_its_own_range() {
        let element = |row, col| {
            let chained = Chained {
                parts: ["A{a=l{id=_lid/1/1}:i=[", ":", "]}"].map(str::to_owned).to_vec(),
                indexes: vec![(constant(row), 0, 2), (constant(col), 1, 3)],
                rank: 2,
                code: "A16s".into(),
            };
            chained.element(&mut Memory::default(), 0)
        };
        assert!(element(1, 3).is_ok());
        // The flat position of [0, 4] would still be inside the array.
        assert!(element(0, 4).unwrap_err().starts_with("index_out_of_range"));
        assert!(element(2, 1).unwrap_err().starts_with("index_out_of_range"));
        assert_eq!(saved_count("l{id=_lid/1/2}:A{a=l{id=_lid/1/3}:i=[c{v=1}:c{v=2}]}"), 2);
    }

    #[test]
    fn saved_references_with_an_element_as_an_index_are_split_at_their_own_bracket() {
        let inner = "A{a=l{id=_lid/1/2}:i=[l{id=_lid/1/3}]}";
        let outer = format!("A{{a=l{{id=_lid/1/1}}:i=[{inner}]}}");
        let (_, index) = outer.split_once(":i=[").unwrap();
        assert_eq!(closing_bracket(index), Some((inner, "}")));
        assert_eq!(closing_bracket("no bracket"), None);
        assert_eq!(named(&outer), "_lid/1/1");
        assert_eq!(named("l{id=_lid/1/3}"), "_lid/1/3");
        // STORE[Pos].SLOT[2] takes its type from SLOT.
        let slot = format!("A{{a=I{{b={outer}:m=pl{{id=_lid/4/6}}}}:i=[c{{s=K_1:v=2:si=s}}]}}");
        assert_eq!(named(&slot), "_lid/4/6");
    }
}
