//! The `schedule` field: a Buildkite cronline.
//!
//! Buildkite cronlines are crontab with extensions (`L`, `%` modulo, day and month
//! names, a trailing time zone) that only apply to the day-of-month, month and
//! day-of-week fields. Only the minute and hour fields are parsed here: enough to
//! enforce Buildkite's 10-minute minimum interval without rejecting those extensions.
//! The time zone's shape is checked too, which catches cronlines with a seconds field.
//! See <https://buildkite.com/docs/pipelines/configure/workflows/scheduled-builds>.

use std::collections::BTreeSet;

use syn::parse::ParseStream;
use syn::{Error, LitStr};

const PREDEFINED: &[&str] = &[
    "@hourly",
    "@daily",
    "@midnight",
    "@weekly",
    "@monthly",
    "@yearly",
];

const MIN_INTERVAL_MINUTES: u32 = 10;
const MINUTES_PER_DAY: u32 = 24 * 60;

/// Parses and validates a cronline, trimming surrounding whitespace.
pub(super) fn parse(input: ParseStream) -> syn::Result<LitStr> {
    let lit: LitStr = input.parse()?;
    let cronline = lit.value();
    validate(&cronline).map_err(|e| {
        Error::new(
            lit.span(),
            format!("invalid cron schedule `{cronline}`: {e}"),
        )
    })?;
    Ok(LitStr::new(cronline.trim(), lit.span()))
}

fn validate(cronline: &str) -> Result<(), String> {
    let cronline = cronline.trim();
    if cronline.starts_with('@') {
        return validate_predefined(cronline);
    }
    reject_random_operator(cronline)?;
    let (minute, hour) = minute_and_hour(cronline)?;
    check_interval(minute, hour)
}

fn validate_predefined(cronline: &str) -> Result<(), String> {
    if PREDEFINED.contains(&cronline) {
        return Ok(());
    }
    Err(format!(
        "unknown predefined interval `{cronline}`, expected one of {}",
        PREDEFINED.join(", ")
    ))
}

fn reject_random_operator(cronline: &str) -> Result<(), String> {
    if cronline.contains('~') {
        return Err("the `~` random-value operator is not supported by Buildkite".to_string());
    }
    Ok(())
}

/// The minute and hour fields of a 5-field cronline with an optional time zone.
fn minute_and_hour(cronline: &str) -> Result<(&str, &str), String> {
    let fields: Vec<&str> = cronline.split_whitespace().collect();
    match fields.as_slice() {
        [minute, hour, _, _, _] => Ok((minute, hour)),
        [minute, hour, _, _, _, zone] => check_time_zone(zone).map(|()| (*minute, *hour)),
        _ => Err(format!(
            "expected 5 fields (minute hour day-of-month month day-of-week) and an optional time zone, got {}",
            fields.len()
        )),
    }
}

/// Checks the shape only, not that the zone exists. Without it, a 6-field cronline with
/// a leading seconds field would pass, its day-of-week read as a time zone.
fn check_time_zone(zone: &str) -> Result<(), String> {
    if is_utc_offset(zone) || is_zone_name(zone) {
        return Ok(());
    }
    Err(format!(
        "`{zone}` is not a time zone: expected a name like `Europe/Berlin` or an offset like `+01:00` (cronlines have no seconds field)"
    ))
}

/// `+HH:MM` or `-HH:MM`.
fn is_utc_offset(zone: &str) -> bool {
    match zone.as_bytes() {
        [b'+' | b'-', h1, h2, b':', m1, m2] => [h1, h2, m1, m2].iter().all(|b| b.is_ascii_digit()),
        _ => false,
    }
}

/// An IANA-style name such as `UTC`, `America/Vancouver` or `Etc/GMT+1`.
fn is_zone_name(zone: &str) -> bool {
    let allowed = |c: char| c.is_ascii_alphanumeric() || "_/+.-".contains(c);
    zone.starts_with(|c: char| c.is_ascii_alphabetic()) && zone.chars().all(allowed)
}

fn check_interval(minute: &str, hour: &str) -> Result<(), String> {
    let gap = min_gap_minutes(&run_times(minute, hour)?);
    if gap >= MIN_INTERVAL_MINUTES {
        return Ok(());
    }
    Err(format!(
        "runs {gap} minute(s) apart, but Buildkite does not support intervals under {MIN_INTERVAL_MINUTES} minutes"
    ))
}

const MINUTES: Bounds = Bounds { min: 0, max: 59 };
const HOURS: Bounds = Bounds { min: 0, max: 23 };

/// Inclusive range of values a cron field accepts.
#[derive(Clone, Copy)]
struct Bounds {
    min: u32,
    max: u32,
}

impl Bounds {
    /// Parses `*`, `N`, `N-M`, each with an optional `/step`, separated by commas.
    fn parse(self, field: &str) -> Result<BTreeSet<u32>, String> {
        let mut values = BTreeSet::new();
        for item in field.split(',') {
            values.extend(self.parse_item(item)?);
        }
        Ok(values)
    }

    fn parse_item(self, item: &str) -> Result<impl Iterator<Item = u32>, String> {
        let (range, step) = split_step(item)?;
        let (start, end) = self.parse_range(range, step.is_some())?;
        if start > end {
            return Err(format!("range {start}-{end} is reversed"));
        }
        Ok((start..=end).step_by(step.unwrap_or(1) as usize))
    }

    fn parse_range(self, range: &str, stepped: bool) -> Result<(u32, u32), String> {
        match (range, range.split_once('-')) {
            ("*", _) => Ok((self.min, self.max)),
            (_, Some((start, end))) => Ok((self.number(start)?, self.number(end)?)),
            // `N/step` runs from N to the end of the range, as in cron.
            (single, None) if stepped => Ok((self.number(single)?, self.max)),
            (single, None) => self.number(single).map(|n| (n, n)),
        }
    }

    fn number(self, text: &str) -> Result<u32, String> {
        let value = parse_digits(text).ok_or_else(|| format!("`{text}` is not a number"))?;
        if (self.min..=self.max).contains(&value) {
            return Ok(value);
        }
        Err(format!("{value} is outside {}-{}", self.min, self.max))
    }
}

/// Splits `range/step` into the range and its step, if any.
fn split_step(item: &str) -> Result<(&str, Option<u32>), String> {
    let Some((range, step)) = item.split_once('/') else {
        return Ok((item, None));
    };
    let step = parse_digits(step).ok_or_else(|| format!("`{step}` is not a step"))?;
    if step == 0 {
        return Err("step must be at least 1".to_string());
    }
    Ok((range, Some(step)))
}

/// Unsigned decimal digits only: `u32::from_str` also accepts a leading `+`, which
/// Buildkite rejects.
fn parse_digits(text: &str) -> Option<u32> {
    let digits = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    digits.then(|| text.parse().ok()).flatten()
}

/// Minutes since midnight of each run in a day, in order.
fn run_times(minute: &str, hour: &str) -> Result<Vec<u32>, String> {
    let minutes = MINUTES
        .parse(minute)
        .map_err(|e| format!("minute field `{minute}`: {e}"))?;
    let hours = HOURS
        .parse(hour)
        .map_err(|e| format!("hour field `{hour}`: {e}"))?;
    let at = |&hour: &u32| minutes.iter().map(move |minute| hour * 60 + minute);
    Ok(hours.iter().flat_map(at).collect())
}

/// Smallest gap between consecutive runs. The gap across midnight is always counted,
/// so a schedule whose days are not consecutive is checked conservatively.
fn min_gap_minutes(times: &[u32]) -> u32 {
    let consecutive = times.windows(2).filter_map(|pair| match pair {
        [earlier, later] => Some(later - earlier),
        _ => None,
    });
    let gaps = consecutive.chain(gap_across_midnight(times));
    gaps.min().unwrap_or(MINUTES_PER_DAY)
}

fn gap_across_midnight(times: &[u32]) -> Option<u32> {
    let (first, last) = times.first().zip(times.last())?;
    Some(first + MINUTES_PER_DAY - last)
}

#[cfg(test)]
mod tests {
    use super::validate;

    #[test]
    fn accepts_buildkite_cronlines() {
        for cronline in [
            "*/10 * * * *",
            "0 7 * * 1-5",
            "5/15 * * * *",
            "0,30 */4 * * *",
            "0 8 * * * America/Vancouver",
            "0 8 * * * Etc/GMT+1",
            "0 8 * * * UTC",
            "0 0 */2 * * +01:00",
            "0 0 */2 * * -05:30",
            "0 0 L * *",
            "0 0 * * 0%3+1",
            "0 16 * * SUN",
            "@hourly",
            "@yearly",
        ] {
            assert_eq!(validate(cronline), Ok(()), "{cronline}");
        }
    }

    #[test]
    fn rejects_intervals_under_ten_minutes() {
        for cronline in [
            "* * * * *",
            "*/5 * * * *",
            "0-9 3 * * *",
            // 00:55 then 01:00.
            "0,55 * * * *",
            // 23:55 then 00:00 the next day.
            "0,55 0,23 * * *",
        ] {
            let error = validate(cronline).expect_err(cronline);
            assert!(error.contains("under 10 minutes"), "{cronline}: {error}");
        }
    }

    #[test]
    fn rejects_malformed_cronlines() {
        for (cronline, expected) in [
            ("0 7 * *", "expected 5 fields"),
            ("0 7 * * * Europe/Berlin extra", "expected 5 fields"),
            ("60 * * * *", "outside 0-59"),
            ("0 24 * * *", "outside 0-23"),
            ("*/0 * * * *", "at least 1"),
            ("+5 * * * *", "`+5` is not a number"),
            ("*/+10 * * * *", "`+10` is not a step"),
            // A leading seconds field shifts day-of-week into the time zone slot.
            ("0 0 6 * * *", "`*` is not a time zone"),
            ("0 10 * * * 1", "`1` is not a time zone"),
            ("0 0 * * * 1:00", "`1:00` is not a time zone"),
            ("30-10 * * * *", "reversed"),
            ("0 ~ * * *", "`~`"),
            ("@every_minute", "unknown predefined interval"),
        ] {
            let error = validate(cronline).expect_err(cronline);
            assert!(error.contains(expected), "{cronline}: {error}");
        }
    }
}
