//! Localized date and platform metadata for an admitted human message.

use chrono::{DateTime, Datelike, Utc};
use chrono_tz::Tz;
use serde_json::{json, Value};
use std::env;

pub(super) const NAMESPACE: &str = "latest-reminder";
const LANGUAGES: [&str; 8] = ["zh", "en", "ja", "es", "fr", "de", "ru", "pt"];

struct Vocabulary {
    name: &'static str,
    weekdays: [&'static str; 7],
}

const VOCABULARY: [Vocabulary; 8] = [
    Vocabulary {
        name: "中文",
        weekdays: [
            "星期一",
            "星期二",
            "星期三",
            "星期四",
            "星期五",
            "星期六",
            "星期日",
        ],
    },
    Vocabulary {
        name: "English",
        weekdays: [
            "Monday",
            "Tuesday",
            "Wednesday",
            "Thursday",
            "Friday",
            "Saturday",
            "Sunday",
        ],
    },
    Vocabulary {
        name: "日本語",
        weekdays: [
            "月曜日",
            "火曜日",
            "水曜日",
            "木曜日",
            "金曜日",
            "土曜日",
            "日曜日",
        ],
    },
    Vocabulary {
        name: "español",
        weekdays: [
            "Lunes",
            "Martes",
            "Miércoles",
            "Jueves",
            "Viernes",
            "Sábado",
            "Domingo",
        ],
    },
    Vocabulary {
        name: "français",
        weekdays: [
            "Lundi", "Mardi", "Mercredi", "Jeudi", "Vendredi", "Samedi", "Dimanche",
        ],
    },
    Vocabulary {
        name: "Deutsch",
        weekdays: [
            "Montag",
            "Dienstag",
            "Mittwoch",
            "Donnerstag",
            "Freitag",
            "Samstag",
            "Sonntag",
        ],
    },
    Vocabulary {
        name: "русский",
        weekdays: [
            "Понедельник",
            "Вторник",
            "Среда",
            "Четверг",
            "Пятница",
            "Суббота",
            "Воскресенье",
        ],
    },
    Vocabulary {
        name: "português",
        weekdays: [
            "Segunda-feira",
            "Terça-feira",
            "Quarta-feira",
            "Quinta-feira",
            "Sexta-feira",
            "Sábado",
            "Domingo",
        ],
    },
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Config {
    language: usize,
    fallback_zone: Tz,
}

impl Config {
    pub fn defaults() -> Value {
        json!({})
    }

    pub fn schema() -> Value {
        json!({"language":{"type":"union","list":LANGUAGES.iter().map(|language|json!({"type":"const","value":language})).collect::<Vec<_>>()},"timeZone":{"type":"string"}})
    }

    /// Resolve the process defaults once when the scoped plugin is mounted.
    pub fn parse(value: &Value) -> Result<Self, &'static str> {
        Self::with_host(value, &process_locale(), || {
            crate::time_context::process_time_zone()
                .map_err(|_| "latest-reminder could not resolve the process time zone")
        })
    }

    fn with_host(
        value: &Value,
        locale: &str,
        process_zone: impl FnOnce() -> Result<String, &'static str>,
    ) -> Result<Self, &'static str> {
        let fields = value
            .as_object()
            .ok_or("latest-reminder configuration must be an object")?;
        if fields
            .keys()
            .any(|name| !matches!(name.as_str(), "language" | "timeZone"))
        {
            return Err("latest-reminder configuration contains an unknown field");
        }
        let language = match fields.get("language") {
            Some(value) => language(
                value
                    .as_str()
                    .ok_or("latest-reminder language must be a supported language code")?,
            )
            .ok_or("latest-reminder language must be a supported language code")?,
            None => locale_language(locale),
        };
        let zone = match fields.get("timeZone") {
            Some(value) => value
                .as_str()
                .ok_or("latest-reminder timeZone must be an IANA time zone")?
                .to_owned(),
            None => process_zone()?,
        };
        let fallback_zone =
            time_zone(&zone).ok_or("latest-reminder timeZone must be an IANA time zone")?;
        Ok(Self {
            language,
            fallback_zone,
        })
    }

    /// Use the entering human message's zone when it supplied admitted browser provenance.
    pub fn render(
        &self,
        now_ms: u64,
        browser_zone: Option<&str>,
    ) -> Result<Rendered, &'static str> {
        let zone = browser_zone
            .map(|zone| time_zone(zone).ok_or("latest-reminder browser time zone is invalid"))
            .transpose()?
            .unwrap_or(self.fallback_zone);
        let timestamp = i64::try_from(now_ms)
            .ok()
            .and_then(DateTime::<Utc>::from_timestamp_millis)
            .ok_or("latest-reminder timestamp is outside the supported range")?;
        let date = timestamp.with_timezone(&zone);
        let vocabulary = &VOCABULARY[self.language];
        let weekday = vocabulary.weekdays[date.weekday().num_days_from_monday() as usize];
        let line = format!(
            "{:04}-{:02}-{:02},{weekday},,Web,{}",
            date.year(),
            date.month(),
            date.day(),
            vocabulary.name
        );
        let text = format!("<system-reminder>\n{line}\n</system-reminder>");
        Ok(Rendered { text, line })
    }
}

/// Framed model text and its unframed persistence attribution.
pub(super) struct Rendered {
    pub text: String,
    pub line: String,
}

impl Rendered {
    pub fn source(&self) -> Value {
        json!({"kind":NAMESPACE,"form":"snapshot","sections":[{"name":NAMESPACE,"text":self.line}]})
    }
}

fn language(value: &str) -> Option<usize> {
    LANGUAGES.iter().position(|candidate| *candidate == value)
}

fn locale_language(locale: &str) -> usize {
    let subtag = locale.split(['-', '_', '.', '@']).next().unwrap_or("");
    language(&subtag.to_ascii_lowercase()).unwrap_or(1)
}

fn time_zone(value: &str) -> Option<Tz> {
    crate::time_zones::parse(value).ok().or_else(|| {
        chrono_tz::TZ_VARIANTS
            .iter()
            .copied()
            .find(|zone| zone.name().eq_ignore_ascii_case(value))
    })
}

fn process_locale() -> String {
    for name in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(locale) = env::var(name) {
            if !locale.is_empty() {
                return locale;
            }
        }
    }
    native_locale().unwrap_or_else(|| "en".into())
}

#[cfg(windows)]
fn native_locale() -> Option<String> {
    let mut buffer = [0_u16; 85];
    // The API writes at most the supplied buffer length and includes its terminating NUL.
    let length = unsafe {
        windows_sys::Win32::Globalization::GetUserDefaultLocaleName(
            buffer.as_mut_ptr(),
            buffer.len() as i32,
        )
    };
    (length > 1).then(|| String::from_utf16_lossy(&buffer[..length as usize - 1]))
}

#[cfg(not(windows))]
fn native_locale() -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(value: Value) -> Config {
        Config::with_host(&value, "en-US", || Ok("UTC".into())).unwrap()
    }

    #[test]
    fn localized_lines_keep_the_upstream_language_and_weekday_names() {
        let monday = 1_704_067_200_000;
        for (language, monday_name, sunday_name, native_name) in [
            ("zh", "星期一", "星期日", "中文"),
            ("en", "Monday", "Sunday", "English"),
            ("ja", "月曜日", "日曜日", "日本語"),
            ("es", "Lunes", "Domingo", "español"),
            ("fr", "Lundi", "Dimanche", "français"),
            ("de", "Montag", "Sonntag", "Deutsch"),
            ("ru", "Понедельник", "Воскресенье", "русский"),
            ("pt", "Segunda-feira", "Domingo", "português"),
        ] {
            let settings = config(json!({"language":language}));
            assert_eq!(
                settings.render(monday, None).unwrap().line,
                format!("2024-01-01,{monday_name},,Web,{native_name}")
            );
            assert_eq!(
                settings.render(monday + 6 * 86_400_000, None).unwrap().line,
                format!("2024-01-07,{sunday_name},,Web,{native_name}")
            );
        }
    }

    #[test]
    fn browser_zone_wins_and_framing_matches_durable_source() {
        let settings = config(json!({"language":"en","timeZone":"Asia/Saigon"}));
        assert_eq!(
            settings.render(0, None).unwrap().line,
            "1970-01-01,Thursday,,Web,English"
        );
        let rendered = settings.render(0, Some("America/Los_Angeles")).unwrap();
        assert_eq!(
            rendered.text,
            "<system-reminder>\n1969-12-31,Wednesday,,Web,English\n</system-reminder>"
        );
        assert_eq!(
            rendered.source(),
            json!({"kind":"latest-reminder","form":"snapshot","sections":[{"name":"latest-reminder","text":"1969-12-31,Wednesday,,Web,English"}]})
        );
        assert!(settings.render(0, Some("invalid/zone")).is_err());
        assert!(settings.render(u64::MAX, None).is_err());
    }

    #[test]
    fn host_defaults_and_explicit_values_are_resolved_at_mount() {
        let settings =
            Config::with_host(&json!({}), "pt-BR", || Ok("Pacific/Honolulu".into())).unwrap();
        assert_eq!(
            settings.render(0, None).unwrap().line,
            "1969-12-31,Quarta-feira,,Web,português"
        );
        let explicit =
            Config::with_host(&json!({"language":"ja","timeZone":"UTC"}), "en-US", || {
                Err("unavailable")
            })
            .unwrap();
        assert_eq!(
            explicit.render(0, None).unwrap().line,
            "1970-01-01,木曜日,,Web,日本語"
        );
        assert_eq!(locale_language("fr_CA.UTF-8"), 4);
        assert_eq!(locale_language("zh-Hans-CN"), 0);
        assert_eq!(locale_language("vi-VN"), 1);
        assert_eq!(locale_language("C"), 1);
        assert_eq!(
            config(json!({"timeZone":"GMT"}))
                .render(0, None)
                .unwrap()
                .line,
            "1970-01-01,Thursday,,Web,English"
        );
    }

    #[test]
    fn invalid_configuration_fails_before_a_reminder_can_be_rendered() {
        for value in [
            Value::Null,
            json!([]),
            json!({"language":null}),
            json!({"language":"EN"}),
            json!({"language":"vi"}),
            json!({"timeZone":null}),
            json!({"timeZone":""}),
            json!({"timeZone":"Mars/Olympus"}),
            json!({"unknown":true}),
        ] {
            assert!(
                Config::with_host(&value, "en", || Ok("UTC".into())).is_err(),
                "{value}"
            );
        }
        assert!(Config::with_host(&json!({}), "en", || Err("zone missing")).is_err());
    }
}
