//! `/tickets stats`

use std::collections::HashMap;

use jiff::ToSpan;
use jiff::civil::date;
use jiff::tz::TimeZone;
use poise::serenity_prelude as serenity;
use serenity::{CreateActionRow, CreateButton, CreateEmbed, UserId};

use super::press::View;
use super::store::{Event, Ticket};
use crate::duration;
use crate::modlog::BLUE;

pub const SECTIONS: &[(&str, &str)] = &[
    ("overview", "Overview"),
    ("options", "Options"),
    ("staff", "Staff"),
];

/// The times to count, from the start up to but not including the end.
pub type Window = std::ops::Range<i64>;

/// Reads `2w`, `today`, `2026`, `03/2026` or `all`.
pub fn window(text: &str, now: i64, zone: &TimeZone) -> Option<Window> {
    let text = text.trim().to_lowercase();
    let start = |date: jiff::civil::Date| {
        let time = date.at(0, 0, 0, 0).to_zoned_datetime(zone.clone()).ok()?;
        Some(time.timestamp().as_second())
    };
    if text == "all" {
        return Some(0..now + 1);
    }
    if text == "today" {
        let now_there = jiff::Timestamp::from_second(now).ok()?;
        let today = now_there.to_zoned_datetime(zone.clone()).date();
        return Some(start(today)?..now + 1);
    }
    let year = |text: &str| text.parse().ok().filter(|y| (2015..=2100).contains(y));
    if let Some((month, text)) = text.split_once('/') {
        let month = month.parse().ok().filter(|m| (1..=12).contains(m))?;
        let first = date(year(text)?, month, 1);
        return Some(start(first)?..start(first.checked_add(1.month()).ok()?)?);
    }
    if let Some(year) = year(&text) {
        return Some(start(date(year, 1, 1))?..start(date(year + 1, 1, 1))?);
    }
    let secs = duration::parse(&text)? as i64;
    Some((now - secs).max(0)..now + 1)
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Work {
    pub claims: usize,
    pub closes: usize,
    pub deletes: usize,
    pub first_replies: Vec<i64>,
    pub ratings: Vec<i64>,
}

impl Work {
    fn total(&self) -> usize {
        self.claims + self.closes + self.deletes + self.first_replies.len()
    }
}

/// What each staff member did. Work on their own tickets doesn't count.
pub fn work(
    tickets: &[Ticket],
    events: &[Event],
    window: &Window,
    bot: UserId,
) -> HashMap<UserId, Work> {
    let by_id: HashMap<_, _> = tickets.iter().map(|ticket| (ticket.id, ticket)).collect();
    let mut all: HashMap<UserId, Work> = HashMap::new();
    for event in events.iter().filter(|event| window.contains(&event.at)) {
        let Some(user) = event.user().filter(|user| *user != bot) else {
            continue;
        };
        if by_id
            .get(&event.ticket_id)
            .is_none_or(|t| t.author() == user)
        {
            continue;
        }
        let count = match event.kind.as_str() {
            "claim" => |work: &mut Work| work.claims += 1,
            "close" => |work: &mut Work| work.closes += 1,
            "delete" => |work: &mut Work| work.deletes += 1,
            _ => continue,
        };
        count(all.entry(user).or_default());
    }
    for ticket in tickets {
        if let Some((user, at)) = ticket.first_reply_by().zip(ticket.first_reply_at)
            && window.contains(&at)
        {
            let waited = at - ticket.opened_at;
            all.entry(user).or_default().first_replies.push(waited);
        }
        if let Some((user, stars)) = ticket.rating_staff().zip(ticket.rating)
            && window.contains(&ticket.rating_asked_at.unwrap_or(ticket.opened_at))
        {
            all.entry(user).or_default().ratings.push(stars);
        }
    }
    all
}

fn average(values: &[i64]) -> Option<f64> {
    let total: i64 = values.iter().sum();
    (!values.is_empty()).then(|| total as f64 / values.len() as f64)
}

fn wait(values: &[i64]) -> String {
    average(values).map_or("None yet".to_owned(), |secs| {
        duration::format((secs as u64).max(1))
    })
}

fn rating(values: &[i64]) -> String {
    average(values).map_or("None yet".to_owned(), |stars| {
        format!("{stars:.1} from {}", values.len())
    })
}

/// Staff with the most work first.
fn ranked(work: HashMap<UserId, Work>) -> Vec<(UserId, Work)> {
    let mut all: Vec<_> = work.into_iter().collect();
    all.sort_by_key(|(user, work)| (std::cmp::Reverse(work.total()), *user));
    all
}

fn line(user: UserId, work: &Work) -> String {
    format!(
        "<@{user}>: {} claimed, {} closed, {} deleted, first reply {}, rating {}",
        work.claims,
        work.closes,
        work.deletes,
        wait(&work.first_replies),
        rating(&work.ratings)
    )
}

/// Options by how many tickets they opened, most first.
fn by_option(tickets: &[&Ticket]) -> Vec<(String, usize)> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for ticket in tickets {
        *counts.entry(&ticket.label).or_default() += 1;
    }
    let mut all: Vec<_> = counts.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
    all.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    all
}

fn list(lines: impl Iterator<Item = String>) -> String {
    let mut out = String::new();
    for line in lines {
        // An embed holds 4096 characters.
        if out.len() + line.len() > 3900 {
            out.push('…');
            break;
        }
        out.push_str(&line);
        out.push('\n');
    }
    if out.is_empty() {
        out.push_str("Nothing in this time.");
    }
    out
}

pub struct Report<'a> {
    pub tickets: &'a [Ticket],
    pub events: &'a [Event],
    pub window: Window,
    /// The window as it was typed.
    pub name: &'a str,
    pub bot: UserId,
}

impl Report<'_> {
    pub fn server(&self, section: &str) -> View {
        let opened: Vec<_> = self
            .tickets
            .iter()
            .filter(|ticket| self.window.contains(&ticket.opened_at))
            .collect();
        let staff = ranked(work(self.tickets, self.events, &self.window, self.bot));
        let embed = CreateEmbed::new()
            .title(format!("Ticket stats: {}", self.name))
            .color(BLUE);
        let embed = match section {
            "staff" => embed.description(list(staff.iter().map(|(user, work)| line(*user, work)))),
            "options" => embed.description(list(by_option(&opened).into_iter().map(
                |(label, count)| {
                    let now = self.tickets.iter();
                    let now = now.filter(|t| t.is_open() && t.label == label);
                    let claimed = now.clone().filter(|t| t.claimer().is_some()).count();
                    format!(
                        "**{label}**: {count} opened, {} open now, {claimed} claimed",
                        now.count()
                    )
                },
            ))),
            _ => self.overview(embed, &opened, &staff),
        };
        let buttons = SECTIONS.iter().map(|(key, label)| {
            CreateButton::new(format!("t:stats:{key}:{}", self.name))
                .label(*label)
                .style(serenity::ButtonStyle::Secondary)
                .disabled(*key == section)
        });
        (embed, vec![CreateActionRow::Buttons(buttons.collect())])
    }

    fn overview(
        &self,
        embed: CreateEmbed,
        opened: &[&Ticket],
        staff: &[(UserId, Work)],
    ) -> CreateEmbed {
        let count = |kind: &str| {
            let all = self.events.iter();
            let all = all.filter(|e| e.kind == kind && self.window.contains(&e.at));
            all.count().to_string()
        };
        let open = self.tickets.iter().filter(|ticket| ticket.is_open());
        let claimed = open.clone().filter(|t| t.claimer().is_some()).count();
        let replies: Vec<_> = staff
            .iter()
            .flat_map(|(_, work)| work.first_replies.clone())
            .collect();
        let ratings: Vec<_> = self
            .tickets
            .iter()
            .filter(|t| {
                self.window
                    .contains(&t.rating_asked_at.unwrap_or(t.opened_at))
            })
            .filter_map(|ticket| ticket.rating)
            .collect();
        let top_staff = staff.iter().filter(|(_, work)| work.total() > 0).take(3);
        let top_staff = top_staff.map(|(user, work)| format!("<@{user}>: {}", work.total()));
        let top_options = by_option(opened).into_iter().take(5);
        let top_options = top_options.map(|(label, count)| format!("{label}: {count}"));
        embed
            .field("Opened", opened.len().to_string(), true)
            .field("Closed", count("close"), true)
            .field("Deleted", count("delete"), true)
            .field("Open now", open.count().to_string(), true)
            .field("Claimed now", claimed.to_string(), true)
            .field("Reopened", count("reopen"), true)
            .field("Average first reply", wait(&replies), true)
            .field("Average rating", rating(&ratings), true)
            .field("Opened in total", self.tickets.len().to_string(), true)
            .field("Top staff", list(top_staff), false)
            .field("Top options", list(top_options), false)
    }

    pub fn member(&self, user: UserId) -> CreateEmbed {
        let mut all = work(self.tickets, self.events, &self.window, self.bot);
        let work = all.remove(&user).unwrap_or_default();
        let now = self.tickets.iter();
        let now = now.filter(|t| t.is_open() && t.claimer() == Some(user));
        CreateEmbed::new()
            .title(format!("Ticket stats: {}", self.name))
            .color(BLUE)
            .description(format!("<@{user}>"))
            .field("Claimed", work.claims.to_string(), true)
            .field("Closed", work.closes.to_string(), true)
            .field("Deleted", work.deletes.to_string(), true)
            .field("Answered first", work.first_replies.len().to_string(), true)
            .field("Average first reply", wait(&work.first_replies), true)
            .field("Average rating", rating(&work.ratings), true)
            .field("Has claimed now", now.count().to_string(), true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::memory;
    use crate::features::tickets::store::NewTicket;

    #[test]
    fn windows_cover_what_they_say() {
        // Monday 2026-01-05 12:00 UTC.
        let now = 1_767_614_400;
        let utc = |text| window(text, now, &TimeZone::UTC);
        assert_eq!(utc("2h"), Some(now - 7200..now + 1));
        assert_eq!(utc("today"), Some(now - 12 * 3600..now + 1));
        assert_eq!(utc("01/2026"), Some(1_767_225_600..1_769_904_000));
        assert_eq!(utc("2026").unwrap().end, 1_798_761_600);
        assert_eq!(utc("all").unwrap().start, 0);
        for bad in ["", "13/2026", "1999", "soon"] {
            assert_eq!(utc(bad), None, "{bad}");
        }
    }

    #[tokio::test]
    async fn only_work_on_other_peoples_tickets_counts() {
        let db = memory().await;
        let (author, staff, bot) = (UserId::new(1), UserId::new(2), UserId::new(3));
        let new = NewTicket {
            panel_id: 1,
            option_id: 1,
            label: "Help",
            author,
            answers: "[]",
            limit: 1,
            now: 100,
        };
        let id = db.open_ticket(new).await.unwrap().unwrap();
        db.ticket_staff_wrote(id, staff, 160, false).await.unwrap();
        for (kind, user, at) in [
            ("claim", Some(staff), 110),
            ("close", Some(author), 120),
            ("close", Some(bot), 130),
            ("close", None, 140),
            ("close", Some(staff), 999),
            ("move", Some(staff), 150),
        ] {
            db.add_ticket_event(id, kind, user, "", at).await.unwrap();
        }
        let tickets = db.tickets().await.unwrap();
        let events = db.all_ticket_events().await.unwrap();
        let all = work(&tickets, &events, &(100..200), bot);
        let expected = Work {
            claims: 1,
            first_replies: vec![60],
            ..Default::default()
        };
        assert_eq!(all, HashMap::from([(staff, expected)]));
    }
}
