use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, TimeZone, Utc};
use regex::Regex;
use std::sync::OnceLock;

fn rel_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(?:(?:streamed|premiered|uploaded|published)\s+)?(\d+|an?|one)\s*(second|minute|hour|day|week|month|year)s?\s+ago").unwrap()
    })
}

fn compact_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)(\d+)\s*(mo|[smhdwy])\s+ago").unwrap())
}

fn unit_seconds(unit: &str) -> Option<i64> {
    match unit {
        "second" => Some(1),
        "minute" => Some(60),
        "hour" => Some(3600),
        "day" => Some(86400),
        "week" => Some(604800),
        "month" => Some(2629800),
        "year" => Some(31557600),
        _ => None,
    }
}

pub fn parse_relative(value: Option<&str>, now: Option<DateTime<Utc>>) -> Option<DateTime<Utc>> {
    let value = value?;
    let now = now.unwrap_or_else(Utc::now);
    if let Some(caps) = rel_re().captures(value) {
        let raw = caps.get(1)?.as_str().to_lowercase();
        let amount: i64 = match raw.as_str() {
            "a" | "an" | "one" => 1,
            other => other.parse().ok()?,
        };
        let unit = caps.get(2)?.as_str().to_lowercase();
        return Some(now - Duration::seconds(unit_seconds(&unit)? * amount));
    }
    if let Some(caps) = compact_re().captures(value) {
        let amount: i64 = caps.get(1)?.as_str().parse().ok()?;
        let raw = caps.get(2)?.as_str().to_lowercase();
        let unit = match raw.as_str() {
            "s" => "second",
            "m" => "minute",
            "h" => "hour",
            "d" => "day",
            "w" => "week",
            "mo" => "month",
            "y" => "year",
            _ => return None,
        };
        return Some(now - Duration::seconds(unit_seconds(unit)? * amount));
    }
    None
}

pub fn parse_absolute(value: Option<&str>) -> Option<DateTime<Utc>> {
    let mut text = value?.trim().to_string();
    if text.is_empty() {
        return None;
    }
    let lower = text.to_lowercase();
    for prefix in ["premiered ", "streamed ", "uploaded ", "published ", "started "] {
        if lower.starts_with(prefix) {
            text = text[prefix.len()..].trim().to_string();
            break;
        }
    }
    if text.to_lowercase().ends_with(" views") {
        text = text[..text.len() - " views".len()].trim().to_string();
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(&text) {
        return Some(dt.with_timezone(&Utc));
    }
    if let Ok(nd) = NaiveDateTime::parse_from_str(&text, "%Y-%m-%dT%H:%M:%S") {
        return Some(Utc.from_utc_datetime(&nd));
    }
    for fmt in ["%Y-%m-%d", "%b %d, %Y", "%d %b %Y", "%B %d, %Y", "%d %B %Y"] {
        if let Ok(d) = NaiveDate::parse_from_str(&text, fmt) {
            return Some(Utc.from_utc_datetime(&d.and_hms_opt(0, 0, 0).unwrap()));
        }
        if let Ok(dt) = NaiveDateTime::parse_from_str(&text, fmt) {
            return Some(Utc.from_utc_datetime(&dt));
        }
    }
    None
}

pub fn parse_any(value: Option<&str>, now: Option<DateTime<Utc>>) -> (Option<DateTime<Utc>>, bool) {
    if let Some(exact) = parse_absolute(value) {
        return (Some(exact), false);
    }
    if let Some(approx) = parse_relative(value, now) {
        return (Some(approx), true);
    }
    (None, false)
}
