//! Persisted Schedule timing and wall-clock recurrence evaluation.

use chrono::{
    DateTime, Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime, SecondsFormat, TimeZone,
    Timelike, Utc,
};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[path = "rust_host_schedule_cron.rs"]
mod cron;
#[path = "rust_host_schedule_rrule.rs"]
mod recurrence;

const MAX_SAFE: u64 = 9_007_199_254_740_991;
const DAY_MS: i64 = 86_400_000;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub(crate) enum Timing {
    After {
        #[serde(rename = "scheduledAt")]
        scheduled_at: String,
        #[serde(rename = "afterSeconds")]
        after_seconds: u64,
    },
    At {
        #[serde(rename = "scheduledAt")]
        scheduled_at: String,
    },
    Every {
        #[serde(rename = "scheduledAt")]
        scheduled_at: String,
        #[serde(rename = "everySeconds")]
        every_seconds: u64,
    },
    Daily {
        #[serde(rename = "scheduledAt")]
        scheduled_at: String,
        time: String,
        #[serde(rename = "timeZone")]
        time_zone: String,
    },
    Weekly {
        #[serde(rename = "scheduledAt")]
        scheduled_at: String,
        time: String,
        #[serde(rename = "timeZone")]
        time_zone: String,
        weekdays: Vec<u32>,
    },
    Cron {
        #[serde(rename = "scheduledAt")]
        scheduled_at: String,
        expression: String,
        #[serde(rename = "timeZone")]
        time_zone: String,
    },
    Rrule {
        #[serde(rename = "scheduledAt")]
        scheduled_at: String,
        rrule: String,
    },
}
impl Timing {
    pub fn scheduled_at(&self) -> &str {
        match self {
            Self::After { scheduled_at, .. }
            | Self::At { scheduled_at }
            | Self::Every { scheduled_at, .. }
            | Self::Daily { scheduled_at, .. }
            | Self::Weekly { scheduled_at, .. }
            | Self::Cron { scheduled_at, .. }
            | Self::Rrule { scheduled_at, .. } => scheduled_at,
        }
    }
    pub fn set_scheduled_at(&mut self, value: String) {
        match self {
            Self::After { scheduled_at, .. }
            | Self::At { scheduled_at }
            | Self::Every { scheduled_at, .. }
            | Self::Daily { scheduled_at, .. }
            | Self::Weekly { scheduled_at, .. }
            | Self::Cron { scheduled_at, .. }
            | Self::Rrule { scheduled_at, .. } => *scheduled_at = value,
        }
    }
    pub fn recurring(&self) -> bool {
        !matches!(self, Self::After { .. } | Self::At { .. })
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Error {
    pub code: &'static str,
    pub message: String,
}
fn invalid(message: impl Into<String>) -> Error {
    Error {
        code: "invalid_rule",
        message: message.into(),
    }
}
fn range() -> Error {
    Error {
        code: "time_out_of_range",
        message: "Time must be representable in UTC years 0001 through 9999.".into(),
    }
}
fn density(message: impl Into<String>) -> Error {
    Error {
        code: "frequency_too_high",
        message: message.into(),
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Occurrence {
    pub occurrence_at: String,
    pub next_scheduled_at: Option<String>,
}

pub(crate) fn utc_string(milliseconds: i64) -> Result<String, Error> {
    let date = DateTime::<Utc>::from_timestamp_millis(milliseconds).ok_or_else(range)?;
    if !(1..=9999).contains(&date.year()) {
        return Err(range());
    }
    Ok(date.to_rfc3339_opts(SecondsFormat::Millis, true))
}
pub(crate) fn parse_utc(text: &str) -> Result<i64, Error> {
    let value = DateTime::parse_from_rfc3339(text)
        .map_err(|_| range())?
        .timestamp_millis();
    if utc_string(value)? != text {
        return Err(invalid(
            "Stored scheduledAt must be canonical millisecond UTC.",
        ));
    }
    Ok(value)
}
fn date(milliseconds: i64) -> Result<DateTime<Utc>, Error> {
    utc_string(milliseconds)?;
    DateTime::from_timestamp_millis(milliseconds).ok_or_else(range)
}
fn zone(text: &str) -> Result<Tz, Error> {
    crate::time_zones::parse(text).map_err(|error| Error {
        code: "invalid_time_zone",
        message: error.to_string(),
    })
}
fn local_instant(zone: Tz, local: NaiveDateTime) -> Option<i64> {
    zone.from_local_datetime(&local)
        .earliest()
        .map(|date| date.timestamp_millis())
        .filter(|value| utc_string(*value).is_ok())
}
fn wall(milliseconds: i64, zone: Tz) -> Result<NaiveDateTime, Error> {
    Ok(date(milliseconds)?.with_timezone(&zone).naive_local())
}
fn parse_time(text: &str) -> Result<NaiveTime, Error> {
    if text.len() < 8
        || text.len() > 12
        || text.as_bytes().get(2) != Some(&b':')
        || text.as_bytes().get(5) != Some(&b':')
        || text.bytes().enumerate().any(|(i, b)| {
            !b.is_ascii_digit() && !matches!((i, b), (2, b':') | (5, b':') | (8, b'.'))
        })
    {
        return Err(invalid(
            "Local time must be HH:mm:ss with optional one-to-three millisecond digits.",
        ));
    }
    if text.len() > 8 && (text.len() == 9 || text.as_bytes().get(8) != Some(&b'.')) {
        return Err(invalid("Invalid local time."));
    }
    let time = NaiveTime::parse_from_str(text, "%H:%M:%S%.f")
        .or_else(|_| NaiveTime::parse_from_str(text, "%H:%M:%S"))
        .map_err(|_| invalid("Invalid local time."))?;
    if time.nanosecond() >= 1_000_000_000 {
        return Err(invalid("Leap-second local times are unsupported."));
    }
    Ok(time)
}
fn object(value: &Value) -> Result<&Map<String, Value>, Error> {
    value
        .as_object()
        .ok_or_else(|| invalid("Timing must be an object."))
}
fn text<'a>(fields: &'a Map<String, Value>, key: &str) -> Result<&'a str, Error> {
    fields
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| invalid(format!("{key} must be a string.")))
}
fn exact(fields: &Map<String, Value>, keys: &[&str]) -> Result<(), Error> {
    if fields.len() != keys.len() || fields.keys().any(|key| !keys.contains(&key.as_str())) {
        return Err(invalid(
            "Timing contains missing, conflicting or unsupported fields.",
        ));
    }
    Ok(())
}
fn seconds(fields: &Map<String, Value>, key: &str, minimum: u64) -> Result<u64, Error> {
    let value = fields
        .get(key)
        .and_then(Value::as_u64)
        .filter(|n| *n >= minimum && *n <= MAX_SAFE)
        .ok_or_else(|| {
            invalid(format!(
                "{key} must be a safe integer of at least {minimum}."
            ))
        })?;
    if key == "every_seconds" && value > MAX_SAFE / 1000 {
        return Err(range());
    }
    Ok(value)
}
fn at(value: &Value) -> Result<i64, Error> {
    if let Some(text) = value.as_str() {
        let bytes = text.as_bytes();
        if bytes.len() < 20
            || bytes.get(4) != Some(&b'-')
            || bytes.get(7) != Some(&b'-')
            || bytes.get(10) != Some(&b'T')
            || bytes.get(13) != Some(&b':')
            || bytes.get(16) != Some(&b':')
        {
            return Err(invalid("at requires a strict offset date-time."));
        }
        let parsed = DateTime::parse_from_rfc3339(text)
            .map_err(|_| invalid("Invalid absolute date-time."))?;
        if parsed.nanosecond() >= 1_000_000_000 || parsed.nanosecond() % 1_000_000 != 0 {
            return Err(invalid("at supports millisecond precision."));
        }
        let suffix = if text.ends_with('Z') {
            text.len() - 1
        } else {
            text.len()
                .checked_sub(6)
                .ok_or_else(|| invalid("Explicit offset required."))?
        };
        let middle = &text[19..suffix];
        if !middle.is_empty()
            && (!middle.starts_with('.')
                || middle.len() < 2
                || middle.len() > 4
                || !middle[1..].bytes().all(|b| b.is_ascii_digit()))
        {
            return Err(invalid("at supports one-to-three fractional digits."));
        }
        return Ok(date(parsed.timestamp_millis())?.timestamp_millis());
    }
    let fields = object(value)?;
    exact(fields, &["date", "time", "time_zone"])?;
    let date_text = text(fields, "date")?;
    if date_text.len() != 10 {
        return Err(invalid("Local date must be YYYY-MM-DD."));
    }
    let day = NaiveDate::parse_from_str(date_text, "%Y-%m-%d")
        .map_err(|_| invalid("Invalid local calendar date."))?;
    if day.format("%Y-%m-%d").to_string() != date_text {
        return Err(invalid("Invalid local calendar date."));
    }
    local_instant(
        zone(text(fields, "time_zone")?)?,
        day.and_time(parse_time(text(fields, "time")?)?),
    )
    .ok_or_else(|| invalid("The requested local date-time does not exist."))
}

fn normalized(input: &Value, anchor: i64, authoring: bool) -> Result<Timing, Error> {
    let fields = object(input)?;
    let kind = text(fields, "kind")?;
    let saved = utc_string(anchor)?;
    exact(
        fields,
        &[
            "kind",
            match kind {
                "after" => "after_seconds",
                "at" => "at",
                "every" => "every_seconds",
                "daily" => "daily",
                "weekly" => "weekly",
                "cron" => "cron",
                "rrule" => "rrule",
                _ => return Err(invalid("Unknown timing kind.")),
            },
        ],
    )?;
    Ok(match kind {
        "after" => Timing::After {
            scheduled_at: saved,
            after_seconds: seconds(fields, "after_seconds", 1)?,
        },
        "at" => Timing::At {
            scheduled_at: utc_string(at(&fields["at"])?)?,
        },
        "every" => Timing::Every {
            scheduled_at: saved,
            every_seconds: seconds(fields, "every_seconds", 60)?,
        },
        "daily" | "weekly" => {
            let local = object(&fields[kind])?;
            exact(
                local,
                if kind == "daily" {
                    &["time", "time_zone"]
                } else {
                    &["time", "time_zone", "weekdays"]
                },
            )?;
            let time = parse_time(text(local, "time")?)?
                .format("%H:%M:%S%.3f")
                .to_string();
            let time_zone = zone(text(local, "time_zone")?)?.name().to_owned();
            if kind == "daily" {
                Timing::Daily {
                    scheduled_at: saved,
                    time,
                    time_zone,
                }
            } else {
                let raw = local["weekdays"].as_array().ok_or_else(|| {
                    invalid("weekdays must be a nonempty unique ISO weekday list.")
                })?;
                let mut weekdays = raw
                    .iter()
                    .map(|v| {
                        v.as_u64()
                            .filter(|n| (1..=7).contains(n))
                            .map(|n| n as u32)
                            .ok_or_else(|| invalid("ISO weekdays must be from 1 through 7."))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                weekdays.sort_unstable();
                if weekdays.is_empty() || weekdays.windows(2).any(|pair| pair[0] == pair[1]) {
                    return Err(invalid("weekdays must be nonempty and unique."));
                }
                Timing::Weekly {
                    scheduled_at: saved,
                    time,
                    time_zone,
                    weekdays,
                }
            }
        }
        "cron" => {
            let cron = object(&fields["cron"])?;
            exact(cron, &["expression", "time_zone"])?;
            let parsed = cron::Rule::parse(text(cron, "expression")?)?;
            let time_zone = zone(text(cron, "time_zone")?)?.name().to_owned();
            Timing::Cron {
                scheduled_at: saved,
                expression: parsed.expression,
                time_zone,
            }
        }
        "rrule" => Timing::Rrule {
            scheduled_at: saved,
            rrule: recurrence::Rule::parse(text(fields, "rrule")?, authoring)?.normalized,
        },
        _ => unreachable!(),
    })
}

pub(crate) fn prepare(input: &Value, now_ms: i64) -> Result<Timing, Error> {
    let mut timing = normalized(input, now_ms, true)?;
    let next = match &timing {
        Timing::After { after_seconds, .. }
        | Timing::Every {
            every_seconds: after_seconds,
            ..
        } => Some(utc_string(
            i64::try_from(*after_seconds)
                .ok()
                .and_then(|n| n.checked_mul(1000))
                .and_then(|delay| now_ms.checked_add(delay))
                .ok_or_else(range)?,
        )?),
        Timing::At { scheduled_at } => Some(scheduled_at.clone()),
        _ => next_after(&timing, now_ms)?,
    }
    .ok_or_else(|| invalid("The timing has no representable future occurrence."))?;
    if parse_utc(&next)? <= now_ms {
        return Err(Error {
            code: "not_future",
            message: "The requested occurrence must be strictly future.".into(),
        });
    }
    timing.set_scheduled_at(next);
    Ok(timing)
}

pub(crate) fn compare_input(timing: &Timing, input: &Value) -> Result<bool, Error> {
    let candidate = normalized(input, parse_utc(timing.scheduled_at())?, false)?;
    Ok(match (timing, &candidate) {
        (
            Timing::After {
                after_seconds: a, ..
            },
            Timing::After {
                after_seconds: b, ..
            },
        ) => a == b,
        (Timing::At { scheduled_at: a }, Timing::At { scheduled_at: b }) => a == b,
        (
            Timing::Every {
                every_seconds: a, ..
            },
            Timing::Every {
                every_seconds: b, ..
            },
        ) => a == b,
        (
            Timing::Daily {
                time: a,
                time_zone: az,
                ..
            },
            Timing::Daily {
                time: b,
                time_zone: bz,
                ..
            },
        ) => a == b && same_zone(az, bz),
        (
            Timing::Weekly {
                time: a,
                time_zone: az,
                weekdays: aw,
                ..
            },
            Timing::Weekly {
                time: b,
                time_zone: bz,
                weekdays: bw,
                ..
            },
        ) => a == b && same_zone(az, bz) && aw == bw,
        (
            Timing::Cron {
                expression: a,
                time_zone: az,
                ..
            },
            Timing::Cron {
                expression: b,
                time_zone: bz,
                ..
            },
        ) => cron::Rule::parse(a)? == cron::Rule::parse(b)? && same_zone(az, bz),
        (Timing::Rrule { rrule: a, .. }, Timing::Rrule { rrule: b, .. }) => {
            recurrence::Rule::parse(a, false)?.equivalent(&recurrence::Rule::parse(b, false)?)
        }
        _ => false,
    })
}
fn same_zone(left: &str, right: &str) -> bool {
    zone(left).ok() == zone(right).ok()
}

pub(crate) fn validate(timing: &Timing) -> Result<(), Error> {
    parse_utc(timing.scheduled_at())?;
    match timing {
        Timing::After { after_seconds, .. } if *after_seconds == 0 || *after_seconds > MAX_SAFE => {
            Err(invalid("Invalid stored afterSeconds."))
        }
        Timing::Every { every_seconds, .. }
            if *every_seconds < 60 || *every_seconds > MAX_SAFE / 1000 =>
        {
            Err(invalid("Invalid stored everySeconds."))
        }
        Timing::Daily {
            time, time_zone, ..
        }
        | Timing::Weekly {
            time, time_zone, ..
        } => {
            if parse_time(time)?.format("%H:%M:%S%.3f").to_string() != *time {
                return Err(invalid("Stored time must be HH:mm:ss.SSS."));
            }
            zone(time_zone)?;
            if let Timing::Weekly { weekdays, .. } = timing {
                if weekdays.is_empty()
                    || weekdays.iter().any(|d| !(1..=7).contains(d))
                    || weekdays.windows(2).any(|p| p[0] >= p[1])
                {
                    return Err(invalid("Stored weekdays must be unique and ascending."));
                }
            }
            Ok(())
        }
        Timing::Cron {
            expression,
            time_zone,
            ..
        } => {
            cron::Rule::parse(expression)?;
            zone(time_zone)?;
            Ok(())
        }
        Timing::Rrule { rrule, .. } => {
            recurrence::Rule::parse(rrule, false)?;
            Ok(())
        }
        _ => Ok(()),
    }
}

fn calendar(timing: &Timing, after_ms: i64, forward: bool) -> Result<Option<i64>, Error> {
    let (time, time_zone, weekdays) = match timing {
        Timing::Daily {
            time, time_zone, ..
        } => (time, time_zone, None),
        Timing::Weekly {
            time,
            time_zone,
            weekdays,
            ..
        } => (time, time_zone, Some(weekdays)),
        _ => return Err(invalid("Expected calendar timing.")),
    };
    let zone = zone(time_zone)?;
    let time = parse_time(time)?;
    let mut day = wall(after_ms, zone)?.date();
    for _ in 0..=146097 {
        if weekdays.is_none_or(|days| days.contains(&day.weekday().number_from_monday())) {
            if let Some(value) = local_instant(zone, day.and_time(time)) {
                if if forward {
                    value > after_ms
                } else {
                    value <= after_ms
                } {
                    return Ok(Some(value));
                }
            }
        }
        let Some(next) = day.checked_add_signed(Duration::days(if forward { 1 } else { -1 }))
        else {
            return Ok(None);
        };
        if !(1..=9999).contains(&next.year()) {
            return Ok(None);
        }
        day = next;
    }
    Ok(None)
}

pub(crate) fn next_after(timing: &Timing, now_ms: i64) -> Result<Option<String>, Error> {
    let saved = parse_utc(timing.scheduled_at())?;
    let result = match timing {
        Timing::After { .. } | Timing::At { .. } => (saved > now_ms).then_some(saved),
        Timing::Every { every_seconds, .. } => {
            let interval = i64::try_from(*every_seconds)
                .ok()
                .and_then(|n| n.checked_mul(1000))
                .ok_or_else(range)?;
            if saved > now_ms {
                Some(saved)
            } else {
                (now_ms - saved)
                    .checked_div(interval)
                    .and_then(|n| n.checked_add(1))
                    .and_then(|n| n.checked_mul(interval))
                    .and_then(|n| saved.checked_add(n))
                    .filter(|n| utc_string(*n).is_ok())
            }
        }
        Timing::Daily { .. } | Timing::Weekly { .. } => calendar(timing, now_ms, true)?,
        Timing::Cron {
            expression,
            time_zone,
            ..
        } => cron::Rule::parse(expression)?.find(now_ms, zone(time_zone)?, true)?,
        Timing::Rrule { rrule, .. } => {
            recurrence::Rule::parse(rrule, false)?
                .window(now_ms, None)?
                .1
        }
    };
    result.map(utc_string).transpose()
}

pub(crate) fn resolve(timing: &Timing, accepted_ms: i64) -> Result<Option<Occurrence>, Error> {
    let saved = parse_utc(timing.scheduled_at())?;
    if accepted_ms < saved {
        return Ok(None);
    }
    let (latest, next) = match timing {
        Timing::After { .. } | Timing::At { .. } => (saved, None),
        Timing::Every { every_seconds, .. } => {
            let interval = i64::try_from(*every_seconds)
                .ok()
                .and_then(|n| n.checked_mul(1000))
                .ok_or_else(range)?;
            let latest = saved + (accepted_ms - saved) / interval * interval;
            (
                latest,
                latest
                    .checked_add(interval)
                    .filter(|n| utc_string(*n).is_ok()),
            )
        }
        Timing::Daily { .. } | Timing::Weekly { .. } => (
            calendar(timing, accepted_ms, false)?
                .unwrap_or(saved)
                .max(saved),
            calendar(timing, accepted_ms, true)?,
        ),
        Timing::Cron {
            expression,
            time_zone,
            ..
        } => {
            let rule = cron::Rule::parse(expression)?;
            let zone = zone(time_zone)?;
            (
                rule.find(accepted_ms, zone, false)?
                    .unwrap_or(saved)
                    .max(saved),
                rule.find(accepted_ms, zone, true)?,
            )
        }
        Timing::Rrule { rrule, .. } => {
            let (latest, next) =
                recurrence::Rule::parse(rrule, false)?.window(accepted_ms, Some(saved))?;
            (latest.unwrap_or(saved).max(saved), next)
        }
    };
    Ok(Some(Occurrence {
        occurrence_at: utc_string(latest)?,
        next_scheduled_at: next.map(utc_string).transpose()?,
    }))
}

pub(crate) fn format_local(timing: &Timing, utc: &str) -> Result<String, Error> {
    let time_zone = match timing {
        Timing::Daily { time_zone, .. }
        | Timing::Weekly { time_zone, .. }
        | Timing::Cron { time_zone, .. } => zone(time_zone)?,
        Timing::Rrule { rrule, .. } => recurrence::Rule::parse(rrule, false)?.zone,
        _ => chrono_tz::UTC,
    };
    Ok(date(parse_utc(utc)?)?
        .with_timezone(&time_zone)
        .to_rfc3339_opts(SecondsFormat::Secs, false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn ms(text: &str) -> i64 {
        parse_utc(text).unwrap()
    }
    #[test]
    fn fixed_rate_coalesces_and_preserves_its_committed_anchor() {
        let timing = prepare(
            &json!({"kind":"every","every_seconds":60}),
            ms("2026-01-01T00:00:00.000Z"),
        )
        .unwrap();
        let due = resolve(&timing, ms("2026-01-01T00:03:30.000Z"))
            .unwrap()
            .unwrap();
        assert_eq!(due.occurrence_at, "2026-01-01T00:03:00.000Z");
        assert_eq!(
            due.next_scheduled_at.as_deref(),
            Some("2026-01-01T00:04:00.000Z")
        );
        assert!(compare_input(&timing, &json!({"kind":"every","every_seconds":60})).unwrap());
        assert!(prepare(&json!({"kind":"every","every_seconds":59}), 0).is_err());
    }
    #[test]
    fn local_calendar_gaps_skip_and_overlaps_choose_the_first_instant() {
        let input =
            json!({"kind":"daily","daily":{"time":"02:30:00","time_zone":"America/New_York"}});
        let timing = prepare(&input, ms("2026-03-07T08:00:00.000Z")).unwrap();
        assert_eq!(timing.scheduled_at(), "2026-03-09T06:30:00.000Z");
        let input = json!({"kind":"weekly","weekly":{"time":"01:30:00","time_zone":"America/New_York","weekdays":[7]}});
        let timing = prepare(&input, ms("2026-10-31T12:00:00.000Z")).unwrap();
        assert_eq!(timing.scheduled_at(), "2026-11-01T05:30:00.000Z");
        assert_eq!(
            next_after(&timing, ms("2026-11-01T06:00:00.000Z"))
                .unwrap()
                .as_deref(),
            Some("2026-11-08T06:30:00.000Z")
        );
        assert_eq!(
            format_local(&timing, timing.scheduled_at()).unwrap(),
            "2026-11-01T01:30:00-04:00"
        );
    }
    #[test]
    fn absolute_inputs_require_offsets_and_accept_past_equivalence_without_rearming() {
        let timing = prepare(
            &json!({"kind":"at","at":"2026-01-01T07:00:00+07:00"}),
            ms("2025-12-31T00:00:00.000Z"),
        )
        .unwrap();
        assert!(compare_input(&timing, &json!({"kind":"at","at":"2026-01-01T00:00:00Z"})).unwrap());
        for bad in [
            json!({"kind":"at","at":"2026-01-01T00:00:00"}),
            json!({"kind":"at","at":{"date":"2026-03-08","time":"02:30:00","time_zone":"America/New_York"}}),
            json!({"kind":"daily","daily":{"time":"09:00:00","time_zone":"invalid"}}),
        ] {
            assert!(prepare(&bad, 0).is_err());
        }
        assert!(parse_utc("2026-01-01T00:00:00Z").is_err());
        let restored:Timing=serde_json::from_value(json!({"kind":"daily","time":"09:00:00.000","timeZone":"Asia/Saigon","scheduledAt":"2026-01-01T00:00:00.001Z"})).unwrap();
        validate(&restored).unwrap();
        assert_eq!(restored.scheduled_at(), "2026-01-01T00:00:00.001Z");
        assert!(compare_input(
            &restored,
            &json!({"kind":"daily","daily":{"time":"09:00:00","time_zone":"Asia/Ho_Chi_Minh"}})
        )
        .unwrap());
        assert!(same_zone("US/Eastern", "America/New_York"));
        assert!(same_zone("us/eastern", "america/new_york"));
        assert!(same_zone("asia/saigon", "Asia/Ho_Chi_Minh"));
        assert!(same_zone("Etc/UTC", "UTC"));
        for name in [
            "EST",
            "CET",
            "GMT",
            "UTC+5",
            "America//New_York",
            " America/New_York",
        ] {
            assert!(zone(name).is_err(), "{name}");
        }
    }
}
