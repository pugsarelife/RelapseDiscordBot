//! Open hours, like `Mon-Fri 9:00-12:00, 13:00-17:00`, and time zones.

use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};

const DAY: i32 = 24 * 60;
const DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

#[derive(Debug, PartialEq)]
pub struct Hours {
    /// Day of the week from Monday, then start and end in minutes. The end is past
    /// midnight when it's more than a day.
    ranges: Vec<(usize, i32, i32)>,
}

pub fn zone(name: &str) -> Option<TimeZone> {
    TimeZone::get(name).ok()
}

impl Hours {
    /// Returns `None` if any line can't be understood.
    pub fn parse(text: &str) -> Option<Self> {
        let mut ranges = Vec::new();
        for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
            // The days end where the first time starts.
            let split = line.find(|c: char| c.is_ascii_digit())?;
            let days = days(&line[..split])?;
            for range in line[split..].split(',') {
                let (start, end) = range.split_once('-')?;
                let (start, mut end) = (minutes(start)?, minutes(end)?);
                if end <= start {
                    end += DAY;
                }
                ranges.extend(days.iter().map(|day| (*day, start, end)));
            }
        }
        (!ranges.is_empty()).then_some(Self { ranges })
    }

    pub fn is_open(&self, now: i64, zone: &TimeZone) -> bool {
        let Ok(now) = Timestamp::from_second(now) else {
            return true;
        };
        let now = now.to_zoned_datetime(zone.clone());
        let today = now.weekday().to_monday_zero_offset() as usize;
        let minute = i32::from(now.hour()) * 60 + i32::from(now.minute());
        self.ranges.iter().any(|(day, start, end)| {
            (*day == today && (*start..*end).contains(&minute))
                || ((*day + 1) % 7 == today && (*start..*end).contains(&(minute + DAY)))
        })
    }

    /// When the hours next start, in Unix seconds.
    pub fn next_open(&self, now: i64, zone: &TimeZone) -> Option<i64> {
        let start = Timestamp::from_second(now)
            .ok()?
            .to_zoned_datetime(zone.clone());
        let mut next = None;
        for offset in 0..=7 {
            let date = start.date().checked_add(offset.days()).ok()?;
            let weekday = date.weekday().to_monday_zero_offset() as usize;
            let today = self.ranges.iter().filter(|(day, ..)| *day == weekday);
            let times = today.filter_map(|(_, minute, _)| {
                let time = date.at((minute / 60) as i8, (minute % 60) as i8, 0, 0);
                Some(
                    time.to_zoned_datetime(zone.clone())
                        .ok()?
                        .timestamp()
                        .as_second(),
                )
            });
            next = times.filter(|time| *time > now).min();
            if next.is_some() {
                break;
            }
        }
        next
    }
}

fn days(text: &str) -> Option<Vec<usize>> {
    let day = |name: &str| {
        let name = name.trim();
        // "Mon" and "Monday" both work, "Mo" and "Monkey" don't.
        const FULL: [&str; 7] = [
            "monday",
            "tuesday",
            "wednesday",
            "thursday",
            "friday",
            "saturday",
            "sunday",
        ];
        (0..7).find(|i| name == DAYS[*i] || name == FULL[*i])
    };
    let mut found = Vec::new();
    for part in text.to_lowercase().split(',') {
        match part.trim() {
            "daily" | "" if text.trim().is_empty() || part.trim() == "daily" => found.extend(0..7),
            "weekdays" => found.extend(0..5),
            "weekends" => found.extend(5..7),
            part => match part.split_once('-') {
                Some((from, to)) => {
                    let (from, to) = (day(from)?, day(to)?);
                    let count = (to + 7 - from) % 7;
                    found.extend((0..=count).map(|step| (from + step) % 7));
                }
                None => found.push(day(part)?),
            },
        }
    }
    Some(found)
}

/// Reads `9`, `9:30`, `9am` or `5:30pm` as minutes since midnight.
fn minutes(text: &str) -> Option<i32> {
    let text = text.trim().to_lowercase();
    let (time, half) = match (text.strip_suffix("am"), text.strip_suffix("pm")) {
        (Some(time), _) => (time, Some(0)),
        (_, Some(time)) => (time, Some(12)),
        _ => (text.as_str(), None),
    };
    let (hour, minute) = time.trim().split_once(':').unwrap_or((time.trim(), "0"));
    let (mut hour, minute): (i32, i32) = (hour.parse().ok()?, minute.parse().ok()?);
    if let Some(half) = half {
        if !(1..=12).contains(&hour) {
            return None;
        }
        hour = hour % 12 + half;
    }
    let total = hour * 60 + minute;
    let valid = (0..60).contains(&minute) && hour >= 0 && total <= DAY;
    valid.then_some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Monday 2026-01-05 at midnight UTC.
    const MONDAY: i64 = 1_767_571_200;
    const HOUR: i64 = 3600;

    fn at(hours: &str, day: i64, hour: i64) -> bool {
        let hours = Hours::parse(hours).unwrap();
        hours.is_open(MONDAY + (day * 24 + hour) * HOUR, &TimeZone::UTC)
    }

    #[test]
    fn hours_are_open_only_when_they_say() {
        let hours = "Mon-Fri 9:00-12:00, 13-5pm\nSat, Sun 10am-2pm";
        assert!(at(hours, 0, 9) && at(hours, 4, 16) && at(hours, 6, 13));
        assert!(!at(hours, 0, 8) && !at(hours, 0, 12) && !at(hours, 4, 17) && !at(hours, 5, 14));
    }

    #[test]
    fn a_range_past_midnight_belongs_to_the_day_it_starts() {
        assert!(at("Sunday 22:00-2:00", 6, 23) && at("Sunday 22:00-2:00", 0, 1));
        assert!(!at("Sunday 22:00-2:00", 6, 1) && !at("Sunday 22:00-2:00", 0, 2));
        assert!(at("daily 0-24", 3, 23));
    }

    #[test]
    fn the_next_opening_is_found_across_the_week() {
        let hours = Hours::parse("Mon 9:00-17:00").unwrap();
        let next = |hour| hours.next_open(MONDAY + hour * HOUR, &TimeZone::UTC);
        assert_eq!(next(8), Some(MONDAY + 9 * HOUR));
        assert_eq!(next(18), Some(MONDAY + (7 * 24 + 9) * HOUR));
    }

    #[test]
    fn the_time_zone_counts() {
        let zone = zone("America/New_York").unwrap();
        let hours = Hours::parse("Mon 9-17").unwrap();
        assert!(!hours.is_open(MONDAY + 13 * HOUR, &zone));
        assert!(hours.is_open(MONDAY + 14 * HOUR, &zone));
    }

    #[test]
    fn mistakes_are_refused() {
        for bad in [
            "",
            "Mon",
            "Monkey 9-17",
            "Mon 9",
            "Mon 25-26",
            "Mon 13pm-2",
            "Mon 9:75-10",
        ] {
            assert_eq!(Hours::parse(bad), None, "{bad}");
        }
        assert!(zone("Mars/Base").is_none());
    }
}
