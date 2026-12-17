use super::*;
use crate::fbd_aggregate::AggregateMove;
use gx3sim_ir::st::ActualSource;

pub(super) struct TextArrayMove {
    ports: Vec<(Arg, Arg)>,
    capacity: usize,
}

impl TextArrayMove {
    fn compile(from: &str, to: &str, shapes: &gx3sim_ir::fbd::Aggregates, capacity: usize) -> Result<Self> {
        let bounds = |operand: &str| -> Result<(i16, i16)> {
            let label = crate::memory::member_fields(operand).map_or(operand, |(_, leaf)| leaf);
            let (Some(9), dims, _) = shapes.declarations.get(label).ok_or("ST FB STRING array declaration missing")? else {
                return Err("ST FB STRING array type differs".into());
            };
            let [(first, count)] = dims.as_slice() else { return Err("ST FB STRING array rank differs".into()); };
            let last = first.checked_add(*count).and_then(|end| end.checked_sub(1)).ok_or("ST FB STRING array bounds overflow")?;
            if *count <= 0 { return Err("ST FB STRING array is empty".into()); }
            Ok((i16::try_from(*first).map_err(|_| "ST FB STRING array lower bound")?,
                i16::try_from(last).map_err(|_| "ST FB STRING array upper bound")?))
        };
        let (first, last) = bounds(from)?;
        if bounds(to)? != (first, last) || !(1..=255).contains(&capacity) {
            return Err("ST FB STRING array shape differs".into());
        }
        let ports = (first..=last).map(|i| Ok((Arg::parse(&element_key(from, i), "Ass", false)?,
            Arg::parse(&element_key(to, i), "Ass", true)?))).collect::<Result<_>>()?;
        Ok(Self { ports, capacity })
    }

    pub(super) fn run(&self, memory: &mut crate::memory::Memory) -> Result<()> {
        let values = self.ports.iter().map(|(from, _)| memory.read_text(from)).collect::<Result<Vec<_>>>()?;
        if values.iter().any(|bytes| bytes.len() > self.capacity) {
            return Err("ST FB STRING array element exceeds capacity".into());
        }
        for ((_, target), bytes) in self.ports.iter().zip(values) {
            memory.write_text_with_limit(target, bytes, self.capacity)?;
        }
        Ok(())
    }
}

/// An output whose array element has a calculated index. The saved MIL calculates the index before
/// the call and stores the port after it.
struct IndexedOutput {
    target: Address,
    formal: Address,
}

pub(super) struct Call {
    before: StProgram,
    body: StProgram,
    /// In the saved order: plain moves, then the indexed output that follows them.
    after: Vec<(StProgram, Option<IndexedOutput>)>,
}

fn program(moves: BTreeMap<i64, (Span, Statement)>) -> StProgram {
    let (positions, statements) = moves.into_values().unzip();
    StProgram {
        positions,
        statements,
        block_span: None,
    }
}

impl Call {
    pub(super) fn compile(
        scope: &mut Compiler<'_>,
        call: &StNode,
        binding: &StCallBinding,
    ) -> Result<Self> {
        let section = scope
            .functions
            .section
            .ok_or("ST nested FB context missing")?;
        if scope.fb_depth >= crate::fbd::MAX_CALL_DEPTH {
            return Err("ST nested FB call depth exceeded".into());
        }
        let body = section
            .st
            .fb_body(&binding.fb_type)?
            .ok_or_else(|| format!("ST nested FB body missing: {}", binding.fb_type))?;
        let Some((name, syntax)) = call.children.split_first() else {
            return Err("invalid ST nested FB call".into());
        };
        if body.table != binding.callee_table
            || body.name != binding.fb_type
            || section.fb_instances.get(&binding.fb_instance) != Some(&binding.fb_type)
            || binding.status != "bound"
            || !name.value.eq_ignore_ascii_case(&binding.callee)
            || syntax.len() != binding.arguments.len()
            || !binding.result_reads.is_empty()
            || !binding.eno_reads.is_empty()
        {
            return Err("ST nested FB declaration differs".into());
        }
        let instance = scope.bound_label(&binding.fb_instance)?;
        let classes = section
            .table_classes
            .get(&body.table)
            .ok_or("ST FB port declarations missing")?;
        let mut before = BTreeMap::new();
        let mut after = BTreeMap::new();
        let mut indexed = BTreeMap::new();
        for (syntax, port) in syntax.iter().zip(&binding.arguments) {
            let ([node], [code, dest_code]) =
                (syntax.children.as_slice(), port.move_types.as_slice())
            else {
                return Err("invalid ST nested FB port".into());
            };
            if code != dest_code || (node.start, node.end) != (port.start, port.end) {
                return Err("ST nested FB port binding differs".into());
            }
            let member = format!(
                "I{{b=l{{id={instance}}}:m=l{{id=_lid/{}/{}}}}}",
                body.table, port.formal_row
            );
            let output = port.direction == "output";
            let inout = port.direction == "inout";
            let class = if output {
                "VAR_OUTPUT"
            } else if inout {
                "VAR_IN_OUT"
            } else {
                "VAR_INPUT"
            };
            if (!output && !inout && port.direction != "input")
                || port.formal_class != class
                || !classes
                    .iter()
                    .any(|(row, class)| *row == port.formal_row && class == &port.formal_class)
                || inout != port.post_move_position.is_some()
                || port.move_position <= binding.frame_start
                || port.move_position >= binding.frame_end
                || output != (port.move_position > binding.funcall_position)
            {
                return Err("invalid ST nested FB port direction or position".into());
            }
            let transfer_out = |actual: Address, member: Address| -> Result<Statement> {
                if code == "Ass" {
                    Ok(Statement::TextMove(
                        actual,
                        Expression::Address(member),
                        port.string_capacity
                            .ok_or("ST FB STRING capacity missing")?,
                    ))
                } else {
                    Ok(Statement::Move(actual, Expression::Address(member)))
                }
            };
            let (transfer, writeback) = if code == "Awa" {
                if scope.name_binding(node)?.0 != port.actual_operand {
                    return Err("ST nested FB array binding differs".into());
                }
                let actual = scope.bound_label(&port.actual_operand)?;
                let shapes = section
                    .aggregates
                    .as_ref()
                    .ok_or("ST nested FB array shapes missing")?;
                let transfer = |from, to| {
                    if let Some(capacity) = port.string_capacity {
                        TextArrayMove::compile(from, to, shapes, capacity).map(|mov| Statement::TextArray(Box::new(mov)))
                    } else {
                        AggregateMove::compile(from, to, code, shapes)
                            .map(|mov| Statement::Aggregate(Box::new(mov)))
                    }
                };
                let reverse = if output || inout {
                    Some(transfer(&member, &actual)?)
                } else {
                    None
                };
                if output {
                    (reverse.unwrap(), None)
                } else {
                    (transfer(&actual, &member)?, reverse)
                }
            } else if output && chained::has_calculated_index(node) {
                if code == "Ass" {
                    return Err("ST FB STRING output with a calculated index is unsupported".into());
                }
                let output = IndexedOutput {
                    target: scope.reference(node, code, true)?,
                    formal: Address::Shared(Arg::parse(&member, code, false)?),
                };
                if indexed.insert(port.move_position, output).is_some() {
                    return Err("duplicate ST nested FB port position".into());
                }
                continue;
            } else if output {
                let actual = scope
                    .address(node, code, true, Some(&port.actual_operand))?
                    .0;
                let formal = Address::Shared(Arg::parse(&member, code, false)?);
                (transfer_out(actual, formal)?, None)
            } else {
                let source = match &port.actual_source {
                    ActualSource::Empty(_)
                        if matches!(
                            node.kind.as_str(),
                            "name" | "index" | "member" | "device_type"
                        ) =>
                    {
                        // The reader has matched a calculated index with the saved temporary, whose
                        // name is all that `actual_operand` would say about it.
                        Expression::Address(if !inout && chained::has_calculated_index(node) {
                            scope.reference(node, code, false)?
                        } else {
                            scope
                                .address(node, code, false, Some(&port.actual_operand))?
                                .0
                        })
                    }
                    ActualSource::Empty(_) => scope.source(node, code, "constant", None)?,
                    ActualSource::Writer((position, _, _, _))
                        if *position < binding.frame_start && !inout =>
                    {
                        scope.source(node, code, "temporary", Some(*position))?
                    }
                    _ => return Err("invalid ST nested FB input expression".into()),
                };
                let formal = Arg::parse(&member, code, true)?;
                let transfer = if code == "Ass" {
                    Statement::TextMove(
                        Address::Shared(formal),
                        source,
                        port.string_capacity
                            .ok_or("ST FB STRING capacity missing")?,
                    )
                } else {
                    Statement::Move(Address::Shared(formal), source)
                };
                let reverse = if inout {
                    if code == "Ass" {
                        return Err("ST FB STRING IN_OUT is unsupported".into());
                    }
                    let actual = scope
                        .address(node, code, true, Some(&port.actual_operand))?
                        .0;
                    Some(transfer_out(
                        actual,
                        Address::Shared(Arg::parse(&member, code, false)?),
                    )?)
                } else {
                    None
                };
                (transfer, reverse)
            };
            let moves = if output { &mut after } else { &mut before };
            let span = (port.start, port.end);
            if moves.insert(port.move_position, (span, transfer)).is_some() {
                return Err("duplicate ST nested FB port position".into());
            }
            if let Some((position, transfer)) = port.post_move_position.zip(writeback) {
                if position <= binding.funcall_position
                    || position >= binding.frame_end
                    || after.insert(position, (span, transfer)).is_some()
                {
                    return Err("invalid ST nested FB writeback position".into());
                }
            }
        }
        let mut compiler = Compiler::new(&body, scope.labels, scope.functions, scope.call_stack)?;
        compiler.instance = Some((&instance, &body.table));
        compiler.fb_depth = scope.fb_depth + 1;
        compiler.next_edge = scope.next_edge;
        let prepared = compiler.compile_body(&body)?;
        scope.next_edge = compiler.next_edge;
        let mut steps = Vec::with_capacity(indexed.len() + 1);
        for (position, output) in indexed {
            let later = after.split_off(&position);
            steps.push((program(after), Some(output)));
            after = later;
        }
        steps.push((program(after), None));
        Ok(Self {
            before: program(before),
            body: prepared,
            after: steps,
        })
    }

    pub(super) fn run(&self, mem: &mut impl StMemory, edges: &mut [bool]) -> Result<()> {
        let mut indexes = Vec::new();
        for output in self.after.iter().filter_map(|(_, output)| output.as_ref()) {
            indexes.push(output.target.calculated_indexes(mem.shared_memory()?)?);
        }
        self.before.run(mem, edges)?;
        self.body.run(mem, edges)?;
        let mut indexes = indexes.iter();
        for (moves, output) in &self.after {
            moves.run(mem, edges)?;
            if let Some((output, indexes)) = output.as_ref().zip(indexes.next()) {
                let target = output.target.element_with(mem.shared_memory()?, indexes)?;
                mem.copy_value(&output.formal, &Address::Shared(target))?;
            }
        }
        Ok(())
    }
}
