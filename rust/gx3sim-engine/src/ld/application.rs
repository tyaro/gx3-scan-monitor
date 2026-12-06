//! Route self-contained application instruction families by their registered model.
use super::{
    calendar_clock, cpu_pid, database, misc_extended, module_io, pulse_io, redundancy, registers,
    sequence_clock, service, sfc, sort, standalone_pid, LabelShapes, Op, Result,
};
use gx3sim_ir::Instruction;

type Prepared = (Op, &'static str, &'static str, bool);

pub(super) fn compile(
    i: &Instruction,
    types: &[&str],
    labels: &LabelShapes,
    name: &str,
    version: &str,
    bad: &impl Fn() -> String,
) -> Result<Option<Prepared>> {
    if i.kind != "data" {
        return Ok(None);
    }
    let pulse = i.condition == "p";
    if version == "ld-sfc-provisional-1" {
        let (op, model) = sfc::Operation::compile(i, types, labels)?;
        return Ok(Some((
            Op::Sfc(Box::new(op)),
            model,
            "ld-sfc-provisional-1",
            pulse,
        )));
    }
    if i.ld_category != "cl" {
        return Ok(None);
    }
    let prepared = match name {
        "cpu_module_io" if matches!(i.condition.as_str(), "a" | "p") => (
            Op::ModuleIo(
                Box::new(module_io::Operation::compile(i, types, labels)?),
                pulse,
            ),
            "cpu_module_io",
            "ld-r08p-module-io-provisional-1",
            pulse,
        ),
        "cpu_timing"
            if matches!(
                i.operation.as_str(),
                "S_DATERD" | "S_DATEPlus" | "S_DATEMinus"
            ) =>
        {
            (
                Op::CalendarClock(
                    Box::new(calendar_clock::Clock::compile(i, types, labels)?),
                    pulse,
                ),
                "cpu_timing",
                "ld-r08p-sequence-clock-provisional-1",
                pulse,
            )
        }
        "cpu_timing" if version == "ld-r08p-sequence-clock-provisional-1" => (
            Op::CpuSequenceClock(
                Box::new(sequence_clock::SequenceClock::compile(i, types, labels)?),
                pulse,
            ),
            "cpu_timing",
            "ld-r08p-sequence-clock-provisional-1",
            pulse,
        ),
        "cpu_pulse_io" if i.condition == "a" => (
            Op::CpuPulseIo(Box::new(pulse_io::PulseIo::compile(i, types, labels)?)),
            "cpu_pulse_io",
            "ld-r08p-pulse-io-provisional-1",
            false,
        ),
        "cpu_service" | "cpu_file_operation" => {
            let (op, model, version) =
                service::Service::compile(i, types, labels)?.ok_or_else(bad)?;
            let pulse = pulse || matches!(i.operation.as_str(), "LOGTRG" | "LOGTRGR");
            (Op::CpuService(Box::new(op), pulse), model, version, pulse)
        }
        "cpu_comment_read"
            if i.operation == "COMRD"
                && (i.ld_operation.as_str(), i.condition.as_str())
                    == if pulse {
                        ("COMRDP", "p")
                    } else {
                        ("COMRD", "a")
                    } =>
        {
            (
                Op::Misc(
                    Box::new(misc_extended::Misc::compile(i, types, labels)?),
                    pulse,
                ),
                "cpu_comment_read",
                "ld-r08en-misc-provisional-1",
                pulse,
            )
        }
        "cpu_recording_trigger"
            if i.operation == "DATATRG" && i.ld_operation == "DATATRG" && i.condition == "a" =>
        {
            (
                Op::Misc(
                    Box::new(misc_extended::Misc::compile(i, types, labels)?),
                    false,
                ),
                "cpu_recording_trigger",
                "ld-r08en-misc-provisional-1",
                false,
            )
        }
        "cpu_database" if matches!(i.condition.as_str(), "a" | "p") => (
            Op::Database(
                Box::new(database::Command::compile(i, types, labels)?),
                pulse,
            ),
            "cpu_database",
            "ld-r08en-database-provisional-1",
            pulse,
        ),
        "cpu_data_function" if i.operation == "SORTD" && i.condition == "a" => (
            Op::Sort(Box::new(sort::Sort::compile(i, types, labels)?)),
            "cpu_data_function",
            "ld-r08p-data-functions-provisional-1",
            false,
        ),
        "cpu_sort_table"
            if matches!(i.operation.as_str(), "SORTTBL" | "SORTTBL2") && i.condition == "a" =>
        {
            (
                Op::Sort(Box::new(sort::Sort::compile(i, types, labels)?)),
                "cpu_sort_table",
                "ld-r08en-sort-table-provisional-1",
                false,
            )
        }
        "cpu_standalone_pid"
            if i.operation == "PID"
                && i.ld_operation == "PID"
                && i.condition == "a"
                && types == ["A16", "A16", "A16", "A16"] =>
        {
            (
                Op::StandalonePid(Box::new(standalone_pid::Standalone::compile(i, labels)?)),
                "cpu_standalone_pid",
                "ld-r08en-misc-provisional-1",
                false,
            )
        }
        "cpu_redundancy" => (
            Op::Redundancy(
                Box::new(redundancy::Redundancy::compile(i, types, labels)?),
                pulse,
            ),
            "cpu_redundancy",
            "ld-r08p-redundancy-provisional-1",
            pulse,
        ),
        "cpu_register" => (
            Op::CpuRegister(
                Box::new(registers::Register::compile(i, types, labels)?),
                pulse,
            ),
            "cpu_register",
            "ld-r08p-registers-provisional-1",
            pulse,
        ),
        "cpu_pid" => (
            Op::CpuPid(Box::new(cpu_pid::Pid::compile(i, types, labels)?), pulse),
            "cpu_pid",
            "ld-r08p-pid-provisional-1",
            pulse,
        ),
        _ => return Ok(None),
    };
    Ok(Some(prepared))
}
