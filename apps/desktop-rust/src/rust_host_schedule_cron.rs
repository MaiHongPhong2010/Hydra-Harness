//! Numeric five-field Cron with Vixie day matching and a Gregorian-cycle search bound.

use super::*;
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq)]
struct Field {
    values: Vec<u32>,
    star: bool,
    canonical: String,
}
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Rule {
    pub expression: String,
    fields: Vec<Field>,
}

fn number(text: &str) -> Result<u64, Error> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid("Cron values and steps must be unsigned integers."));
    }
    text.parse::<u64>()
        .ok()
        .filter(|n| *n <= MAX_SAFE)
        .ok_or_else(|| invalid("Cron value exceeds the safe integer range."))
}
fn values(raw: &str, min: u32, max: u32, fold_sunday: bool) -> Result<Vec<u32>, Error> {
    let mut values = BTreeSet::new();
    for element in raw.split(',') {
        let parts: Vec<_> = element.split('/').collect();
        if parts.len() > 2 {
            return Err(invalid("Invalid Cron field."));
        }
        let step = if parts.len() == 2 {
            number(parts[1])?
        } else {
            1
        };
        if step == 0 {
            return Err(invalid("Cron steps must be positive."));
        }
        let (start, end) = if parts[0] == "*" {
            (min, max)
        } else if let Some((a, b)) = parts[0].split_once('-') {
            let a = number(a)?;
            let b = number(b)?;
            if a < min as u64 || b > max as u64 || a > b {
                return Err(invalid("Cron range is inverted or outside its field."));
            }
            (a as u32, b as u32)
        } else {
            if parts.len() == 2 {
                return Err(invalid("A Cron step requires a star or a range."));
            }
            let value = number(parts[0])?;
            if value < min as u64 || value > max as u64 {
                return Err(invalid("Cron value is outside its field."));
            }
            (value as u32, value as u32)
        };
        let mut value = start as u64;
        while value <= end as u64 {
            values.insert(if fold_sunday && value == 7 {
                0
            } else {
                value as u32
            });
            value = match value.checked_add(step) {
                Some(n) => n,
                None => break,
            };
        }
    }
    if values.is_empty() {
        return Err(invalid("Cron fields must select a value."));
    }
    Ok(values.into_iter().collect())
}
fn encode(values: &[u32]) -> String {
    if values.len() == 1 {
        return values[0].to_string();
    }
    let step = values[1] - values[0];
    if values.windows(2).all(|p| p[1] - p[0] == step) {
        return if step == 1 {
            format!("{}-{}", values[0], values[values.len() - 1])
        } else {
            format!("{}-{}/{step}", values[0], values[values.len() - 1])
        };
    }
    let mut parts = Vec::new();
    let mut start = values[0];
    let mut last = start;
    for &value in &values[1..] {
        if value == last + 1 {
            last = value;
            continue;
        }
        parts.push(if start == last {
            start.to_string()
        } else {
            format!("{start}-{last}")
        });
        start = value;
        last = value;
    }
    parts.push(if start == last {
        start.to_string()
    } else {
        format!("{start}-{last}")
    });
    parts.join(",")
}
fn field(raw: &str, min: u32, max: u32, fold_sunday: bool) -> Result<Field, Error> {
    let matched = values(raw, min, max, fold_sunday)?;
    let star = raw.starts_with('*');
    let canonical = if !star {
        encode(&matched)
    } else if matched.len() == (if fold_sunday { 6 } else { max } - min + 1) as usize {
        "*".into()
    } else {
        let mut best = Vec::new();
        let mut best_step = 1;
        for step in 1..=max - min + 1 {
            let walk = values(&format!("*/{step}"), min, max, fold_sunday)?;
            if walk.len() > best.len() && walk.iter().all(|value| matched.contains(value)) {
                best = walk;
                best_step = step;
            }
        }
        let remaining = matched
            .iter()
            .filter(|value| !best.contains(value))
            .copied()
            .collect::<Vec<_>>();
        if remaining.is_empty() {
            format!("*/{best_step}")
        } else {
            format!("*/{best_step},{}", encode(&remaining))
        }
    };
    Ok(Field {
        values: matched,
        star,
        canonical,
    })
}
impl Rule {
    pub fn parse(expression: &str) -> Result<Self, Error> {
        let raw = expression.split_whitespace().collect::<Vec<_>>();
        if raw.len() != 5 {
            return Err(invalid("Cron requires exactly five numeric fields."));
        }
        let specs = [(0, 59), (0, 23), (1, 31), (1, 12), (0, 7)];
        let fields = raw
            .iter()
            .zip(specs)
            .enumerate()
            .map(|(i, (raw, (min, max)))| field(raw, min, max, i == 4))
            .collect::<Result<Vec<_>, _>>()?;
        let expression = fields
            .iter()
            .map(|field| field.canonical.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        Ok(Self { expression, fields })
    }
    fn matches_day(&self, day: NaiveDate) -> bool {
        if !self.fields[3].values.contains(&day.month()) {
            return false;
        }
        let dom = self.fields[2].values.contains(&day.day());
        let dow = self.fields[4]
            .values
            .contains(&day.weekday().num_days_from_sunday());
        if self.fields[2].star || self.fields[4].star {
            dom && dow
        } else {
            dom || dow
        }
    }
    pub fn find(&self, reference: i64, zone: Tz, forward: bool) -> Result<Option<i64>, Error> {
        let mut day = wall(reference, zone)?.date();
        let hours: Vec<_> = if forward {
            self.fields[1].values.clone()
        } else {
            self.fields[1].values.iter().rev().copied().collect()
        };
        let minutes: Vec<_> = if forward {
            self.fields[0].values.clone()
        } else {
            self.fields[0].values.iter().rev().copied().collect()
        };
        for _ in 0..=146097 {
            if self.matches_day(day) {
                for &hour in &hours {
                    for &minute in &minutes {
                        let time = NaiveTime::from_hms_opt(hour, minute, 0)
                            .expect("Cron fields validated");
                        if let Some(instant) = local_instant(zone, day.and_time(time)) {
                            if if forward {
                                instant > reference
                            } else {
                                instant <= reference
                            } {
                                return Ok(Some(instant));
                            }
                        }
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
}
#[cfg(test)]
mod tests {
    use super::*;
    fn ms(value: &str) -> i64 {
        parse_utc(value).unwrap()
    }
    #[test]
    fn canonicalization_keeps_vixie_star_semantics_and_numeric_sunday() {
        assert_eq!(
            Rule::parse("*/15 09 * * 7").unwrap().expression,
            "*/15 9 * * 0"
        );
        let restricted = Rule::parse("0 0 1-31 * 1").unwrap();
        let starred = Rule::parse("0 0 * * 1").unwrap();
        assert!(restricted.matches_day(NaiveDate::from_ymd_opt(2026, 1, 6).unwrap()));
        assert!(!starred.matches_day(NaiveDate::from_ymd_opt(2026, 1, 6).unwrap()));
        assert_ne!(restricted, starred);
        for bad in [
            "@daily",
            "0 0 * * MON",
            "0 0 0 * *",
            "0 0 * * 8",
            "1/2 0 * * *",
            "0 0 * * * *",
            "0 0 10-2 * *",
            "0 0 * * */0",
        ] {
            assert!(Rule::parse(bad).is_err(), "{bad}");
        }
    }
    #[test]
    fn calendar_search_skips_gaps_and_repeated_local_times_and_supports_late_years() {
        let rule = Rule::parse("30 2 * * *").unwrap();
        let zone = zone("America/New_York").unwrap();
        assert_eq!(
            utc_string(
                rule.find(ms("2026-03-07T08:00:00.000Z"), zone, true)
                    .unwrap()
                    .unwrap()
            )
            .unwrap(),
            "2026-03-09T06:30:00.000Z"
        );
        let rule = Rule::parse("30 1 * * *").unwrap();
        assert_eq!(
            utc_string(
                rule.find(ms("2026-11-01T06:00:00.000Z"), zone, true)
                    .unwrap()
                    .unwrap()
            )
            .unwrap(),
            "2026-11-02T06:30:00.000Z"
        );
        assert!(Rule::parse("0 0 30 2 *")
            .unwrap()
            .find(ms("2026-01-01T00:00:00.000Z"), chrono_tz::UTC, true)
            .unwrap()
            .is_none());
        assert_eq!(
            utc_string(
                Rule::parse("0 0 * * *")
                    .unwrap()
                    .find(ms("9000-01-01T00:00:00.000Z"), chrono_tz::UTC, true)
                    .unwrap()
                    .unwrap()
            )
            .unwrap(),
            "9000-01-02T00:00:00.000Z"
        );
    }
}
