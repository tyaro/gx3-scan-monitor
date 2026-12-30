//! FBD MOV between declared arrays or structures.
use crate::memory::{element_key, member_fields, Arg, Memory, TransferValue};
use gx3sim_ir::fbd::Aggregates;
use std::collections::HashSet;

type Result<T> = std::result::Result<T, String>;

pub(crate) struct AggregateMove {
    source: AggregateOperand,
    target: AggregateOperand,
}

#[derive(PartialEq)]
struct ArrayShape {
    first: i32,
    last: i32,
    access: &'static str,
}

#[derive(PartialEq)]
enum AggregateShape {
    Array(ArrayShape),
    Structure(String),
}

pub(crate) struct AggregateOperand {
    shape: AggregateShape,
    elements: Vec<Arg>,
}

pub(crate) struct AggregateSnapshot<'a> {
    shape: &'a AggregateShape,
    values: Vec<TransferValue>,
}

impl AggregateOperand {
    pub fn bind_labels(&mut self, compiler: &mut crate::fb::Compiler<'_>) {
        self.elements
            .iter_mut()
            .for_each(|arg| compiler.bind_arg(arg));
    }

    pub fn compile(operand: &str, code: &str, target: bool, shapes: &Aggregates) -> Result<Self> {
        if code == "Ast" {
            let table = structure_declaration(operand, shapes)?;
            let mut elements = Vec::new();
            structure_elements(
                table,
                operand,
                target,
                shapes,
                &mut HashSet::new(),
                &mut elements,
            )?;
            return Ok(Self {
                shape: AggregateShape::Structure(table.to_owned()),
                elements,
            });
        }
        let shape = ArrayShape::resolve(operand, shapes)?;
        if (code == "Aba") != (shape.access == "Abl") {
            return Err(format!("aggregate_member_type_unmodelled: {operand} as {code}"));
        }
        let elements = (shape.first..=shape.last)
            .map(|index| Arg::parse(&element_key(operand, index), shape.access, target))
            .collect::<Result<_>>()?;
        Ok(Self {
            shape: AggregateShape::Array(shape),
            elements,
        })
    }

    pub fn cells(&self) -> &[Arg] {
        &self.elements
    }

    pub fn read(&self, mem: &Memory) -> Result<AggregateSnapshot<'_>> {
        let values = self
            .elements
            .iter()
            .map(|arg| mem.read_transfer(arg))
            .collect::<Result<_>>()?;
        Ok(AggregateSnapshot {
            shape: &self.shape,
            values,
        })
    }

    pub fn write(&self, mem: &mut Memory, snapshot: &AggregateSnapshot<'_>) -> Result<()> {
        if snapshot.shape != &self.shape {
            return Err("aggregate_shape_mismatch: temporary".into());
        }
        for (target, value) in self.elements.iter().zip(&snapshot.values) {
            mem.write_transfer(target, value.clone())?;
        }
        Ok(())
    }
}

fn leaf_access(declaration: Option<i64>) -> Option<&'static str> {
    match declaration {
        Some(1) => Some("Abl"),
        Some(2 | 4) => Some("A16"),
        Some(3 | 5) => Some("A32"),
        Some(6) => Some("Ar32"),
        _ => None,
    }
}

fn structure_declaration<'a>(operand: &str, shapes: &'a Aggregates) -> Result<&'a str> {
    let key = if operand.starts_with("I{") {
        let (_, member) = operand
            .rsplit_once(":m=")
            .ok_or("aggregate_shape_unresolved")?;
        member
            .strip_prefix("pl{id=")
            .or_else(|| member.strip_prefix("l{id="))
            .and_then(|label| label.strip_suffix("}}"))
            .ok_or("aggregate_shape_unresolved")?
    } else {
        operand
    };
    match shapes.declarations.get(key) {
        Some((Some(99), dimensions, Some(table))) if dimensions.is_empty() => Ok(table),
        _ => Err(format!("aggregate_shape_unresolved: {operand}")),
    }
}

fn structure_leaf(base: &str, member: &str) -> String {
    let nested = base
        .rsplit_once(":m=")
        .is_some_and(|(_, tail)| tail.starts_with("pl{id="));
    if nested {
        format!("I{{b={base}:m=pl{{id={member}}}}}")
    } else {
        format!("I{{b=l{{id={base}}}:m=pl{{id={member}}}}}")
    }
}

fn structure_elements<'a>(
    table: &'a str,
    base: &str,
    target: bool,
    shapes: &'a Aggregates,
    active: &mut HashSet<&'a str>,
    elements: &mut Vec<Arg>,
) -> Result<()> {
    if !active.insert(table) {
        return Err(format!("aggregate_shape_unresolved: {table}"));
    }
    let members = shapes
        .structures
        .get(table)
        .ok_or_else(|| format!("aggregate_shape_unresolved: {table}"))?;
    for member in members {
        let key = format!("_lid/{table}/{member}");
        let (declaration, dimensions, nested) = shapes
            .declarations
            .get(&key)
            .ok_or_else(|| format!("aggregate_shape_unresolved: {key}"))?;
        if !dimensions.is_empty() {
            return Err(format!("aggregate_member_array_unobserved: {key}"));
        }
        let operand = structure_leaf(base, &key);
        if *declaration == Some(99) {
            let nested = nested.as_deref().ok_or("aggregate_shape_unresolved")?;
            structure_elements(nested, &operand, target, shapes, active, elements)?;
        } else {
            let access = leaf_access(*declaration)
                .ok_or_else(|| format!("aggregate_member_type_unmodelled: {key}"))?;
            elements.push(Arg::parse(&operand, access, target)?);
        }
    }
    active.remove(table);
    Ok(())
}

impl ArrayShape {
    fn resolve(operand: &str, shapes: &Aggregates) -> Result<Self> {
        let label = member_fields(operand).map_or(operand, |(_, member)| member);
        let (declaration, dimensions, _) = shapes
            .declarations
            .get(label)
            .ok_or_else(|| format!("aggregate_shape_unresolved: {operand}"))?;
        let [(first, count)] = dimensions.as_slice() else {
            return Err(format!("aggregate_shape_unresolved: {operand}"));
        };
        let access = leaf_access(*declaration)
            .ok_or_else(|| format!("aggregate_member_type_unmodelled: {operand}"))?;
        let range_error = || format!("array index out of range: {operand}");
        let last = count
            .checked_sub(1)
            .filter(|offset| *offset >= 0)
            .and_then(|offset| first.checked_add(offset))
            .ok_or_else(range_error)?;
        Ok(Self {
            first: i32::try_from(*first).map_err(|_| range_error())?,
            last: i32::try_from(last).map_err(|_| range_error())?,
            access,
        })
    }
}

impl AggregateMove {
    pub fn compile_ld(source: &str, target: &str, shapes: &Aggregates) -> Result<Self> {
        let key = member_fields(source).map_or(source, |(_, member)| member);
        let code = match shapes.declarations.get(key) {
            Some((Some(1), dimensions, _)) if !dimensions.is_empty() => "Aba",
            Some((_, dimensions, _)) if !dimensions.is_empty() => "Awa",
            _ => "Ast",
        };
        Self::compile(source, target, code, shapes)
    }

    pub fn bind_labels(&mut self, compiler: &mut crate::fb::Compiler<'_>) {
        self.source.bind_labels(compiler);
        self.target.bind_labels(compiler);
    }

    /// The cells that this writes.
    pub fn targets(&self) -> &[Arg] {
        &self.target.elements
    }

    pub fn compile(source: &str, target: &str, code: &str, shapes: &Aggregates) -> Result<Self> {
        let from = AggregateOperand::compile(source, code, false, shapes)?;
        let to = AggregateOperand::compile(target, code, true, shapes)?;
        if from.shape != to.shape {
            return Err(format!("aggregate_shape_mismatch: {source} {target}"));
        }
        Ok(Self {
            source: from,
            target: to,
        })
    }

    pub fn run(&self, mem: &mut Memory) -> Result<()> {
        let snapshot = self.source.read(mem)?;
        self.target.write(mem, &snapshot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::Scalar;

    #[test]
    fn array_move_matches_leaf_indices_and_transfer_types() {
        let source = "_lid/1/1";
        let target = "I{b=l{id=_lid/2/1}:m=l{id=_lid/3/2}}";
        let mut shapes = Aggregates {
            declarations: [
                (source.into(), (Some(4), vec![(-1, 3)], None)),
                ("_lid/3/2".into(), (Some(2), vec![(-1, 3)], None)),
            ]
            .into(),
            structures: Default::default(),
        };
        let mut mem = Memory::default();
        let original = Arg::parse(&element_key(source, -1), "A16s", true).unwrap();
        mem.write(&original, Scalar::Int(-2)).unwrap();
        AggregateMove::compile(source, target, "Awa", &shapes)
            .unwrap()
            .run(&mut mem)
            .unwrap();
        for (index, expected) in [(-1, 65534), (0, 0), (1, 0)] {
            let dest = Arg::parse(&element_key(target, index), "A16", false).unwrap();
            assert_eq!(mem.read(&dest).unwrap(), Scalar::Int(expected));
        }
        shapes.declarations.get_mut("_lid/3/2").unwrap().1 = vec![(0, 3)];
        assert!(matches!(
            AggregateMove::compile(source, target, "Awa", &shapes),
            Err(reason) if reason.starts_with("aggregate_shape_mismatch")
        ));
    }

    #[test]
    fn bool_array_ports_copy_bits_in_both_directions() {
        let source = "_lid/1/1";
        let member = "_lid/3/2";
        let target = "I{b=l{id=_lid/2/1}:m=l{id=_lid/3/2}}";
        let shapes = Aggregates {
            declarations: [source, member]
                .map(|key| (key.into(), (Some(1), vec![(0, 2)], None)))
                .into(),
            structures: Default::default(),
        };
        let mut mem = Memory::default();
        let bit = |base, index| Arg::parse(&element_key(base, index), "Abl", true).unwrap();
        mem.write(&bit(source, 0), Scalar::Bool(true)).unwrap();
        AggregateMove::compile_ld(source, target, &shapes)
            .unwrap()
            .run(&mut mem)
            .unwrap();
        assert_eq!(mem.read(&bit(target, 0)).unwrap(), Scalar::Bool(true));
        assert_eq!(mem.read(&bit(target, 1)).unwrap(), Scalar::Bool(false));
        mem.write(&bit(target, 0), Scalar::Bool(false)).unwrap();
        mem.write(&bit(target, 1), Scalar::Bool(true)).unwrap();
        AggregateMove::compile(target, source, "Aba", &shapes)
            .unwrap()
            .run(&mut mem)
            .unwrap();
        assert_eq!(mem.read(&bit(source, 0)).unwrap(), Scalar::Bool(false));
        assert_eq!(mem.read(&bit(source, 1)).unwrap(), Scalar::Bool(true));
        assert!(AggregateMove::compile(source, target, "Awa", &shapes).is_err());
    }

    #[test]
    fn nested_structure_move_copies_only_declared_scalar_members() {
        let source = "_lid/1/1";
        let target = "I{b=l{id=_lid/3/1}:m=pl{id=_lid/4/2}}";
        let shapes = Aggregates {
            declarations: [
                (source.into(), (Some(99), vec![], Some("10".into()))),
                ("_lid/4/2".into(), (Some(99), vec![], Some("10".into()))),
                ("_lid/10/1".into(), (Some(2), vec![], None)),
                ("_lid/10/2".into(), (Some(99), vec![], Some("11".into()))),
                ("_lid/11/1".into(), (Some(1), vec![], None)),
            ]
            .into(),
            structures: [("10".into(), vec![1, 2]), ("11".into(), vec![1])].into(),
        };
        let mut memory = Memory::default();
        let number = |base| Arg::parse(&structure_leaf(base, "_lid/10/1"), "A16", false).unwrap();
        let bit = |base| {
            let nested = structure_leaf(base, "_lid/10/2");
            Arg::parse(&structure_leaf(&nested, "_lid/11/1"), "Abl", false).unwrap()
        };
        memory.write(&number(source), Scalar::Int(42)).unwrap();
        memory.write(&bit(source), Scalar::Bool(true)).unwrap();
        AggregateMove::compile(source, target, "Ast", &shapes)
            .unwrap()
            .run(&mut memory)
            .unwrap();
        assert_eq!(memory.read(&number(target)).unwrap(), Scalar::Int(42));
        assert_eq!(memory.read(&bit(target)).unwrap(), Scalar::Bool(true));

        let from = AggregateOperand::compile(source, "Ast", false, &shapes).unwrap();
        let to = AggregateOperand::compile(target, "Ast", true, &shapes).unwrap();
        let saved = from.read(&memory).unwrap();
        for base in [source, target] {
            memory.write(&number(base), Scalar::Int(0)).unwrap();
            memory.write(&bit(base), Scalar::Bool(false)).unwrap();
        }
        to.write(&mut memory, &saved).unwrap();
        assert_eq!(memory.read(&number(target)).unwrap(), Scalar::Int(42));
        assert_eq!(memory.read(&bit(target)).unwrap(), Scalar::Bool(true));
    }
}
