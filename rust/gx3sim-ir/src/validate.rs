use super::*;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::Hash;

fn check(ok: bool, error: &str) -> Result<(), String> {
    if ok {
        Ok(())
    } else {
        Err(error.to_owned())
    }
}

fn unique<T: Eq + Hash>(keys: impl IntoIterator<Item = T>) -> bool {
    let mut seen = HashSet::new();
    keys.into_iter().all(|key| seen.insert(key))
}

fn known_model(version: &str) -> bool {
    if let Some(family) = version
        .strip_prefix("ld-")
        .and_then(|s| s.strip_suffix("-provisional-1"))
    {
        return matches!(
            family,
            "contacts"
                | "cpu-compare-output"
                | "r08p-transfer-clock"
                | "r08p-program-control"
                | "r08p-pid"
                | "r08p-registers"
                | "r08p-redundancy"
                | "r08en-misc"
                | "r08en-sort-table"
                | "r08en-database"
                | "cpu-range"
                | "application-probe"
                | "r08p-scaling"
                | "cpu-real"
                | "cpu-data"
                | "r08p-conversion"
                | "r08p-block"
                | "r08p-bcd"
                | "r08p-search"
                | "r08en-shift"
                | "r08en-data-extended"
                | "r08en-time"
                | "r08p-sequence-clock"
                | "r08p-pulse-io"
                | "r08p-module-io"
                | "r08p-services"
                | "r08en-file-operations"
                | "r08p-text-conversion"
                | "r08p-string-edit"
                | "r08p-data-functions"
                | "instructions"
                | "blocks"
                | "sfc"
                | "addresses"
                | "timers"
                | "edges"
                | "extensions"
                | "master-control"
                | "jumps"
                | "interrupts"
                | "subroutines"
                | "fb-calls"
                | "invert"
                | "loops"
                | "result-edges"
                | "no-operation"
                | "phase"
                | "stop"
                | "error-display"
                | "words"
                | "clock"
                | "calendar-comparison"
                | "units"
                | "process-arithmetic"
                | "process-control"
                | "process-controller"
                | "process-functions"
                | "process-pid"
                | "process-output"
                | "process-duty"
                | "process-onoff"
                | "process-tag-utilities"
                | "process-selection"
                | "process-power-factor-alarm"
                | "decode-scale"
                | "strings"
                | "file-register"
                | "function-bodies"
        );
    }
    matches!(
        version,
        "fbd-mil-provisional-1"
            | "st-fb-bodies-provisional-1"
            | "st-operators-provisional-1"
            | "st-control-provisional-1"
            | "st-calls-provisional-1"
            | "st-user-functions-provisional-1"
            | "st-constants-provisional-1"
            | "st-empty-provisional-1"
    )
}

impl TrialIr {
    pub fn validate(&self) -> Result<(), String> {
        check(
            matches!(
                (self.format.as_str(), self.version),
                ("gx3reader.ld-trial", 1) | ("gx3reader.trial", 2)
            ),
            "unsupported trial format/version",
        )?;
        let trial = &self.trial;
        check(
            trial.scans > 0 && trial.scan_ms.is_finite() && trial.scan_ms > 0.0,
            "invalid scan count/interval",
        )?;
        check(
            trial.clock == [2026, 11, 26, 12, 0, 0, 4]
                && trial.indeterminate == "stop"
                && matches!(
                    trial.operation_error.as_str(),
                    "skip" | "skip-zero" | "stop"
                ),
            "unsupported trial settings",
        )?;
        for digest in std::iter::once(&self.source.sha256).chain(&self.source.tree_sha256) {
            check(
                digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()),
                "invalid SHA-256",
            )?;
        }
        if self.version == 1 {
            check(
                trial.initial == "zero"
                    && self.initial_state.is_none()
                    && self.fbd.is_none()
                    && self.st.is_none()
                    && self.plcopen.is_none()
                    && self
                        .plan
                        .other_languages
                        .keys()
                        .all(|lang| lang == "LD_nonoperational"),
                "v1 requires LD/zero",
            )?;
        } else {
            self.initial_state
                .as_ref()
                .ok_or("v2 missing initial_state")?
                .validate(trial)?;
        }
        if let Some(ranges) = &self.latch_ranges {
            check(
                matches!(trial.initial.as_str(), "latch" | "latch+labels")
                    && ranges.iter().all(|range| {
                        matches!(range.area.as_str(), "B" | "D" | "W" | "ZR")
                            && u64::from(range.start) < range.end
                            && range.end <= u64::from(u32::MAX) + 1
                    }),
                "invalid latch ranges",
            )?;
        }
        if let Some(limits) = &self.timer_limits {
            for value in [&limits.low_speed_ms, &limits.high_speed_ms, &limits.long_ms] {
                check(
                    value
                        .parse::<f64>()
                        .is_ok_and(|v| v.is_finite() && v >= 0.0),
                    "invalid timer interval",
                )?;
            }
        }
        if let Some(units) = &self.units {
            check(
                unique(units.iter().map(|(number, _)| number)),
                "duplicate unit number",
            )?;
        }
        // A plain label, or a member reached from it through structures and elements of arrays of them.
        // The kind and the dimensions of what the key names.
        let shape = |key: &str| {
            let path = crate::alias::label_path(key)?;
            let (leaf, owners) = path.split_last()?;
            let named = |(id, element): &crate::alias::PathStep| {
                let (kind, dims) = self.labels.declarations.get(*id)?;
                match (element, dims.as_slice()) {
                    (None, dims) => Some((*kind, dims)),
                    (Some(at), [(first, count)]) => i64::from(*at)
                        .checked_sub(*first)
                        .is_some_and(|at| (0..*count).contains(&at))
                        .then_some((*kind, &[][..])),
                    _ => None,
                }
            };
            (crate::alias::label_path_key(&path) == key
                && owners.iter().all(|step| named(step).is_some_and(|(kind, dims)| kind == Some(99) && dims.is_empty())))
            .then(|| named(leaf))?
        };
        for (key, (area, address)) in &self.label_device_aliases {
            if !shape(key).is_some_and(|(kind, dims)| crate::valid_dimensions_device_alias(area, kind, dims, *address)) {
                return Err(format!("invalid label device alias: {key} -> {area}"));
            }
            let size = self.assigned_string_sizes.get(key);
            let is_string = shape(key).is_some_and(|(kind, _)| kind == Some(9));
            if is_string != size.is_some() || size.is_some_and(|size| !crate::valid_string_device_alias(*address, *size)) {
                return Err(format!("invalid size of an assigned STRING: {key}"));
            }
        }
        if let Some(key) = self.assigned_string_sizes.keys().find(|key| !self.label_device_aliases.contains_key(*key)) {
            return Err(format!("size of a STRING without a device: {key}"));
        }
        if let Some((key, _)) = self.short_strings.iter().flatten().find(|(_, size)| !(1..crate::SHORT_STRING).contains(*size)) {
            return Err(format!("invalid size of a short STRING: {key}"));
        }
        for (key, (area, _, bit)) in &self.label_bit_aliases {
            if !shape(key).is_some_and(|(kind, dims)| crate::alias::valid_bit_alias(area, kind, dims, *bit)) {
                return Err(format!("invalid label bit alias: {key} -> {area}"));
            }
        }
        for item in &trial.timed_inputs {
            check(
                item.start_ms.is_finite() && item.start_ms >= 0.0,
                "invalid input start_ms",
            )?;
        }
        for input in trial
            .inputs
            .iter()
            .chain(trial.timed_inputs.iter().map(|timed| &timed.input))
        {
            input.validate()?;
        }
        self.validate_program()
    }

    fn validate_program(&self) -> Result<(), String> {
        let mut rows = HashMap::new();
        let mut versions = BTreeSet::new();
        for row in &self.rows {
            check(rows.insert(&row.key, row).is_none(), "duplicate LD row")?;
            if let Some(stop) = &row.stop {
                check(stop == "ld_row_unavailable", "invalid unavailable row")?;
            }
            for step in &row.instructions {
                check(
                    matches!(step.kind.as_str(), "branch" | "data"),
                    "unsupported instruction kind",
                )?;
                match &step.model {
                    ModelBinding::Bound { version, .. } => {
                        versions.insert(version.as_str());
                    }
                    ModelBinding::Stop { stop } => {
                        check(stop == "unregistered_form", "invalid instruction stop")?
                    }
                }
            }
            if let Some(call) = &row.call {
                check(
                    self.version == 2 && self.fbd.is_some(),
                    "missing FB/FC execution information",
                )?;
                check(
                    call.segments
                        .iter()
                        .filter(|segment| segment.kind == "call")
                        .count()
                        == 1,
                    "invalid FB/FC call segments",
                )?;
                for segment in &call.segments {
                    check(
                        segment.kind.ends_with("_grid") == segment.grid.is_some(),
                        "invalid FB/FC call grid",
                    )?;
                    if let Some(grid) = &segment.grid {
                        for step in grid {
                            if let ModelBinding::Bound { version, .. } = &step.model {
                                versions.insert(version.as_str());
                            }
                        }
                    }
                }
            }
        }
        check(!self.plan.sheets.is_empty(), "empty trial plan")?;
        check(
            self.plan.initial.iter().all(|name| {
                self.plan.sheets.iter().any(|sheet| sheet.program_name.as_ref() == Some(name))
                    && !self.plan.standby_ld.contains(name)
            }) && (self.plan.initial.is_empty() || self.sfc.is_none()),
            "invalid initial execution program",
        )?;
        check(
            self.plan.triggers.iter().all(|(name, trigger)| {
                self.plan.sheets.iter().any(|sheet| sheet.program_name.as_ref() == Some(name))
                    && !self.plan.initial.contains(name)
                    && !self.plan.standby_ld.contains(name)
                    && match trigger {
                        crate::Trigger::FixedScan { ms } => (0.5..=60_000.0).contains(ms) && (ms * 2.0).fract() == 0.0,
                        crate::Trigger::Elapsed { ms } => (1.0..=65_535_000.0).contains(ms),
                        crate::Trigger::BitOn { bit, .. } => bit.is_none_or(|bit| bit < 16),
                    }
            }) && (self.plan.triggers.is_empty() || self.sfc.is_none()),
            "invalid fixed scan or event execution program",
        )?;
        check(
            unique(self.plan.sheets.iter().map(|s| (&s.language, &s.key))),
            "duplicate planned sheet",
        )?;
        if let Some(sheets) = &self.plcopen {
            check(
                self.fbd.is_none()
                    && self.st.is_none()
                    && self.sfc.is_none()
                    && self.rows.is_empty()
                    && self.subroutines.is_none()
                    && self.model_versions.is_empty()
                    && sheets.len() == self.plan.sheets.len()
                    && sheets.iter().zip(&self.plan.sheets).all(|(source, plan)| {
                        source.key == plan.key && matches!(plan.language.as_str(), "ST" | "LD" | "FBD")
                    }),
                "invalid PLCopen XML plan",
            )?;
            return Ok(());
        }
        let mut blocks = HashMap::new();
        for sheet in &self.plan.sheets {
            match sheet.language.as_str() {
                "LD" => {
                    check(rows.contains_key(&sheet.key), "missing planned LD row")?;
                    let body = blocks
                        .entry((sheet.program_position, sheet.block_position))
                        .or_insert(&sheet.key.0);
                    check(*body == &sheet.key.0, "different LD bodies in one block")?;
                }
                "ST" if self.st.is_some() => (),
                "FBD" if self.fbd.is_some() => (),
                _ => {
                    return Err(format!(
                        "missing or unsupported sheet language {}",
                        sheet.language
                    ));
                }
            }
        }
        if let Some(subroutines) = &self.subroutines {
            check(
                unique(subroutines.targets.iter().map(|t| (&t.program, &t.pointer))),
                "duplicate subroutine target",
            )?;
            for target in &subroutines.targets {
                check(
                    target.stop.is_some() != target.row.is_some(),
                    "invalid subroutine binding",
                )?;
                if let Some(key) = &target.row {
                    check(
                        rows.get(key).is_some_and(|r| r.stop.is_none()),
                        "missing subroutine target row",
                    )?;
                }
            }
        }
        if let Some(fbd) = &self.fbd {
            fbd.validate(&self.plan, &rows)?;
            versions.extend(fbd.model_versions.iter().map(String::as_str));
        }
        if let Some(st) = &self.st {
            crate::st::validate_program(st, &self.plan)?;
            versions.insert(crate::st::BODY_VERSION);
        }
        for version in &versions {
            if !known_model(version) {
                return Err(format!("unsupported model version {version}"));
            }
        }
        check(
            versions
                .into_iter()
                .eq(self.model_versions.iter().map(String::as_str)),
            "model_versions differs from the bindings",
        )
    }
}

impl Input {
    fn validate(&self) -> Result<(), String> {
        use InputValue::*;
        let ok = match self.type_code.as_str() {
            "Abl" => matches!(self.value, Bool(_) | Integer(0 | 1) | Follow { .. }),
            "A16s" | "A32s" | "A16" | "A16u" | "A32u" | "A32" => matches!(self.value, Integer(_)),
            "Ar32" | "Ar64" => matches!(self.value, Integer(_) | Real(_)),
            _ => false,
        };
        check(ok, "input value and type differ")
    }
}

// Ranges are ordered within an area. Run lengths are bounded by their actual
// stored cells; sparse addresses do not allocate gaps.
fn check_runs<T>(runs: &[Run<T>], valid_areas: &[&str]) -> Result<(), String> {
    let mut ends = HashMap::new();
    for (area, start, values) in runs {
        let end = u64::from(*start) + values.len() as u64;
        let previous_end = ends.insert(area, end).unwrap_or(0);
        check(
            valid_areas.contains(&area.as_str())
                && !values.is_empty()
                && u64::from(*start) >= previous_end
                && end <= u64::from(u32::MAX) + 1,
            "invalid or overlapping initial memory range",
        )?;
    }
    Ok(())
}

impl InitialState {
    fn validate(&self, trial: &Trial) -> Result<(), String> {
        let mode = trial.initial.as_str();
        check(
            matches!(mode, "zero" | "dm" | "dm+labels" | "latch" | "latch+labels"),
            "invalid initial mode",
        )?;
        check_runs(&self.words, &["D", "SD", "R", "ZR", "W", "SW", "Z"])?;
        check_runs(&self.bits, &["X", "Y", "M", "L", "F", "V", "B", "SB", "SM"])?;
        check(
            mode != "zero" || self.words.is_empty(),
            "saved words in zero mode",
        )?;
        let mut control_system = false;
        for (area, start, values) in &self.bits {
            if !mode.starts_with("latch") {
                check(
                    area == "SM" && *start == 1634 && values.as_slice() == [true],
                    "saved bits require a latch initial mode",
                )?;
            }
            if area == "SM" {
                let range = u64::from(*start)..u64::from(*start) + values.len() as u64;
                if let Some(number) = (400..=403).chain(409..=413).find(|n| range.contains(n)) {
                    return Err(format!("cannot initialize SM{number}"));
                }
                if range.contains(&1634) {
                    control_system = values[(1634 - *start) as usize];
                }
            }
        }
        check(
            control_system == trial.control_system,
            "inconsistent SM1634",
        )?;
        check(
            mode.ends_with("+labels") == self.labels.is_some(),
            "inconsistent initial labels",
        )?;
        if let Some(labels) = &self.labels {
            let individuals: HashSet<_> = labels.individual.iter().map(|(key, _)| key).collect();
            check(
                unique(labels.declarations.iter().map(|(key, _)| key))
                    && individuals.len() == labels.individual.len()
                    && unique(&labels.ambiguous)
                    && unique(&labels.device_assigned)
                    && labels
                        .ambiguous
                        .iter()
                        .all(|key| !individuals.contains(key)),
                "duplicate initial label binding",
            )?;
        }
        check(
            self.timers.is_empty() || mode.starts_with("dm"),
            "timer presets require dm",
        )?;
        check(
            unique(self.timers.iter().map(|(name, _, _)| name)),
            "duplicate timer preset",
        )?;
        for (name, current, setting) in &self.timers {
            let number = name.strip_prefix('T').and_then(|s| s.parse::<u32>().ok());
            check(
                number.is_some_and(|n| *name == format!("T{n}")) && *current <= 32767,
                "invalid timer preset",
            )?;
            if let Some(TimerSetting::Operand(operand, code)) = setting {
                check(
                    !operand.is_empty() && code == "A16",
                    "invalid timer setting operand",
                )?;
            }
        }
        Ok(())
    }
}
