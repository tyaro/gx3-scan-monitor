//! When the fixed scan and event execution type programs run: the interval and the trigger of
//! "Program Setting" in the CPU parameters.
use super::Result;
use gx3sim_ir::Trigger;
use serde::{Deserialize, Serialize};

/// The execution type of a program in a project, with the trigger where it has one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StoredProgram {
    Standby,
    Scan,
    Initial,
    #[serde(untagged)]
    Triggered(ProgramSetting),
    /// The execution type is known, but not when the program runs: the reason.
    #[serde(untagged)]
    Unreadable { execution_type: &'static str, unreadable: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProgramSetting {
    /// The interval, such as `0.5ms` or `10s`.
    FixedScan(String),
    Event(EventTrigger),
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EventTrigger {
    /// A bit device or a bit of a word device, such as `M50` or `D10.F`.
    BitOn(String),
    Elapsed(String),
    /// Read only to say that it is not supported.
    Interrupt(String),
}

/// One text for each trigger, so that `1000ms` and `1s` compare equal.
impl From<&Trigger> for ProgramSetting {
    fn from(trigger: &Trigger) -> Self {
        let time = |ms: f64| if ms % 1000.0 == 0.0 { format!("{}s", ms / 1000.0) } else { format!("{ms}ms") };
        match trigger {
            Trigger::FixedScan { ms } => Self::FixedScan(time(*ms)),
            Trigger::Elapsed { ms } => Self::Event(EventTrigger::Elapsed(time(*ms))),
            Trigger::BitOn { device, bit } => {
                let device = crate::device::parse(device).map_or_else(|| device.clone(), |own| own.name());
                Self::Event(EventTrigger::BitOn(match bit {
                    Some(bit) => format!("{device}.{bit:X}"),
                    None => device,
                }))
            }
        }
    }
}

impl ProgramSetting {
    pub(crate) fn fixed_scan(&self) -> bool {
        matches!(self, Self::FixedScan(_))
    }

    pub(crate) fn trigger(&self) -> Result<Trigger> {
        match self {
            Self::FixedScan(text) => {
                // Half milliseconds are the unit of the setting.
                let halves = match duration(text)? {
                    (number, false) => number.checked_mul(2).filter(|own| own.is_multiple_of(100)).map(|own| own / 100),
                    (number, true) => whole(number).filter(|own| (1..=60).contains(own)).map(|own| own * 2000),
                };
                halves
                    .filter(|own| (1..=120_000).contains(own))
                    .map(|own| Trigger::FixedScan { ms: own as f64 / 2.0 })
                    .ok_or_else(|| format!("定周期の周期 {text} は、0.5～60000ms（0.5ms単位）か1～60sで指定してください"))
            }
            Self::Event(EventTrigger::Elapsed(text)) => {
                let (number, seconds) = duration(text)?;
                whole(number)
                    .filter(|own| (1..=65535).contains(own))
                    .map(|own| Trigger::Elapsed { ms: (own * if seconds { 1000 } else { 1 }) as f64 })
                    .ok_or_else(|| format!("経過時間 {text} は、1～65535のmsかsで指定してください（小数は使えません）"))
            }
            Self::Event(EventTrigger::BitOn(text)) => bit(text),
            Self::Event(EventTrigger::Interrupt(text)) => {
                Err(format!("割込みポインタ（{text}）で起動するイベントは未対応です（試走に割込みの発生元がありません）"))
            }
        }
    }
}

fn whole(hundredths: u64) -> Option<u64> {
    hundredths.is_multiple_of(100).then_some(hundredths / 100)
}

/// Hundredths of the unit, and whether the unit is the second.
fn duration(text: &str) -> Result<(u64, bool)> {
    let invalid = || format!("時間 {text:?} は 10ms か 5s の形で指定してください");
    let (number, seconds) = match text.strip_suffix("ms") {
        Some(number) => (number, false),
        None => (text.strip_suffix('s').ok_or_else(invalid)?, true),
    };
    let (units, part) = number.split_once('.').unwrap_or((number, "0"));
    let digits = |text: &str, most: usize| {
        (1..=most).contains(&text.len()) && text.bytes().all(|own| own.is_ascii_digit())
    };
    if !digits(units, 9) || !digits(part, 2) {
        return Err(invalid());
    }
    let units: u64 = units.parse().map_err(|_| invalid())?;
    let hundredths: u64 = format!("{part:0<2}").parse().map_err(|_| invalid())?;
    Ok((units * 100 + hundredths, seconds))
}

fn bit(text: &str) -> Result<Trigger> {
    let name = text.to_ascii_uppercase();
    let (device, number) = match name.split_once('.') {
        Some((device, number)) => (device, Some(number)),
        None => (name.as_str(), None),
    };
    let known = crate::device::parse(device).filter(|own| match number {
        None => matches!(own.area, "X" | "DX" | "Y" | "M" | "L" | "F" | "SM" | "B" | "SB"),
        Some(_) => matches!(own.area, "D" | "SD" | "W" | "SW" | "R" | "ZR"),
    });
    let bit = match number.map(|number| (number.len(), u8::from_str_radix(number, 16))) {
        None => Some(None),
        Some((1, Ok(bit))) => Some(Some(bit)),
        Some(_) => None,
    };
    match (known, bit) {
        (Some(_), Some(bit)) => Ok(Trigger::BitOn { device: device.into(), bit }),
        _ => Err(format!("起動の条件 {text} は、M50 のようなビットデバイスか、D10.F のようなワードデバイスのビットで指定してください")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Result<Trigger> {
        serde_json::from_str::<ProgramSetting>(text).map_err(|error| error.to_string())?.trigger()
    }

    #[test]
    fn intervals_and_triggers_keep_the_limits_of_the_cpu() {
        for (text, ms) in [("0.5ms", 0.5), ("10ms", 10.0), ("60000ms", 60000.0), ("1s", 1000.0), ("60s", 60000.0)] {
            assert_eq!(read(&format!(r#"{{"fixed_scan":"{text}"}}"#)), Ok(Trigger::FixedScan { ms }));
        }
        for text in ["0ms", "0.4ms", "0.25ms", "60000.5ms", "0s", "61s", "1.5s", "10", "ms", "-1ms", "+1ms", "1e3ms", "10 ms", "1.ms"] {
            assert!(read(&format!(r#"{{"fixed_scan":"{text}"}}"#)).is_err(), "{text}");
        }
        for (text, ms) in [("1ms", 1.0), ("65535ms", 65535.0), ("65535s", 65_535_000.0)] {
            assert_eq!(read(&format!(r#"{{"event":{{"elapsed":"{text}"}}}}"#)), Ok(Trigger::Elapsed { ms }));
        }
        for text in ["0ms", "0.5ms", "65536ms", "65536s"] {
            assert!(read(&format!(r#"{{"event":{{"elapsed":"{text}"}}}}"#)).is_err(), "{text}");
        }
        for (text, device, bit) in [("m50", "M50", None), ("X1F", "X1F", None), ("D10.F", "D10", Some(15)), ("W1A.0", "W1A", Some(0))] {
            assert_eq!(read(&format!(r#"{{"event":{{"bit_on":"{text}"}}}}"#)), Ok(Trigger::BitOn { device: device.into(), bit }));
        }
        for text in ["D10", "M50.1", "D10.10", "D10.G", "D10.+", "Z0.1", "T0", "Start", ""] {
            assert!(read(&format!(r#"{{"event":{{"bit_on":"{text}"}}}}"#)).is_err(), "{text}");
        }
        assert!(read(r#"{"event":{"interrupt":"I50"}}"#).unwrap_err().contains("割込みポインタ"));
        assert!(read(r#"{"event":{"timer":"1s"}}"#).is_err());
    }
}
