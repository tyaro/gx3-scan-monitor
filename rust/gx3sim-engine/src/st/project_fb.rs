use super::*;
use gx3sim_ir::st::ActualSource;

pub(super) struct Call {
    before: StProgram,
    body: StProgram,
    after: StProgram,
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
            if matches!(code.as_str(), "Ass" | "Awa") {
                return Err("ST nested FB requires scalar numeric or BOOL ports".into());
            }
            let (transfer, writeback) = if output {
                let actual = scope
                    .address(node, code, true, Some(&port.actual_operand))?
                    .0;
                let formal = Address::Shared(Arg::parse(&member, code, false)?);
                (Statement::Move(actual, Expression::Address(formal)), None)
            } else {
                let source = match &port.actual_source {
                    ActualSource::Empty(_)
                        if matches!(
                            node.kind.as_str(),
                            "name" | "index" | "member" | "device_type"
                        ) =>
                    {
                        Expression::Address(
                            scope
                                .address(node, code, false, Some(&port.actual_operand))?
                                .0,
                        )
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
                let transfer = Statement::Move(Address::Shared(formal), source);
                let reverse = if inout {
                    let actual = scope
                        .address(node, code, true, Some(&port.actual_operand))?
                        .0;
                    Some(Statement::Move(
                        actual,
                        Expression::Address(Address::Shared(Arg::parse(&member, code, false)?)),
                    ))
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
        let prepared = compiler
            .compile_body(&body)
            .map_err(|reason| format!("{}: {reason}", body.name))?;
        scope.next_edge = compiler.next_edge;
        Ok(Self {
            before: program(before),
            body: prepared,
            after: program(after),
        })
    }

    pub(super) fn run(&self, mem: &mut impl StMemory, edges: &mut [bool]) -> Result<()> {
        self.before.run(mem, edges)?;
        self.body.run(mem, edges)?;
        self.after.run(mem, edges)
    }
}
