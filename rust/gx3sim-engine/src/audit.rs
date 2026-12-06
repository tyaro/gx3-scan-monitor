//! Inventory the IR's saved LD forms using the same compilation as the engine.
use crate::fb::bind_instruction;
use crate::ld::Step;
use gx3sim_ir::{ModelBinding, TrialIr};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct InstructionStatus {
    pub executable: usize,
    pub unsupported: usize,
    pub first_unsupported: Option<String>,
}

pub fn ld_instruction_status(doc: &TrialIr) -> BTreeMap<(String, String), InstructionStatus> {
    let mut forms = BTreeMap::<_, InstructionStatus>::new();
    // An FB template can refer to a whole WORD array where a scalar is
    // expected. Its first word is resolved using the instance allocation.
    let mut instances = BTreeMap::<_, Vec<&str>>::new();
    let mut owners = BTreeMap::new();
    if let Some(section) = &doc.fbd {
        for (instance, name) in &section.fb_instances {
            instances.entry(name).or_default().push(instance);
        }
        for (name, body) in &section.ld_fbs {
            if let Some(instances) = instances.get(name) {
                for key in &body.rows {
                    owners.insert(key, (&body.table, instances));
                }
            }
        }
    }
    for row in &doc.rows {
        for step in &row.instructions {
            let types = step
                .operands
                .iter()
                .map(|item| item.type_code.as_str())
                .collect::<Vec<_>>()
                .join(",");
            let signature = format!(
                "{}/{}/{}/{}/{}/{}",
                step.kind,
                step.ld_operation,
                step.operation,
                step.logic_type,
                step.condition,
                types
            );
            let model = match &step.model {
                ModelBinding::Bound { name, version, .. } => format!("{name} ({version})"),
                ModelBinding::Stop { stop } => stop.clone(),
            };
            let status = forms.entry((signature, model)).or_default();
            let compiled = if let Some((table, instances)) = owners.get(&row.key) {
                instances.iter().try_for_each(|instance| {
                    let bound = bind_instruction(step, table, instance)?;
                    Step::compile(&bound, 0, &doc.labels)
                        .map(|_| ())
                        .map_err(|error| format!("{instance}: {error}"))
                })
            } else {
                Step::compile(step, 0, &doc.labels).map(|_| ())
            };
            match compiled {
                Ok(()) => status.executable += 1,
                Err(error) => {
                    status.unsupported += 1;
                    if status.first_unsupported.is_none() {
                        status.first_unsupported = Some(format!(
                            "{} / {} / {}: {error}",
                            row.key.0, row.key.1, step.cell
                        ));
                    }
                }
            }
        }
    }
    forms
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn fb_word_array_move_is_audited_at_its_allocated_instances() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ld-fb.json.gz");
        let mut doc = gx3sim_ir::read_ir(path).unwrap();
        let step = doc
            .rows
            .iter_mut()
            .flat_map(|row| &mut row.instructions)
            .find(|step| step.ld_operation == "MOV")
            .unwrap();
        step.operands[0].operand = "D0".into();
        step.operands[1].operand = "_lid/2/3".into();
        let raw = Step::compile(step, 0, &doc.labels);
        assert!(raw.is_err());
        let audit = ld_instruction_status(&doc);
        let form = audit
            .iter()
            .find(|((key, _), _)| key == "data/MOV/MOV//a/A16,A16")
            .unwrap()
            .1;
        assert_eq!((form.executable, form.unsupported), (1, 0));
    }
}
