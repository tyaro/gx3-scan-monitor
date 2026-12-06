//! Calendar arithmetic for DATE2SEC_U and the CPU clock shared by DATERD
//! and DATEWR. The scan loop supplies simulated
//! elapsed milliseconds; a write replaces whole seconds and leaves the carry.
const EPOCH_YEAR: i32 = 1980;
const END_YEAR: i32 = 2080;
const DAY_SECONDS: u64 = 86_400;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct CpuClock {
    seconds: u64,
    carry_ms: f64,
}

impl CpuClock {
    pub(crate) fn new(words: [i32; 7]) -> Result<Self, String> {
        Ok(Self {
            seconds: seconds_from_words(words)?,
            carry_ms: 0.0,
        })
    }

    pub(crate) fn read(&self) -> [i32; 7] {
        let days = (self.seconds / DAY_SECONDS) as i32;
        let mut date = days;
        let mut year = EPOCH_YEAR;
        while date >= days_in_year(year) {
            date -= days_in_year(year);
            year += 1;
        }
        let mut month = 1;
        while date >= days_in_month(year, month) {
            date -= days_in_month(year, month);
            month += 1;
        }
        let time = (self.seconds % DAY_SECONDS) as i32;
        [
            year,
            month,
            date + 1,
            time / 3600,
            time / 60 % 60,
            time % 60,
            weekday(days),
        ]
    }

    pub(crate) fn write(&mut self, words: [i32; 7]) -> Result<(), String> {
        self.seconds = seconds_from_words(words)?;
        Ok(())
    }

    pub(crate) fn milliseconds(&self) -> i64 {
        self.carry_ms as i64
    }

    pub(crate) fn tick(&mut self, elapsed_ms: f64) -> Result<(), String> {
        if !elapsed_ms.is_finite() || elapsed_ms < 0.0 {
            return Err("clock_out_of_range".into());
        }
        let total = self.carry_ms + elapsed_ms;
        // Python divmod(total, 1000) obtains the quotient from the remainder
        // and rounds it to the nearest integer to correct division roundoff.
        let carry = total % 1000.0;
        let whole = ((total - carry) / 1000.0).round();
        let remaining = days_before_year(END_YEAR) as u64 * DAY_SECONDS - self.seconds;
        if whole >= remaining as f64 {
            return Err("clock_out_of_range".into());
        }
        self.seconds += whole as u64;
        self.carry_ms = carry;
        Ok(())
    }
}

fn weekday(days: i32) -> i32 {
    (days + 2) % 7 // 1980-01-01 was Tuesday (Sunday = 0).
}

fn leap_days_through(year: i32) -> i32 {
    year / 4 - year / 100 + year / 400
}

fn days_before_year(year: i32) -> i32 {
    (year - EPOCH_YEAR) * 365 + leap_days_through(year - 1) - leap_days_through(EPOCH_YEAR - 1)
}

fn days_in_year(year: i32) -> i32 {
    365 + leap_day(year)
}

fn leap_day(year: i32) -> i32 {
    leap_days_through(year) - leap_days_through(year - 1)
}

pub(crate) fn days_in_month(year: i32, month: i32) -> i32 {
    match month {
        2 => 28 + leap_day(year),
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn calendar_seconds(words: [i32; 6], years: std::ops::Range<i32>) -> Option<u64> {
    let [year, month, day, hour, minute, second] = words;
    if !years.contains(&year)
        || !(1..=12).contains(&month)
        || !(1..=days_in_month(year, month)).contains(&day)
        || !(0..24).contains(&hour)
        || !(0..60).contains(&minute)
        || !(0..60).contains(&second)
    {
        return None;
    }
    let days = days_before_year(year) - days_before_year(years.start)
        + (1..month).map(|m| days_in_month(year, m)).sum::<i32>()
        + day
        - 1;
    Some(days as u64 * DAY_SECONDS + (hour * 3600 + minute * 60 + second) as u64)
}

/// DATE2SEC_U counts whole seconds from 2000-01-01 through 2099-12-31.
pub(crate) fn date_to_seconds(words: [i32; 6]) -> Result<u32, String> {
    calendar_seconds(words, 2000..2100)
        .map(|seconds| seconds as u32)
        .ok_or_else(|| "date_out_of_range".into())
}

pub(crate) fn seconds_to_date(seconds: u64) -> [i64; 7] {
    let offset = days_before_year(2000) as u64 * DAY_SECONDS;
    CpuClock {
        seconds: seconds + offset,
        carry_ms: 0.0,
    }
    .read()
    .map(i64::from)
}

fn seconds_from_words(words: [i32; 7]) -> Result<u64, String> {
    let [year, month, day, hour, minute, second, day_of_week] = words;
    let seconds = calendar_seconds(
        [year, month, day, hour, minute, second],
        EPOCH_YEAR..END_YEAR,
    )
    .ok_or("clock_out_of_range")?;
    if !(0..7).contains(&day_of_week) {
        return Err("clock_out_of_range".into());
    }
    if weekday((seconds / DAY_SECONDS) as i32) != day_of_week {
        return Err("clock_weekday_mismatch".into());
    }
    Ok(seconds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date2sec_u_uses_six_calendar_words_and_an_unsigned_result() {
        for (words, seconds) in [
            ([2000, 1, 1, 0, 0, 0], 0),
            ([2000, 2, 29, 0, 0, 0], 59 * 86_400),
            ([2016, 11, 27, 20, 51, 48], 533_595_108),
            ([2099, 12, 31, 23, 59, 59], 3_155_759_999),
        ] {
            assert_eq!(date_to_seconds(words).unwrap(), seconds);
        }
        for words in [
            [1999, 12, 31, 23, 59, 59],
            [2100, 1, 1, 0, 0, 0],
            [2001, 2, 29, 0, 0, 0],
            [2016, 1, 1, 24, 0, 0],
            [2016, 1, 1, 0, -1, 0],
        ] {
            assert_eq!(date_to_seconds(words).unwrap_err(), "date_out_of_range");
        }
    }

    #[test]
    fn rolls_over_leap_days_months_and_weekdays() {
        let mut clock = CpuClock::new([2000, 2, 28, 23, 59, 59, 1]).unwrap();
        clock.tick(1000.0).unwrap();
        assert_eq!(clock.read(), [2000, 2, 29, 0, 0, 0, 2]);
        clock.tick(86_400_000.0).unwrap();
        assert_eq!(clock.read(), [2000, 3, 1, 0, 0, 0, 3]);
        clock.write([2026, 2, 28, 23, 59, 59, 6]).unwrap();
        clock.tick(1000.0).unwrap();
        assert_eq!(clock.read(), [2026, 3, 1, 0, 0, 0, 0]);
    }

    #[test]
    fn write_retains_fractional_scan_time() {
        let mut clock = CpuClock::new([1980, 1, 1, 0, 0, 0, 2]).unwrap();
        clock.tick(999.75).unwrap();
        clock.write([2028, 12, 31, 23, 59, 59, 0]).unwrap();
        clock.tick(0.125).unwrap();
        assert_eq!(clock.read(), [2028, 12, 31, 23, 59, 59, 0]);
        clock.tick(0.125).unwrap();
        assert_eq!(clock.read(), [2029, 1, 1, 0, 0, 0, 1]);
    }

    #[test]
    fn rejects_invalid_clock_before_mutation() {
        let last = [2079, 12, 31, 23, 59, 59, 0];
        let mut clock = CpuClock::new(last).unwrap();
        assert_eq!(
            clock.write([2026, 2, 29, 0, 0, 0, 0]).unwrap_err(),
            "clock_out_of_range"
        );
        assert_eq!(
            clock.write([1980, 1, 1, 0, 0, 0, 1]).unwrap_err(),
            "clock_weekday_mismatch"
        );
        clock.tick(999.5).unwrap();
        assert_eq!(clock.tick(0.5).unwrap_err(), "clock_out_of_range");
        assert_eq!(clock.tick(f64::MAX).unwrap_err(), "clock_out_of_range");
        assert_eq!(clock.read(), last);
        clock.write([1980, 1, 1, 0, 0, 0, 2]).unwrap();
        clock.tick(0.5).unwrap();
        assert_eq!(clock.read(), [1980, 1, 1, 0, 0, 1, 2]);
    }
}
