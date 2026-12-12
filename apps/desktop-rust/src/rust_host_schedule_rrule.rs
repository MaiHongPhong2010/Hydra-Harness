//! Bounded RFC 5545 subset, with Rust RRULE expansion of one aligned wall-clock period.

use super::*;
use rrule::{RRule, RRuleSet, Unvalidated};
use std::collections::{BTreeMap, BTreeSet};

const WEEKDAYS: [&str; 7] = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"];
const PARTS: [&str; 14] = [
    "FREQ",
    "INTERVAL",
    "COUNT",
    "UNTIL",
    "WKST",
    "BYSECOND",
    "BYMINUTE",
    "BYHOUR",
    "BYDAY",
    "BYMONTHDAY",
    "BYYEARDAY",
    "BYWEEKNO",
    "BYMONTH",
    "BYSETPOS",
];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Frequency {
    Minute,
    Hour,
    Day,
    Week,
    Month,
    Year,
}
impl Frequency {
    fn cycle(self) -> u64 {
        match self {
            Self::Minute => 210379680,
            Self::Hour => 3506328,
            Self::Day => 146097,
            Self::Week => 20871,
            Self::Month => 4800,
            Self::Year => 400,
        }
    }
}
pub(super) struct Rule {
    pub normalized: String,
    pub zone: Tz,
    start: NaiveDateTime,
    frequency: Frequency,
    interval: u64,
    count: Option<usize>,
    until: Option<i64>,
    week_start: u32,
    library: RRule,
}
fn basic(text: &str) -> Result<NaiveDateTime, Error> {
    if text.len() != 15
        || text.as_bytes()[8] != b'T'
        || text
            .bytes()
            .enumerate()
            .any(|(i, b)| i != 8 && !b.is_ascii_digit())
    {
        return Err(invalid("RRULE dates must be YYYYMMDDTHHMMSS."));
    }
    let date = NaiveDateTime::parse_from_str(text, "%Y%m%dT%H%M%S")
        .map_err(|_| invalid("RRULE requires a real calendar date-time."))?;
    if !(100..=9999).contains(&date.year()) || date.nanosecond() >= 1_000_000_000 {
        return Err(invalid("RRULE dates must use years 0100 through 9999."));
    }
    Ok(date)
}
fn positive(text: &str, maximum: u64) -> Result<u64, Error> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid("RRULE integers must be unsigned."));
    }
    text.parse::<u64>()
        .ok()
        .filter(|n| *n > 0 && *n <= maximum)
        .ok_or_else(|| invalid("RRULE integer is outside its accepted range."))
}
fn list(text: &str, min: i32, max: i32) -> Result<Vec<i32>, Error> {
    let mut seen = BTreeSet::new();
    for raw in text.split(',') {
        let digits = if min < 0 {
            raw.trim_start_matches(['+', '-'])
        } else {
            raw
        };
        if digits.is_empty()
            || !digits.bytes().all(|b| b.is_ascii_digit())
            || raw.matches(['+', '-']).count() > 1
        {
            return Err(invalid("Invalid RRULE numeric list."));
        }
        let value = raw
            .parse::<i32>()
            .map_err(|_| invalid("Invalid RRULE numeric list."))?;
        if value < min || value > max || (min < 0 && value == 0) || !seen.insert(value) {
            return Err(invalid("RRULE list values must be unique and in range."));
        }
    }
    Ok(seen.into_iter().collect())
}
fn weekday(text: &str) -> Result<(i32, u32), Error> {
    if text.len() < 2 || !text.is_ascii() {
        return Err(invalid("Invalid BYDAY selector."));
    }
    let code = &text[text.len() - 2..];
    let day = WEEKDAYS
        .iter()
        .position(|name| *name == code)
        .ok_or_else(|| invalid("Invalid BYDAY weekday."))? as u32;
    let ordinal = &text[..text.len() - 2];
    let ordinal = if ordinal.is_empty() {
        0
    } else {
        let value = list(ordinal, -53, 53)?;
        if value.len() != 1 {
            return Err(invalid("Invalid BYDAY ordinal."));
        }
        value[0]
    };
    Ok((ordinal, day))
}
fn gcd(mut left: u64, mut right: u64) -> u64 {
    while right != 0 {
        (left, right) = (right, left % right);
    }
    left
}
fn join(values: &[i32]) -> String {
    values
        .iter()
        .map(i32::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

impl Rule {
    pub fn parse(text: &str, authoring: bool) -> Result<Self, Error> {
        let lines = text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>();
        if lines.len() != 2 || !lines[1].starts_with("RRULE:") {
            return Err(invalid(
                "rrule must contain one DTSTART followed by one RRULE line.",
            ));
        }
        let (zone, start) = if let Some(raw) = lines[0]
            .strip_prefix("DTSTART:")
            .and_then(|text| text.strip_suffix('Z'))
        {
            (chrono_tz::UTC, basic(raw)?)
        } else {
            let raw = lines[0]
                .strip_prefix("DTSTART;TZID=")
                .ok_or_else(|| invalid("DTSTART needs UTC Z or an explicit IANA TZID."))?;
            let (name, raw) = raw
                .split_once(':')
                .ok_or_else(|| invalid("Invalid DTSTART."))?;
            if name.is_empty() || name.contains(';') {
                return Err(invalid("Invalid DTSTART TZID."));
            }
            (zone(name)?, basic(raw)?)
        };
        if local_instant(zone, start).is_none() {
            return Err(invalid("DTSTART must name a real local date-time."));
        }
        let mut parts = BTreeMap::<String, String>::new();
        for component in lines[1][6..].split(';') {
            let (key, value) = component
                .split_once('=')
                .ok_or_else(|| invalid("RRULE fields require key=value."))?;
            if !PARTS.contains(&key)
                || value.is_empty()
                || parts.insert(key.into(), value.into()).is_some()
            {
                return Err(invalid(
                    "RRULE parts must be supported, nonempty and unique.",
                ));
            }
        }
        let frequency = match parts.get("FREQ").map(String::as_str) {
            Some("MINUTELY") => Frequency::Minute,
            Some("HOURLY") => Frequency::Hour,
            Some("DAILY") => Frequency::Day,
            Some("WEEKLY") => Frequency::Week,
            Some("MONTHLY") => Frequency::Month,
            Some("YEARLY") => Frequency::Year,
            Some("SECONDLY") => {
                return Err(density(
                    "SECONDLY recurrence violates the 60-second spacing floor.",
                ))
            }
            _ => return Err(invalid("Unsupported or missing RRULE FREQ.")),
        };
        let interval = parts
            .get("INTERVAL")
            .map(|text| positive(text, MAX_SAFE))
            .transpose()?
            .unwrap_or(1);
        let count = parts
            .get("COUNT")
            .map(|text| positive(text, 1000).map(|n| n as usize))
            .transpose()?;
        let until = parts
            .get("UNTIL")
            .map(|text| {
                let raw = text
                    .strip_suffix('Z')
                    .ok_or_else(|| invalid("UNTIL must be a UTC date-time ending in Z."))?;
                Ok(basic(raw)?.and_utc().timestamp_millis())
            })
            .transpose()?;
        if count.is_some() && until.is_some() {
            return Err(invalid("RRULE cannot combine COUNT and UNTIL."));
        }
        let week_start = WEEKDAYS
            .iter()
            .position(|name| *name == parts.get("WKST").map(String::as_str).unwrap_or("MO"))
            .ok_or_else(|| invalid("Invalid RRULE WKST."))? as u32;
        let mut lists = BTreeMap::<String, Vec<i32>>::new();
        for (key, min, max) in [
            ("BYSECOND", 0, 59),
            ("BYMINUTE", 0, 59),
            ("BYHOUR", 0, 23),
            ("BYMONTHDAY", -31, 31),
            ("BYYEARDAY", -366, 366),
            ("BYWEEKNO", -53, 53),
            ("BYMONTH", 1, 12),
            ("BYSETPOS", -366, 366),
        ] {
            if let Some(raw) = parts.get(key) {
                lists.insert(key.into(), list(raw, min, max)?);
            }
        }
        let mut byday = parts
            .get("BYDAY")
            .map(|raw| {
                let days = raw.split(',').map(weekday).collect::<Result<Vec<_>, _>>()?;
                if days.iter().copied().collect::<BTreeSet<_>>().len() != days.len() {
                    return Err(invalid("BYDAY values must be unique."));
                }
                Ok(days)
            })
            .transpose()?;
        let ordinal_count = byday.as_ref().map_or(0, |days| {
            days.iter().filter(|(ordinal, _)| *ordinal != 0).count()
        });
        if lists.get("BYSECOND").is_some_and(|values| values.len() > 1) {
            return Err(density("BYSECOND must select one value."));
        }
        if matches!(frequency, Frequency::Minute | Frequency::Hour)
            && (!lists.is_empty() || byday.is_some())
        {
            return Err(invalid("MINUTELY and HOURLY do not support BY parts."));
        }
        if (lists.contains_key("BYWEEKNO") || lists.contains_key("BYYEARDAY"))
            && frequency != Frequency::Year
        {
            return Err(invalid("BYWEEKNO and BYYEARDAY require YEARLY."));
        }
        if lists.contains_key("BYMONTHDAY")
            && !matches!(frequency, Frequency::Month | Frequency::Year)
        {
            return Err(invalid("BYMONTHDAY requires MONTHLY or YEARLY."));
        }
        if ordinal_count > 0
            && (!matches!(frequency, Frequency::Month | Frequency::Year)
                || lists.contains_key("BYWEEKNO"))
        {
            return Err(invalid(
                "BYDAY ordinals require MONTHLY or YEARLY without BYWEEKNO.",
            ));
        }
        if lists.contains_key("BYSETPOS") && lists.len() == 1 && byday.is_none() {
            return Err(invalid("BYSETPOS requires another BY rule part."));
        }

        let mut library_parts = parts.clone();
        library_parts.remove("COUNT");
        library_parts.remove("UNTIL");
        library_parts.insert("INTERVAL".into(), "1".into());
        if !matches!(frequency, Frequency::Minute | Frequency::Hour) {
            for (key, value) in [
                ("BYHOUR", start.hour()),
                ("BYMINUTE", start.minute()),
                ("BYSECOND", start.second()),
            ] {
                library_parts
                    .entry(key.into())
                    .or_insert_with(|| value.to_string());
                lists
                    .entry(key.into())
                    .or_insert_with(|| vec![value as i32]);
            }
            if byday.is_none()
                && !["BYMONTHDAY", "BYYEARDAY", "BYWEEKNO"]
                    .iter()
                    .any(|key| lists.contains_key(*key))
            {
                if frequency == Frequency::Week {
                    library_parts.insert(
                        "BYDAY".into(),
                        WEEKDAYS[start.weekday().num_days_from_monday() as usize].into(),
                    );
                    byday = Some(vec![(0, start.weekday().num_days_from_monday())]);
                }
                if matches!(frequency, Frequency::Month | Frequency::Year) {
                    library_parts.insert("BYMONTHDAY".into(), start.day().to_string());
                    lists.insert("BYMONTHDAY".into(), vec![start.day() as i32]);
                }
                if frequency == Frequency::Year && !lists.contains_key("BYMONTH") {
                    library_parts.insert("BYMONTH".into(), start.month().to_string());
                    lists.insert("BYMONTH".into(), vec![start.month() as i32]);
                }
            }
        }
        for (key, values) in &lists {
            library_parts.insert(key.clone(), join(values));
        }
        if let Some(days) = &byday {
            library_parts.insert(
                "BYDAY".into(),
                days.iter()
                    .map(|(ordinal, day)| {
                        format!(
                            "{}{}",
                            if *ordinal == 0 {
                                String::new()
                            } else {
                                ordinal.to_string()
                            },
                            WEEKDAYS[*day as usize]
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(","),
            );
        }
        let infinity = usize::MAX / 1024;
        let size = |key: &str| lists.get(key).map_or(infinity, Vec::len);
        let weekday_days = |per: usize| {
            byday.as_ref().map_or(infinity, |days| {
                ordinal_count + per * (days.len() - ordinal_count)
            })
        };
        let days = match frequency {
            Frequency::Minute | Frequency::Hour | Frequency::Day => 1,
            Frequency::Week => 7.min(weekday_days(1)),
            Frequency::Month => 31.min(size("BYMONTHDAY")).min(weekday_days(5)),
            Frequency::Year => {
                let months = lists.get("BYMONTH").map(Vec::len);
                match months {
                    None => 366
                        .min(size("BYYEARDAY"))
                        .min(12usize.saturating_mul(size("BYMONTHDAY")))
                        .min(9usize.saturating_mul(size("BYWEEKNO")))
                        .min(weekday_days(53)),
                    Some(months) => (31 * months)
                        .min(size("BYYEARDAY"))
                        .min(months.saturating_mul(size("BYMONTHDAY")))
                        .min(9usize.saturating_mul(size("BYWEEKNO")))
                        .min(months.saturating_mul(weekday_days(5))),
                }
            }
        };
        let times = ["BYHOUR", "BYMINUTE", "BYSECOND"]
            .iter()
            .map(|key| lists.get(*key).map_or(1, Vec::len))
            .product::<usize>();
        let candidates = days.saturating_mul(times);
        if candidates > 10080 {
            return Err(density(
                "One RRULE frequency period may contain at most 10080 candidates.",
            ));
        }
        if let Some(positions) = lists.get("BYSETPOS") {
            if positions.len() > 31
                || positions
                    .iter()
                    .any(|position| position.unsigned_abs() as usize > candidates)
                || (authoring && candidates == 1)
            {
                return Err(invalid("BYSETPOS must meaningfully select at most 31 positions within the frequency period."));
            }
        }
        let text = library_parts
            .iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect::<Vec<_>>()
            .join(";");
        let library = text
            .parse::<RRule<Unvalidated>>()
            .map_err(|_| invalid("Invalid RRULE recurrence."))?
            .validate(start.and_utc().with_timezone(&rrule::Tz::UTC))
            .map_err(|_| invalid("Invalid RRULE recurrence."))?;
        Ok(Self {
            normalized: format!("{}\n{}", lines[0], lines[1]),
            zone,
            start,
            frequency,
            interval,
            count,
            until,
            week_start,
            library,
        })
    }
    pub fn equivalent(&self, other: &Self) -> bool {
        self.zone == other.zone
            && self.start == other.start
            && self.frequency == other.frequency
            && self.interval == other.interval
            && self.count == other.count
            && self.until == other.until
            && self.week_start == other.week_start
            && self.library == other.library
    }
    fn origin(&self) -> NaiveDateTime {
        match self.frequency {
            Frequency::Minute | Frequency::Hour => self.start,
            Frequency::Day => self.start.date().and_hms_opt(0, 0, 0).unwrap(),
            Frequency::Week => {
                let offset =
                    (self.start.weekday().num_days_from_monday() + 7 - self.week_start) % 7;
                self.start
                    .date()
                    .checked_sub_signed(Duration::days(offset as i64))
                    .unwrap()
                    .and_hms_opt(0, 0, 0)
                    .unwrap()
            }
            Frequency::Month => NaiveDate::from_ymd_opt(self.start.year(), self.start.month(), 1)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap(),
            Frequency::Year => NaiveDate::from_ymd_opt(self.start.year(), 1, 1)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap(),
        }
    }
    fn index(&self, wall: NaiveDateTime) -> u64 {
        let origin = self.origin();
        let distance = match self.frequency {
            Frequency::Minute => wall
                .signed_duration_since(origin)
                .num_seconds()
                .div_euclid(60),
            Frequency::Hour => wall
                .signed_duration_since(origin)
                .num_seconds()
                .div_euclid(3600),
            Frequency::Day => wall.date().signed_duration_since(origin.date()).num_days(),
            Frequency::Week => wall
                .date()
                .signed_duration_since(origin.date())
                .num_days()
                .div_euclid(7),
            Frequency::Month => {
                (wall.year() - origin.year()) as i64 * 12 + wall.month() as i64
                    - origin.month() as i64
            }
            Frequency::Year => (wall.year() - origin.year()) as i64,
        };
        distance.max(0) as u64 / self.interval
    }
    fn bounds(&self, index: u64) -> Option<(NaiveDateTime, NaiveDateTime)> {
        let units = i64::try_from(index.checked_mul(self.interval)?).ok()?;
        let origin = self.origin();
        let shift = |units: i64| -> Option<NaiveDateTime> {
            match self.frequency {
                Frequency::Minute => origin.checked_add_signed(Duration::try_minutes(units)?),
                Frequency::Hour => origin.checked_add_signed(Duration::try_hours(units)?),
                Frequency::Day => origin.checked_add_signed(Duration::try_days(units)?),
                Frequency::Week => origin.checked_add_signed(Duration::try_weeks(units)?),
                Frequency::Month => {
                    let month = origin.year() as i64 * 12 + origin.month0() as i64 + units;
                    NaiveDate::from_ymd_opt(
                        i32::try_from(month.div_euclid(12)).ok()?,
                        month.rem_euclid(12) as u32 + 1,
                        1,
                    )?
                    .and_hms_opt(0, 0, 0)
                }
                Frequency::Year => NaiveDate::from_ymd_opt(
                    i32::try_from(origin.year() as i64 + units).ok()?,
                    1,
                    1,
                )?
                .and_hms_opt(0, 0, 0),
            }
        };
        let start = shift(units)?;
        if start.year() > 9999 {
            return None;
        }
        Some((start, shift(units.checked_add(1)?)?))
    }
    fn period(&self, index: u64) -> Result<(Vec<NaiveDateTime>, Option<NaiveDateTime>), Error> {
        let Some((begin, end)) = self.bounds(index) else {
            return Ok((Vec::new(), None));
        };
        let anchor = begin.max(self.start);
        let set = RRuleSet::new(anchor.and_utc().with_timezone(&rrule::Tz::UTC))
            .rrule(self.library.clone())
            .limit();
        let mut candidates = BTreeSet::new();
        let mut hint = None;
        for value in set.into_iter().take(10082) {
            let value = value.naive_utc();
            if value >= end {
                hint = Some(value);
                break;
            }
            if value >= anchor {
                candidates.insert(value);
            }
            if candidates.len() > 10080 {
                return Err(density(
                    "RRULE period expansion exceeded its candidate bound.",
                ));
            }
        }
        Ok((candidates.into_iter().collect(), hint))
    }
    fn scan(
        &self,
        from: NaiveDateTime,
        decision: i64,
    ) -> Result<(Option<i64>, Option<i64>), Error> {
        let bound = decision.min(self.until.unwrap_or(i64::MAX));
        let mut index = self.index(from);
        let mut latest = None;
        let mut remaining = self.count.unwrap_or(usize::MAX);
        let maximum_periods =
            self.frequency.cycle() / gcd(self.interval, self.frequency.cycle()) + 2;
        for _ in 0..maximum_periods {
            let Some((begin, _)) = self.bounds(index) else {
                break;
            };
            if let Some(until) = self.until {
                if begin.and_utc().timestamp_millis() > until.saturating_add(DAY_MS) {
                    break;
                }
            }
            let (candidates, hint) = self.period(index)?;
            let empty = candidates.is_empty();
            for candidate in candidates {
                if candidate < from {
                    continue;
                }
                let Some(instant) = local_instant(self.zone, candidate) else {
                    continue;
                };
                if self.until.is_some_and(|until| instant > until) {
                    return Ok((latest, None));
                }
                if instant > bound {
                    return Ok((latest, Some(instant)));
                }
                if latest == Some(instant) {
                    continue;
                }
                latest = Some(instant);
                remaining -= 1;
                if remaining == 0 {
                    return Ok((latest, None));
                }
            }
            let mut next = index.saturating_add(1);
            if let Some(hint) = hint {
                next = next.max(self.index(hint));
            } else if empty {
                break;
            }
            if next <= index {
                break;
            }
            index = next;
        }
        Ok((latest, None))
    }
    pub fn window(
        &self,
        decision: i64,
        saved: Option<i64>,
    ) -> Result<(Option<i64>, Option<i64>), Error> {
        date(decision)?;
        if self.count.is_some() {
            return self.scan(self.start, decision);
        }
        let bound = decision.min(self.until.unwrap_or(decision));
        let bound_wall = wall(bound, self.zone)?;
        if let Some(saved) = saved {
            let saved_wall = wall(saved, self.zone)?;
            let mut span = Duration::days(2);
            loop {
                let from = bound_wall
                    .checked_sub_signed(span)
                    .unwrap_or(self.start)
                    .max(saved_wall)
                    .max(self.start);
                let result = self.scan(from, decision)?;
                if result.0.is_some() || from <= saved_wall || from <= self.start {
                    return Ok(result);
                }
                span = span.checked_mul(2).ok_or_else(range)?;
            }
        }
        self.scan(wall(decision, self.zone)?.max(self.start), decision)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ms(text: &str) -> i64 {
        parse_utc(text).unwrap()
    }
    fn next(text: &str, after: &str) -> Option<String> {
        Rule::parse(text, true)
            .unwrap()
            .window(ms(after), None)
            .unwrap()
            .1
            .map(|n| utc_string(n).unwrap())
    }
    #[test]
    fn monthly_set_position_and_safe_integer_interval_keep_phase() {
        let rule = "DTSTART:20260101T090000Z\nRRULE:FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1";
        assert_eq!(
            next(rule, "2026-01-01T00:00:00.000Z").as_deref(),
            Some("2026-01-30T09:00:00.000Z")
        );
        let rule = "DTSTART:20260101T090000Z\nRRULE:FREQ=MINUTELY;INTERVAL=70000";
        assert_eq!(
            next(rule, "2026-01-01T09:00:00.000Z").as_deref(),
            Some("2026-02-18T23:40:00.000Z")
        );
    }
    #[test]
    fn actual_occurrences_count_across_dst_gaps_and_repeated_hours() {
        let rule = "DTSTART;TZID=America/New_York:20260307T023000\nRRULE:FREQ=DAILY;COUNT=3";
        assert_eq!(
            next(rule, "2026-03-08T12:00:00.000Z").as_deref(),
            Some("2026-03-09T06:30:00.000Z")
        );
        assert_eq!(
            next(rule, "2026-03-09T12:00:00.000Z").as_deref(),
            Some("2026-03-10T06:30:00.000Z")
        );
        assert!(next(rule, "2026-03-11T00:00:00.000Z").is_none());
        let rule = "DTSTART;TZID=America/New_York:20261031T013000\nRRULE:FREQ=DAILY;COUNT=3";
        assert_eq!(
            next(rule, "2026-11-01T06:00:00.000Z").as_deref(),
            Some("2026-11-02T06:30:00.000Z")
        );
    }
    #[test]
    fn catchup_keeps_latest_due_and_first_future_and_finite_exhaustion() {
        let rule = Rule::parse("DTSTART:20000101T090000Z\nRRULE:FREQ=DAILY", true).unwrap();
        let (latest, future) = rule
            .window(
                ms("2026-12-11T12:00:00.000Z"),
                Some(ms("2000-01-01T09:00:00.000Z")),
            )
            .unwrap();
        assert_eq!(
            utc_string(latest.unwrap()).unwrap(),
            "2026-12-11T09:00:00.000Z"
        );
        assert_eq!(
            utc_string(future.unwrap()).unwrap(),
            "2026-12-12T09:00:00.000Z"
        );
        assert!(next(
            "DTSTART:20260101T090000Z\nRRULE:FREQ=DAILY;COUNT=1",
            "2026-01-02T00:00:00.000Z"
        )
        .is_none());
    }
    #[test]
    fn unsupported_and_excessive_rules_reject_before_enumeration() {
        for suffix in["FREQ=SECONDLY","FREQ=MINUTELY;BYHOUR=2","FREQ=DAILY;BYSECOND=0,30","FREQ=DAILY;COUNT=1001","FREQ=DAILY;COUNT=1;UNTIL=20270101T000000Z","FREQ=MONTHLY;BYDAY=MO,MO","FREQ=YEARLY;BYHOUR=0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23;BYMINUTE=0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33,34,35,36,37,38,39,40,41,42,43,44,45,46,47,48,49,50,51,52,53,54,55,56,57,58,59;BYDAY=MO,TU,WE,TH,FR,SA,SU"]{assert!(Rule::parse(&format!("DTSTART:20260101T090000Z\nRRULE:{suffix}"),true).is_err(),"{suffix}");}
        assert!(Rule::parse(
            "DTSTART;TZID=America/New_York:20260308T023000\nRRULE:FREQ=DAILY",
            true
        )
        .is_err());
        assert!(Rule::parse(
            "DTSTART:20260101T090000Z\nRRULE:FREQ=DAILY;BYSETPOS=1",
            true
        )
        .is_err());
    }
}
