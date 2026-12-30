//! Direct native FB calls share their instance members with FBD.
use super::{fc_trace, Address, Arg, Compiler, Expression, Result, StCallBinding, StMemory, StNode};
use crate::library_fb::Prepared;
use gx3sim_ir::st::ActualSource;

enum TransferGate {
    Enable,
    Always,
    EnabledOnly,
}

/// An input written as an expression. The compiled code calculates all of them before it copies the inputs.
struct Calculated {
    span: (i64, i64),
    value: Expression,
    to: Address,
}

enum Source {
    Cell(Address),
    /// The place in `Call::calculated`.
    Calculated(usize),
}

struct Transfer {
    position: i64,
    from: Source,
    to: Address,
    gate: TransferGate,
}

pub(super) struct Call {
    calculated: Vec<Calculated>,
    inputs: Vec<Transfer>,
    body: Prepared,
    outputs: Vec<Transfer>,
}

impl Call {
    pub(super) fn compile(
        scope: &mut Compiler<'_>,
        node: &StNode,
        call: &StCallBinding,
    ) -> Result<Self> {
        let [callee, arguments @ ..] = node.children.as_slice() else {
            return Err("invalid ST FB call".into());
        };
        let section = scope
            .functions
            .section
            .ok_or("missing ST FB declarations")?;
        let definition = section
            .library_fbs
            .get(&call.fb_type)
            .ok_or("missing library FB")?;
        if node.kind != "call"
            || callee.kind != "name"
            || !callee.value.eq_ignore_ascii_case(&call.callee)
            || scope.name_binding(callee)? != (call.fb_instance.as_str(), "label")
            || section.fb_instances.get(&call.fb_instance).is_some_and(|name| *name != call.fb_type)
            || definition.table != call.callee_table
            || call.status != "bound"
            || !call.result_reads.is_empty()
            || !call.result_uses.is_empty()
            || !call.eno_reads.is_empty()
            || arguments.len() != call.arguments.len()
            || arguments.len() != call.formal_rows.len()
            || !(0 < call.frame_start
                && call.frame_start < call.funcall_position
                && call.funcall_position < call.frame_end)
        {
            return Err("invalid native ST FB declaration or frame".into());
        }
        let classes = section
            .table_classes
            .get(&call.callee_table)
            .ok_or("missing ST FB port classes")?;
        let body = Prepared::compile(&call.fb_type, definition, &call.fb_instance, scope.labels)?;
        let mut compiled = Self {
            calculated: Vec::new(),
            inputs: Vec::new(),
            body,
            outputs: Vec::new(),
        };
        let mut rows = std::collections::BTreeSet::new();
        let mut positions = std::collections::BTreeSet::new();
        for (index, (syntax, binding)) in arguments.iter().zip(&call.arguments).enumerate() {
            let [actual] = syntax.children.as_slice() else {
                return Err("invalid ST FB actual".into());
            };
            let [source, destination] = binding.move_types.as_slice() else {
                return Err("invalid ST FB move".into());
            };
            let (kind, class, output, lower, upper) = match binding.direction.as_str() {
                "input" => (
                    "input_argument",
                    "VAR_INPUT",
                    false,
                    call.frame_start,
                    call.funcall_position,
                ),
                "output" => (
                    "output_argument",
                    "VAR_OUTPUT",
                    true,
                    call.funcall_position,
                    call.frame_end,
                ),
                _ => return Err("invalid ST FB port direction".into()),
            };
            let member = format!("_lid/{}/{}", call.callee_table, binding.formal_row);
            let declared = scope.labels.declarations.get(&member);
            let enabled_fb = call.fb_type.ends_with("_E");
            let special = enabled_fb
                && matches!(
                    (binding.formal_row, binding.formal_name.as_str(), output),
                    (-2, "EN", false) | (-3, "ENO", true)
                );
            let class = if special { "" } else { class };
            let saved_code = match declared {
                None if special => "Abl",
                Some((Some(1), dims)) if dims.is_empty() => "Abl",
                Some((Some(4 | 220), dims)) if dims.is_empty() => "A16",
                Some((Some(8), dims)) if dims.is_empty() => "A32",
                _ => return Err("unsupported ST FB port type".into()),
            };
            if !classes
                .iter()
                .any(|(row, saved)| *row == binding.formal_row && saved == class)
                || source != saved_code
                || syntax.kind != kind
                || binding.kind != kind
                || binding.formal_class != class
                || syntax.value != binding.formal_name_written
                || !syntax.value.eq_ignore_ascii_case(&binding.formal_name)
                || (syntax.start, syntax.end) != (binding.start, binding.end)
                || binding.index != index as i64
                || call.formal_rows[index] != binding.formal_row
                || !rows.insert(binding.formal_row)
                || !positions.insert(binding.move_position)
                || !(lower < binding.move_position && binding.move_position < upper)
                || definition.rows.get(&binding.formal_name) != Some(&binding.formal_row)
                || output && !matches!(binding.actual_source, ActualSource::Empty(_))
                || source != destination
            {
                return Err("invalid ST FB port transfer".into());
            }
            let raw = format!(
                "I{{b=l{{id={}}}:m=l{{id=_lid/{}/{}}}}}",
                call.fb_instance, call.callee_table, binding.formal_row
            );
            let formal = Address::Shared(Arg::parse(&raw, source, !output)?);
            // The compiled code copies every input, the clocks included, under the contact of EN.
            let gate = match (special, output) {
                (true, false) => TransferGate::Enable,
                (true, true) => TransferGate::Always,
                _ => TransferGate::EnabledOnly,
            };
            if let ActualSource::Writer((position, ..)) = &binding.actual_source {
                if *position >= call.frame_start {
                    return Err("invalid ST FB input expression".into());
                }
                let value = scope.source(actual, source, "temporary", Some(*position))?;
                let to = Address::Shared(Arg::parse(&raw, source, true)?);
                let span = (binding.start, binding.end);
                let from = Source::Calculated(compiled.calculated.len());
                compiled.calculated.push(Calculated { span, value, to });
                compiled.inputs.push(Transfer { position: binding.move_position, from, to: formal, gate });
                continue;
            }
            let mut actual = actual;
            while actual.kind == "paren" {
                let [child] = actual.children.as_slice() else {
                    return Err("invalid ST FB parentheses".into());
                };
                actual = child;
            }
            let actual = if !output && actual.kind == "bool" {
                let contact = match actual.value.to_ascii_uppercase().as_str() {
                    "TRUE" => "SM400",
                    "FALSE" => "SM401",
                    _ => return Err("invalid ST FB BOOL literal".into()),
                };
                if source != "Abl"
                    || binding.actual_operand != contact
                    || !actual.children.is_empty()
                {
                    return Err("ST FB BOOL literal differs from MIL".into());
                }
                Address::Shared(Arg::parse(contact, source, false)?)
            } else if !output && matches!(actual.kind.as_str(), "number" | "typed") {
                let text = actual.value.to_ascii_uppercase();
                let (width, digits) = match (actual.kind.as_str(), source.as_str()) {
                    ("number", "A16") => ("K_1", text.as_str()),
                    // The reader gives `T#200ms` as its milliseconds.
                    ("number", "A32") => ("K_2", text.as_str()),
                    ("typed", "A32") => (
                        "K_2",
                        text.strip_prefix("T#")
                            .or_else(|| text.strip_prefix("TIME#"))
                            .and_then(|s| s.strip_suffix("MS"))
                            .ok_or("invalid ST FB TIME literal")?,
                    ),
                    _ => return Err("invalid ST FB literal type".into()),
                };
                let value = digits
                    .parse::<i64>()
                    .map_err(|_| "invalid ST FB integer literal")?;
                if binding.actual_operand != format!("c{{s={width}:v={value}:si=s}}") {
                    return Err("ST FB literal differs from MIL".into());
                }
                Address::Shared(Arg::parse(&binding.actual_operand, source, false)?)
            } else {
                scope
                    .address(actual, source, output, Some(&binding.actual_operand))?
                    .0
            };
            let (list, from, to) = if output {
                (&mut compiled.outputs, formal, actual)
            } else {
                (&mut compiled.inputs, actual, formal)
            };
            list.push(Transfer {
                position: binding.move_position,
                from: Source::Cell(from),
                to,
                gate,
            });
        }
        compiled.inputs.sort_by_key(|t| t.position);
        compiled.outputs.sort_by_key(|t| t.position);
        Ok(compiled)
    }

    pub(super) fn run(&self, memory: &mut impl StMemory) -> Result<()> {
        // By place, and `None` when the calculation failed and the trial continues.
        let mut values = Vec::with_capacity(self.calculated.len());
        for Calculated { span, value, to } in &self.calculated {
            let value = fc_trace::statement(Some(*span), || value.assignment_value(memory, Some(to)).map(Some));
            values.push(match value {
                Err(error) if memory.skip_operation_error(&error, 0) => None,
                value => value?,
            });
        }
        let mut enabled = true;
        for transfer in &self.inputs {
            if enabled || !matches!(transfer.gate, TransferGate::EnabledOnly) {
                match &transfer.from {
                    Source::Cell(from) => memory.copy_value(from, &transfer.to)?,
                    Source::Calculated(at) => {
                        if let Some(value) = values.get_mut(*at).and_then(Option::take) {
                            memory.store_transfer(&transfer.to, value)?;
                        }
                    }
                }
                if matches!(transfer.gate, TransferGate::Enable) {
                    enabled = memory.load(&transfer.to)?.bit()?;
                }
            }
        }
        self.body.run(memory.shared_memory()?)?;
        for transfer in &self.outputs {
            if enabled || matches!(transfer.gate, TransferGate::Always) {
                if let Source::Cell(from) = &transfer.from {
                    memory.copy_value(from, &transfer.to)?;
                }
            }
        }
        Ok(())
    }
}
