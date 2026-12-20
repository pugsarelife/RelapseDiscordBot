use std::time::{SystemTime, UNIX_EPOCH};

use crate::Error;
use crate::notice::notice;

/// Parses text such as `10m`, `2h` or `1d 12h` into seconds.
pub fn parse(text: &str) -> Option<u64> {
    let mut total: u64 = 0;
    let mut digits = String::new();
    for c in text.chars().filter(|c| !c.is_whitespace()) {
        if c.is_ascii_digit() {
            digits.push(c);
            continue;
        }
        let unit = match c.to_ascii_lowercase() {
            's' => 1,
            'm' => 60,
            'h' => 60 * 60,
            'd' => 24 * 60 * 60,
            'w' => 7 * 24 * 60 * 60,
            _ => return None,
        };
        let amount: u64 = digits.parse().ok()?;
        total = total.checked_add(amount.checked_mul(unit)?)?;
        digits.clear();
    }
    (digits.is_empty() && total > 0).then_some(total)
}

/// Longer than anyone needs, and short enough that end times can't overflow.
const MAX_SECS: u64 = 10 * 365 * 24 * 60 * 60;

/// Parses a command's optional duration. Leaving it out means permanent.
pub fn parse_option(text: Option<&str>) -> Result<Option<u64>, Error> {
    let Some(text) = text else { return Ok(None) };
    match parse(text) {
        Some(secs) if secs <= MAX_SECS => Ok(Some(secs)),
        _ => Err(notice(
            "Use a duration like `10m`, `2h` or `1d12h`, up to 10 years.",
        )),
    }
}

/// The current time in Unix seconds.
pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs() as i64)
}

/// Seconds in the form people type them, like `1d12h`.
pub fn compact(secs: u64) -> String {
    let mut left = secs;
    let mut out = String::new();
    for (size, unit) in [(86400, "d"), (3600, "h"), (60, "m"), (1, "s")] {
        if left >= size {
            out.push_str(&format!("{}{unit}", left / size));
            left %= size;
        }
    }
    if out.is_empty() { "0s".to_owned() } else { out }
}

/// Formats seconds as `1 day 12 hours`.
pub fn format(mut secs: u64) -> String {
    let mut parts = Vec::new();
    for (name, size) in [
        ("day", 86_400),
        ("hour", 3_600),
        ("minute", 60),
        ("second", 1),
    ] {
        let count = secs / size;
        secs %= size;
        if count > 0 {
            parts.push(format!(
                "{count} {name}{}",
                if count == 1 { "" } else { "s" }
            ));
        }
    }
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_durations() {
        assert_eq!(parse("10m"), Some(600));
        assert_eq!(parse("1d12h"), Some(129_600));
        assert_eq!(parse("1D 12H"), Some(129_600));
        assert_eq!(parse("4w"), Some(2_419_200));
    }

    #[test]
    fn rejects_invalid_durations() {
        for text in [
            "",
            "10",
            "m",
            "0m",
            "10x",
            "-5m",
            "1h30",
            "99999999999999999999w",
        ] {
            assert_eq!(parse(text), None, "{text}");
        }
    }

    #[test]
    fn optional_durations_are_permanent_when_left_out_but_never_when_mistyped() {
        assert_eq!(parse_option(None).unwrap(), None);
        assert_eq!(parse_option(Some("7d")).unwrap(), Some(604_800));
        assert!(parse_option(Some("7 days")).is_err());
        assert!(parse_option(Some("99999w")).is_err());
    }

    #[test]
    fn formats_durations() {
        assert_eq!(format(129_600), "1 day 12 hours");
        assert_eq!(format(61), "1 minute 1 second");
    }
}
