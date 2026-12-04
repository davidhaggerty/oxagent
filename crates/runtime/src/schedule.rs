use std::collections::BTreeSet;

use chrono::{DateTime, Datelike, Timelike, Utc};
use shared::error::{Error, Result};

#[derive(Clone)]
struct Matcher(BTreeSet<u32>);

impl Matcher {
    fn parse(field: &str, min: u32, max: u32, weekday: bool) -> Result<Self> {
        if field == "*" {
            return Ok(Self((min..=max).collect()));
        }
        let mut values = BTreeSet::new();
        for part in field.split(',') {
            let (range, step) = part
                .split_once('/')
                .map(|(range, step)| {
                    (
                        range,
                        step.parse::<u32>()
                            .map_err(|_| Error::Gateway("Invalid cron step".into())),
                    )
                })
                .unwrap_or((part, Ok(1)));
            let step = step?;
            if step == 0 {
                return Err(Error::Gateway("Cron step cannot be 0".into()));
            }
            let (start, end) = if range == "*" {
                (min, max)
            } else if let Some((start, end)) = range.split_once('-') {
                (
                    value(start, min, max, weekday)?,
                    value(end, min, max, weekday)?,
                )
            } else {
                let value = value(range, min, max, weekday)?;
                (value, value)
            };
            if start > end {
                return Err(Error::Gateway("Invalid cron range".into()));
            }
            let mut current = start;
            while current <= end {
                values.insert(current);
                let Some(next) = current.checked_add(step) else {
                    break;
                };
                current = next;
            }
        }
        if values.is_empty() {
            return Err(Error::Gateway("Cron field resolved to no values".into()));
        }
        Ok(Self(values))
    }

    fn matches(&self, value: u32) -> bool {
        self.0.contains(&value)
    }
}

fn value(raw: &str, min: u32, max: u32, weekday: bool) -> Result<u32> {
    let raw = raw.to_ascii_lowercase();
    let parsed = if weekday {
        match raw.as_str() {
            "sun" => 0,
            "mon" => 1,
            "tue" | "tues" => 2,
            "wed" => 3,
            "thu" | "thur" | "thurs" => 4,
            "fri" => 5,
            "sat" => 6,
            _ => raw
                .parse()
                .map_err(|_| Error::Gateway("Invalid cron weekday".into()))?,
        }
    } else {
        raw.parse()
            .map_err(|_| Error::Gateway("Invalid cron value".into()))?
    };
    if parsed < min || parsed > max {
        return Err(Error::Gateway("Cron value outside range".into()));
    }
    Ok(parsed)
}

pub fn next_scheduled_time(expression: &str, after: DateTime<Utc>) -> Result<DateTime<Utc>> {
    let fields = expression.split_whitespace().collect::<Vec<_>>();
    if fields.len() != 5 {
        return Err(Error::Gateway(
            "Invalid schedule: expected 5 cron fields".into(),
        ));
    }
    let minute = Matcher::parse(fields[0], 0, 59, false)?;
    let hour = Matcher::parse(fields[1], 0, 23, false)?;
    let day = Matcher::parse(fields[2], 1, 31, false)?;
    let month = Matcher::parse(fields[3], 1, 12, false)?;
    let weekday = Matcher::parse(fields[4], 0, 7, true)?;
    let mut current = after
        .with_second(0)
        .and_then(|value| value.with_nanosecond(0))
        .unwrap_or(after)
        + chrono::Duration::minutes(1);
    let deadline = after + chrono::Duration::days(366);
    while current <= deadline {
        let day_of_week = current.weekday().num_days_from_sunday();
        if minute.matches(current.minute())
            && hour.matches(current.hour())
            && day.matches(current.day())
            && month.matches(current.month())
            && (weekday.matches(day_of_week) || (day_of_week == 0 && weekday.matches(7)))
        {
            return Ok(current);
        }
        current += chrono::Duration::minutes(1);
    }
    Err(Error::Gateway("Unable to find next scheduled run".into()))
}

pub fn validate_schedule_expression(expression: &str) -> Result<()> {
    let fields = expression.split_whitespace().collect::<Vec<_>>();
    if fields.len() != 5 {
        return Err(Error::Gateway(
            "Invalid schedule: expected 5 cron fields".into(),
        ));
    }
    Matcher::parse(fields[0], 0, 59, false)?;
    Matcher::parse(fields[1], 0, 23, false)?;
    Matcher::parse(fields[2], 1, 31, false)?;
    Matcher::parse(fields[3], 1, 12, false)?;
    Matcher::parse(fields[4], 0, 7, true)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn next_time_supports_steps_and_weekdays() {
        let after = Utc.with_ymd_and_hms(2026, 4, 3, 9, 7, 0).unwrap();
        assert_eq!(
            next_scheduled_time("*/15 * * * *", after).unwrap(),
            Utc.with_ymd_and_hms(2026, 4, 3, 9, 15, 0).unwrap()
        );
        let after = Utc.with_ymd_and_hms(2026, 4, 3, 23, 0, 0).unwrap();
        assert_eq!(
            next_scheduled_time("30 8 * * mon-fri", after).unwrap(),
            Utc.with_ymd_and_hms(2026, 4, 6, 8, 30, 0).unwrap()
        );
    }

    #[test]
    fn invalid_schedule_is_rejected() {
        assert!(validate_schedule_expression("0 0 *").is_err());
        assert!(validate_schedule_expression("0 0 * * nope").is_err());
    }
}
