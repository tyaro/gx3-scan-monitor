//! Direct native FB calls share their instance members with FBD.
use super::{Address, Arg, Compiler, Result, StCallBinding, StMemory, StNode};
use crate::library_fb::Prepared;
use gx3sim_ir::st::ActualSource;

enum TransferGate {
    Enable,
    Always,
    EnabledOnly,
}

struct Transfer {
    position: i64,
    from: Address,
    to: Address,
    gate: TransferGate,
}

pub(super) struct Call {
    inputs: Vec<Transfer>,
    body: Prepared,
    outputs: Vec<Transfer>,
}

impl Call {
    pub(super) fn compile(
        scope: &Compiler<'_>,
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
                || !matches!(binding.actual_source, ActualSource::Empty(_))
                || source != destination
            {
                return Err("invalid ST FB port transfer".into());
            }
            let raw = format!(
                "I{{b=l{{id={}}}:m=l{{id=_lid/{}/{}}}}}",
                call.fb_instance, call.callee_table, binding.formal_row
            );
            let formal = Address::Shared(Arg::parse(&raw, source, !output)?);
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
            // The compiled code copies every input, the clocks included, under the contact of EN.
            let gate = match (special, output) {
                (true, false) => TransferGate::Enable,
                (true, true) => TransferGate::Always,
                _ => TransferGate::EnabledOnly,
            };
            let (list, from, to) = if output {
                (&mut compiled.outputs, formal, actual)
            } else {
                (&mut compiled.inputs, actual, formal)
            };
            list.push(Transfer {
                position: binding.move_position,
                from,
                to,
                gate,
            });
        }
        compiled.inputs.sort_by_key(|t| t.position);
        compiled.outputs.sort_by_key(|t| t.position);
        Ok(compiled)
    }

    pub(super) fn run(&self, memory: &mut impl StMemory) -> Result<()> {
        let mut enabled = true;
        for transfer in &self.inputs {
            if enabled || !matches!(transfer.gate, TransferGate::EnabledOnly) {
                memory.copy_value(&transfer.from, &transfer.to)?;
                if matches!(transfer.gate, TransferGate::Enable) {
                    enabled = memory.load(&transfer.to)?.bit()?;
                }
            }
        }
        self.body.run(memory.shared_memory()?)?;
        for transfer in &self.outputs {
            if enabled || matches!(transfer.gate, TransferGate::Always) {
                memory.copy_value(&transfer.from, &transfer.to)?;
            }
        }
        Ok(())
    }
}
