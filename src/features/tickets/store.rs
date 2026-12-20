use poise::serenity_prelude::{ChannelId, MessageId, RoleId, UserId};

use super::schema::{self, Kind, Setting};
use crate::db::Db;
use crate::settings::Settings;

/// A panel, option, form, field or profile, with its settings.
#[derive(Default)]
pub struct Item {
    pub id: i64,
    pub kind: Kind,
    pub parent_id: Option<i64>,
    pub name: String,
    settings: Settings,
}

impl Item {
    /// The saved value, or the default if it was never changed.
    pub fn get(&self, key: &str) -> &str {
        self.settings
            .text(key)
            .unwrap_or_else(|| schema::find(self.kind, key).map_or("", |setting| setting.default))
    }

    pub fn is_on(&self, key: &str) -> bool {
        self.get(key) == "on"
    }

    pub fn has(&self, key: &str, choice: &str) -> bool {
        self.get(key)
            .split_whitespace()
            .any(|value| value == choice)
    }

    pub fn roles(&self, key: &str) -> Vec<RoleId> {
        self.settings.roles(key)
    }

    pub fn channel(&self, key: &str) -> Option<ChannelId> {
        self.settings.channel(key)
    }

    pub fn number(&self, key: &str) -> i64 {
        self.get(key).parse().unwrap_or(0)
    }
}

/// Every ticket item, in order. It's small, so it's always loaded whole.
pub struct Config {
    pub global: Item,
    items: Vec<Item>,
    /// Default settings, for tickets whose panel or option was removed.
    no_panel: Item,
    no_option: Item,
}

impl Config {
    pub fn get(&self, id: i64) -> Option<&Item> {
        if id == 0 {
            return Some(&self.global);
        }
        self.items.iter().find(|item| item.id == id)
    }

    pub fn panel(&self, id: i64) -> &Item {
        let found = self.get(id).filter(|item| item.kind == Kind::Panel);
        found.unwrap_or(&self.no_panel)
    }

    pub fn option(&self, id: i64) -> &Item {
        let found = self.get(id).filter(|item| item.kind == Kind::Option);
        found.unwrap_or(&self.no_option)
    }

    #[cfg(test)]
    pub fn take(&mut self, id: i64) -> Option<Item> {
        let at = self.items.iter().position(|item| item.id == id)?;
        Some(self.items.remove(at))
    }

    pub fn all(&self, kind: Kind) -> impl Iterator<Item = &Item> {
        self.items.iter().filter(move |item| item.kind == kind)
    }

    pub fn children(&self, parent: i64) -> impl Iterator<Item = &Item> {
        let is_child = move |item: &&Item| item.parent_id == Some(parent);
        self.items.iter().filter(is_child)
    }

    pub fn profile(&self, user: UserId) -> Option<&Item> {
        let name = user.get().to_string();
        self.all(Kind::Profile).find(|item| item.name == name)
    }
}

#[derive(Clone, Debug, Default, sqlx::FromRow)]
pub struct Ticket {
    pub id: i64,
    pub panel_id: i64,
    pub option_id: i64,
    pub label: String,
    author_id: i64,
    channel_id: Option<i64>,
    pub is_thread: bool,
    pub state: String,
    pub opened_at: i64,
    pub answers: String,
    claimer_id: Option<i64>,
    pub claimed_by_trainee: bool,
    control_id: Option<i64>,
    home_id: Option<i64>,
    pub allowed: String,
    pub trainees: String,
    pub active_at: i64,
    pub reminded: bool,
    pub waiting_since: Option<i64>,
    pub alerted: bool,
    pub first_reply_at: Option<i64>,
    first_reply_by: Option<i64>,
    pub closed_automatically: bool,
    pub delete_at: Option<i64>,
    request_id: Option<i64>,
    request_by: Option<i64>,
    pub request_reason: Option<String>,
    pub request_ends_at: Option<i64>,
    log_channel_id: Option<i64>,
    log_id: Option<i64>,
    pub rating_asked_at: Option<i64>,
    pub rating: Option<i64>,
    pub rating_comment: Option<String>,
    rating_staff: Option<i64>,
}

fn id_of<T: From<u64>>(id: Option<i64>) -> Option<T> {
    id.map(|id| T::from(id as u64))
}

impl Ticket {
    /// A made-up ticket for previewing messages.
    pub fn example(option: Option<&Item>, user: UserId, now: i64) -> Self {
        Self {
            // Never a real ticket, so previews can't show anything from one.
            id: 0,
            panel_id: option.and_then(|option| option.parent_id).unwrap_or(0),
            option_id: option.map_or(0, |option| option.id),
            label: option.map_or("Support".into(), |option| option.name.clone()),
            author_id: db_id(user),
            claimer_id: Some(db_id(user)),
            state: "open".into(),
            opened_at: now,
            active_at: now,
            ..Default::default()
        }
    }

    pub fn author(&self) -> UserId {
        UserId::new(self.author_id as u64)
    }

    pub fn channel(&self) -> Option<ChannelId> {
        id_of(self.channel_id)
    }

    pub fn claimer(&self) -> Option<UserId> {
        id_of(self.claimer_id)
    }

    pub fn control(&self) -> Option<MessageId> {
        id_of(self.control_id)
    }

    pub fn home(&self) -> Option<ChannelId> {
        id_of(self.home_id)
    }

    pub fn first_reply_by(&self) -> Option<UserId> {
        id_of(self.first_reply_by)
    }

    pub fn request(&self) -> Option<MessageId> {
        id_of(self.request_id)
    }

    pub fn requester(&self) -> Option<UserId> {
        id_of(self.request_by)
    }

    pub fn log(&self) -> Option<(ChannelId, MessageId)> {
        id_of(self.log_channel_id).zip(id_of(self.log_id))
    }

    pub fn rating_staff(&self) -> Option<UserId> {
        id_of(self.rating_staff)
    }

    pub fn is_open(&self) -> bool {
        self.state == "open"
    }

    pub fn is_closed(&self) -> bool {
        self.state == "closed"
    }

    /// Members let in by hand.
    pub fn allowed_users(&self) -> Vec<UserId> {
        marked(&self.allowed, 'u')
    }

    /// Roles let in by hand.
    pub fn allowed_roles(&self) -> Vec<RoleId> {
        marked(&self.allowed, 'r')
    }

    /// What one trainee was given in this ticket: `speak`, `claim` or `close`.
    pub fn trainee_can(&self, user: UserId, what: &str) -> bool {
        self.trainee_list()
            .iter()
            .any(|(id, can)| *id == user && can.split(',').any(|can| can == what))
    }

    pub fn trainee_list(&self) -> Vec<(UserId, &str)> {
        self.trainees
            .split_whitespace()
            .filter_map(|entry| entry.split_once(':'))
            .filter_map(|(id, can)| {
                Some((UserId::from(id.parse::<std::num::NonZeroU64>().ok()?), can))
            })
            .collect()
    }
}

/// Reads the IDs with a mark in front from a list like `u1 r2`.
pub fn marked<T: From<std::num::NonZeroU64>>(list: &str, mark: char) -> Vec<T> {
    list.split_whitespace()
        .filter_map(|entry| entry.strip_prefix(mark)?.parse().ok())
        .map(|id: std::num::NonZeroU64| id.into())
        .collect()
}

pub fn mark(id: impl Into<u64>, is_role: bool) -> String {
    format!("{}{}", if is_role { 'r' } else { 'u' }, id.into())
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct Event {
    pub ticket_id: i64,
    pub kind: String,
    user_id: Option<i64>,
    pub reason: String,
    pub at: i64,
}

impl Event {
    pub fn user(&self) -> Option<UserId> {
        id_of(self.user_id)
    }
}

#[derive(Debug, sqlx::FromRow)]
pub struct Note {
    pub id: i64,
    pub ticket_id: i64,
    author_id: i64,
    pub text: String,
    pub at: i64,
}

impl Note {
    pub fn author(&self) -> UserId {
        UserId::new(self.author_id as u64)
    }
}

/// What's needed to open a ticket.
pub struct NewTicket<'a> {
    pub panel_id: i64,
    pub option_id: i64,
    pub label: &'a str,
    pub author: UserId,
    pub answers: &'a str,
    /// How many the author may have open on this panel, this one included.
    pub limit: i64,
    pub now: i64,
}

fn db_id(id: impl Into<u64>) -> i64 {
    id.into() as i64
}

type Result<T> = anyhow::Result<T>;

impl Db {
    pub async fn ticket_config(&self) -> Result<Config> {
        let items: Vec<(i64, String, Option<i64>, String)> = sqlx::query_as(
            "SELECT id, kind, parent_id, name FROM ticket_items ORDER BY position, id",
        )
        .fetch_all(self.pool())
        .await?;
        let rows: Vec<(i64, String, String)> =
            sqlx::query_as("SELECT item_id, key, value FROM ticket_settings")
                .fetch_all(self.pool())
                .await?;
        let settings = |id| {
            let rows = rows.iter().filter(|row| row.0 == id);
            Settings::from_rows(rows.map(|row| (row.1.clone(), row.2.clone())).collect())
        };
        Ok(Config {
            no_panel: Item {
                kind: Kind::Panel,
                ..Default::default()
            },
            no_option: Item {
                kind: Kind::Option,
                ..Default::default()
            },
            global: Item {
                name: "Ticket settings".into(),
                settings: settings(0),
                ..Default::default()
            },
            items: items
                .into_iter()
                .map(|(id, kind, parent_id, name)| Item {
                    id,
                    kind: Kind::parse(&kind),
                    parent_id,
                    name,
                    settings: settings(id),
                })
                .collect(),
        })
    }

    pub async fn add_ticket_item(
        &self,
        kind: Kind,
        parent: Option<i64>,
        name: &str,
    ) -> Result<i64> {
        let result = sqlx::query(
            "INSERT INTO ticket_items (kind, parent_id, name, position) VALUES (?, ?, ?,
             (SELECT COALESCE(MAX(position), 0) + 1 FROM ticket_items))",
        )
        .bind(kind.name())
        .bind(parent)
        .bind(name)
        .execute(self.pool())
        .await?;
        Ok(result.last_insert_rowid())
    }

    pub async fn rename_ticket_item(&self, id: i64, name: &str) -> Result<()> {
        sqlx::query("UPDATE ticket_items SET name = ? WHERE id = ?")
            .bind(name)
            .bind(id)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    /// Removes an item with everything in it.
    pub async fn remove_ticket_item(&self, id: i64) -> Result<()> {
        // Children first, so the trigger clears their settings too.
        sqlx::query("DELETE FROM ticket_items WHERE parent_id = ?")
            .bind(id)
            .execute(self.pool())
            .await?;
        sqlx::query("DELETE FROM ticket_items WHERE id = ?")
            .bind(id)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    /// Swaps the places of two items.
    pub async fn swap_ticket_items(&self, one: i64, two: i64) -> Result<()> {
        sqlx::query(
            "UPDATE ticket_items SET position =
             (SELECT SUM(position) FROM ticket_items WHERE id IN (?1, ?2)) - position
             WHERE id IN (?1, ?2)",
        )
        .bind(one)
        .bind(two)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// Saves a setting. `None` goes back to the default.
    pub async fn set_ticket(&self, item: i64, key: &str, value: Option<&str>) -> Result<()> {
        match value {
            Some(value) => {
                sqlx::query("INSERT OR REPLACE INTO ticket_settings VALUES (?, ?, ?)")
                    .bind(item)
                    .bind(key)
                    .bind(value)
                    .execute(self.pool())
                    .await?
            }
            None => {
                sqlx::query("DELETE FROM ticket_settings WHERE item_id = ? AND key = ?")
                    .bind(item)
                    .bind(key)
                    .execute(self.pool())
                    .await?
            }
        };
        Ok(())
    }

    /// Points every setting that used a replaced channel at the new one.
    pub async fn move_ticket_channel(&self, old: ChannelId, new: ChannelId) -> Result<()> {
        sqlx::query("UPDATE ticket_settings SET value = ? WHERE value = ?")
            .bind(new.get().to_string())
            .bind(old.get().to_string())
            .execute(self.pool())
            .await?;
        Ok(())
    }

    /// Returns `None` if the author already has too many open tickets on the panel.
    pub async fn open_ticket(&self, new: NewTicket<'_>) -> Result<Option<i64>> {
        let result = sqlx::query(
            "INSERT INTO tickets (panel_id, option_id, label, author_id, answers, opened_at,
                                  active_at, waiting_since)
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?6, ?6
             WHERE (SELECT COUNT(*) FROM tickets
                    WHERE panel_id = ?1 AND author_id = ?4 AND state = 'open') < ?7",
        )
        .bind(new.panel_id)
        .bind(new.option_id)
        .bind(new.label)
        .bind(db_id(new.author))
        .bind(new.answers)
        .bind(new.now)
        .bind(new.limit)
        .execute(self.pool())
        .await?;
        Ok((result.rows_affected() > 0).then(|| result.last_insert_rowid()))
    }

    /// Forgets a ticket whose channel couldn't be created.
    pub async fn discard_ticket(&self, id: i64) -> Result<()> {
        sqlx::query("DELETE FROM tickets WHERE id = ? AND channel_id IS NULL")
            .bind(id)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    pub async fn ticket(&self, id: i64) -> Result<Option<Ticket>> {
        Ok(sqlx::query_as("SELECT * FROM tickets WHERE id = ?")
            .bind(id)
            .fetch_optional(self.pool())
            .await?)
    }

    /// The ticket a channel belongs to, unless it's deleted.
    pub async fn ticket_in(&self, channel: ChannelId) -> Result<Option<Ticket>> {
        Ok(
            sqlx::query_as("SELECT * FROM tickets WHERE channel_id = ? AND state != 'deleted'")
                .bind(db_id(channel))
                .fetch_optional(self.pool())
                .await?,
        )
    }

    pub async fn last_ticket(&self) -> Result<i64> {
        let last = sqlx::query_scalar("SELECT COALESCE(MAX(id), 0) FROM tickets");
        Ok(last.fetch_one(self.pool()).await?)
    }

    pub async fn tickets(&self) -> Result<Vec<Ticket>> {
        Ok(sqlx::query_as("SELECT * FROM tickets ORDER BY id DESC")
            .fetch_all(self.pool())
            .await?)
    }

    /// Every ticket that still has a channel.
    pub async fn live_tickets(&self) -> Result<Vec<Ticket>> {
        Ok(sqlx::query_as(
            "SELECT * FROM tickets WHERE state != 'deleted' AND channel_id IS NOT NULL
             ORDER BY id DESC",
        )
        .fetch_all(self.pool())
        .await?)
    }

    pub async fn set_ticket_channel(
        &self,
        id: i64,
        channel: ChannelId,
        is_thread: bool,
    ) -> Result<()> {
        sqlx::query("UPDATE tickets SET channel_id = ?, is_thread = ? WHERE id = ?")
            .bind(db_id(channel))
            .bind(is_thread)
            .bind(id)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    pub async fn set_ticket_home(&self, id: i64, category: Option<ChannelId>) -> Result<()> {
        sqlx::query("UPDATE tickets SET home_id = ? WHERE id = ?")
            .bind(category.map(db_id))
            .bind(id)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    pub async fn set_ticket_control(&self, id: i64, message: Option<MessageId>) -> Result<()> {
        sqlx::query("UPDATE tickets SET control_id = ? WHERE id = ?")
            .bind(message.map(db_id))
            .bind(id)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    /// Changes who has claimed an open ticket. Returns false if it isn't as it was when
    /// `ticket` was read, for example because someone else was faster.
    pub async fn claim_ticket(
        &self,
        ticket: &Ticket,
        claimer: Option<UserId>,
        is_trainee: bool,
    ) -> Result<bool> {
        let result = sqlx::query(
            "UPDATE tickets SET claimer_id = ?, claimed_by_trainee = ?
             WHERE id = ? AND state = 'open' AND claimer_id IS ?",
        )
        .bind(claimer.map(db_id))
        .bind(is_trainee)
        .bind(ticket.id)
        .bind(ticket.claimer_id)
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn move_ticket(&self, id: i64, panel: i64, option: i64, label: &str) -> Result<bool> {
        let result = sqlx::query(
            "UPDATE tickets SET panel_id = ?, option_id = ?, label = ?
             WHERE id = ? AND state = 'open'",
        )
        .bind(panel)
        .bind(option)
        .bind(label)
        .bind(id)
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Returns false if the ticket wasn't open.
    pub async fn close_ticket(
        &self,
        id: i64,
        automatically: bool,
        delete_at: Option<i64>,
    ) -> Result<bool> {
        let result = sqlx::query(
            "UPDATE tickets SET state = 'closed', closed_automatically = ?, delete_at = ?,
                    waiting_since = NULL, request_id = NULL, request_ends_at = NULL
             WHERE id = ? AND state = 'open'",
        )
        .bind(automatically)
        .bind(delete_at)
        .bind(id)
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Returns false if the ticket wasn't closed.
    pub async fn reopen_ticket(&self, id: i64, now: i64) -> Result<bool> {
        let result = sqlx::query(
            "UPDATE tickets SET state = 'open', closed_automatically = 0, delete_at = NULL,
                    active_at = ?, reminded = 0, alerted = 0
             WHERE id = ? AND state = 'closed'",
        )
        .bind(now)
        .bind(id)
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Starts the countdown to deleting a ticket. Returns false if it's already running.
    pub async fn start_deleting_ticket(&self, id: i64, delete_at: i64) -> Result<bool> {
        let result = sqlx::query(
            "UPDATE tickets SET state = 'deleting', delete_at = ?, waiting_since = NULL,
                    request_id = NULL, request_ends_at = NULL
             WHERE id = ? AND state IN ('open', 'closed')",
        )
        .bind(delete_at)
        .bind(id)
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn finish_deleting_ticket(&self, id: i64) -> Result<bool> {
        let result = sqlx::query(
            "UPDATE tickets SET state = 'deleted', delete_at = NULL WHERE id = ? AND state != 'deleted'",
        )
        .bind(id)
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Changes when a ticket is deleted. Returns false if that changed in the meantime.
    pub async fn postpone_ticket_delete(
        &self,
        ticket: &Ticket,
        delete_at: Option<i64>,
    ) -> Result<bool> {
        let result = sqlx::query("UPDATE tickets SET delete_at = ? WHERE id = ? AND delete_at = ?")
            .bind(delete_at)
            .bind(ticket.id)
            .bind(ticket.delete_at)
            .execute(self.pool())
            .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn ticket_author_wrote(&self, id: i64, now: i64) -> Result<()> {
        sqlx::query(
            "UPDATE tickets SET active_at = ?1, reminded = 0,
                    waiting_since = COALESCE(waiting_since, ?1)
             WHERE id = ?2 AND state = 'open'",
        )
        .bind(now)
        .bind(id)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    pub async fn ticket_staff_wrote(
        &self,
        id: i64,
        staff: UserId,
        now: i64,
        keep_alerted: bool,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE tickets SET active_at = ?1, waiting_since = NULL, alerted = alerted AND ?2,
                    first_reply_by = COALESCE(first_reply_by, ?3),
                    first_reply_at = COALESCE(first_reply_at, ?1)
             WHERE id = ?4 AND state = 'open'",
        )
        .bind(now)
        .bind(keep_alerted)
        .bind(db_id(staff))
        .bind(id)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    pub async fn ticket_reminded(&self, id: i64) -> Result<()> {
        sqlx::query("UPDATE tickets SET reminded = 1 WHERE id = ?")
            .bind(id)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    pub async fn ticket_alerted(&self, id: i64) -> Result<()> {
        sqlx::query("UPDATE tickets SET alerted = 1 WHERE id = ?")
            .bind(id)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    pub async fn set_ticket_allowed(&self, id: i64, allowed: &str) -> Result<()> {
        sqlx::query("UPDATE tickets SET allowed = ? WHERE id = ?")
            .bind(allowed)
            .bind(id)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    pub async fn set_ticket_trainees(&self, id: i64, trainees: &str) -> Result<()> {
        sqlx::query("UPDATE tickets SET trainees = ? WHERE id = ?")
            .bind(trainees)
            .bind(id)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    pub async fn request_ticket_close(
        &self,
        id: i64,
        message: MessageId,
        staff: UserId,
        reason: &str,
        ends_at: Option<i64>,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE tickets SET request_id = ?, request_by = ?, request_reason = ?,
                    request_ends_at = ? WHERE id = ? AND state = 'open'",
        )
        .bind(db_id(message))
        .bind(db_id(staff))
        .bind(reason)
        .bind(ends_at)
        .bind(id)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    pub async fn end_ticket_request(&self, id: i64) -> Result<()> {
        sqlx::query("UPDATE tickets SET request_id = NULL, request_ends_at = NULL WHERE id = ?")
            .bind(id)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    pub async fn set_ticket_log(
        &self,
        id: i64,
        channel: ChannelId,
        message: MessageId,
    ) -> Result<()> {
        sqlx::query("UPDATE tickets SET log_channel_id = ?, log_id = ? WHERE id = ?")
            .bind(db_id(channel))
            .bind(db_id(message))
            .bind(id)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    /// Returns false if the creator was already asked.
    pub async fn ask_ticket_rating(&self, id: i64, now: i64) -> Result<bool> {
        let result = sqlx::query(
            "UPDATE tickets SET rating_asked_at = ? WHERE id = ? AND rating_asked_at IS NULL",
        )
        .bind(now)
        .bind(id)
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Returns false if the ticket was already rated.
    pub async fn rate_ticket(&self, id: i64, stars: i64, comment: &str) -> Result<bool> {
        let result = sqlx::query(
            "UPDATE tickets SET rating = ?, rating_comment = ? WHERE id = ? AND rating IS NULL",
        )
        .bind(stars)
        .bind(comment)
        .bind(id)
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn credit_ticket_staff(&self, id: i64, staff: UserId) -> Result<bool> {
        let result = sqlx::query(
            "UPDATE tickets SET rating_staff = ? WHERE id = ? AND rating_staff IS NULL",
        )
        .bind(db_id(staff))
        .bind(id)
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn add_ticket_event(
        &self,
        ticket: i64,
        kind: &str,
        user: Option<UserId>,
        reason: &str,
        now: i64,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO ticket_events (ticket_id, kind, user_id, reason, at)
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(ticket)
        .bind(kind)
        .bind(user.map(db_id))
        .bind(reason)
        .bind(now)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    pub async fn ticket_events(&self, ticket: i64) -> Result<Vec<Event>> {
        Ok(
            sqlx::query_as("SELECT * FROM ticket_events WHERE ticket_id = ? ORDER BY id")
                .bind(ticket)
                .fetch_all(self.pool())
                .await?,
        )
    }

    pub async fn all_ticket_events(&self) -> Result<Vec<Event>> {
        Ok(sqlx::query_as("SELECT * FROM ticket_events ORDER BY id")
            .fetch_all(self.pool())
            .await?)
    }

    /// Changes the reason of the latest event of a kind. Returns false if there's none.
    pub async fn set_ticket_reason(&self, ticket: i64, kind: &str, reason: &str) -> Result<bool> {
        let result = sqlx::query(
            "UPDATE ticket_events SET reason = ? WHERE id =
             (SELECT MAX(id) FROM ticket_events WHERE ticket_id = ? AND kind = ?)",
        )
        .bind(reason)
        .bind(ticket)
        .bind(kind)
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Returns false if the ticket has as many notes as it can.
    pub async fn add_ticket_note(
        &self,
        ticket: i64,
        author: UserId,
        text: &str,
        now: i64,
    ) -> Result<bool> {
        let result = sqlx::query(
            "INSERT INTO ticket_notes (ticket_id, author_id, text, at) SELECT ?1, ?2, ?3, ?4
             WHERE (SELECT COUNT(*) FROM ticket_notes WHERE ticket_id = ?1) < 50",
        )
        .bind(ticket)
        .bind(db_id(author))
        .bind(text)
        .bind(now)
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// A ticket's notes, newest first.
    pub async fn ticket_notes(&self, ticket: i64) -> Result<Vec<Note>> {
        Ok(
            sqlx::query_as("SELECT * FROM ticket_notes WHERE ticket_id = ? ORDER BY id DESC")
                .bind(ticket)
                .fetch_all(self.pool())
                .await?,
        )
    }

    /// Notes on every ticket a member opened, newest first.
    pub async fn ticket_notes_about(&self, author: UserId) -> Result<Vec<Note>> {
        Ok(sqlx::query_as(
            "SELECT ticket_notes.* FROM ticket_notes JOIN tickets ON tickets.id = ticket_id
             WHERE tickets.author_id = ? ORDER BY ticket_notes.id DESC LIMIT 200",
        )
        .bind(db_id(author))
        .fetch_all(self.pool())
        .await?)
    }

    pub async fn remove_ticket_note(&self, id: i64) -> Result<()> {
        sqlx::query("DELETE FROM ticket_notes WHERE id = ?")
            .bind(id)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    pub async fn save_transcript(&self, ticket: i64, html: &str, now: i64) -> Result<()> {
        sqlx::query("INSERT OR REPLACE INTO ticket_transcripts VALUES (?, ?, ?)")
            .bind(ticket)
            .bind(html)
            .bind(now)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    pub async fn transcript(&self, ticket: i64) -> Result<Option<String>> {
        Ok(
            sqlx::query_scalar("SELECT html FROM ticket_transcripts WHERE ticket_id = ?")
                .bind(ticket)
                .fetch_optional(self.pool())
                .await?,
        )
    }
}

/// Used by the editor to show what a setting is set to.
impl Item {
    pub fn saved(&self, setting: &Setting) -> Option<&str> {
        self.settings.text(setting.key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn open(db: &Db, limit: i64) -> Option<i64> {
        let new = NewTicket {
            panel_id: 1,
            option_id: 2,
            label: "Support",
            author: UserId::new(7),
            answers: "[]",
            limit,
            now: 100,
        };
        db.open_ticket(new).await.unwrap()
    }

    #[tokio::test]
    async fn the_open_limit_counts_only_open_tickets() {
        let db = crate::db::memory().await;
        let first = open(&db, 1).await.unwrap();
        assert_eq!(open(&db, 1).await, None);
        assert!(db.close_ticket(first, false, None).await.unwrap());
        assert!(open(&db, 1).await.is_some());
    }

    #[tokio::test]
    async fn each_step_only_happens_once() {
        let db = crate::db::memory().await;
        let id = open(&db, 1).await.unwrap();
        let ticket = db.ticket(id).await.unwrap().unwrap();
        // Two staff press Claim at the same time.
        let (one, two) = (UserId::new(8), UserId::new(9));
        assert!(db.claim_ticket(&ticket, Some(one), false).await.unwrap());
        assert!(!db.claim_ticket(&ticket, Some(two), false).await.unwrap());

        assert!(!db.reopen_ticket(id, 1).await.unwrap());
        assert!(db.close_ticket(id, false, Some(5)).await.unwrap());
        assert!(!db.close_ticket(id, false, None).await.unwrap());
        assert!(db.reopen_ticket(id, 1).await.unwrap());
        assert!(db.start_deleting_ticket(id, 5).await.unwrap());
        assert!(!db.start_deleting_ticket(id, 5).await.unwrap());
        assert!(!db.reopen_ticket(id, 1).await.unwrap());
    }

    #[tokio::test]
    async fn waiting_starts_with_the_first_unanswered_message() {
        let db = crate::db::memory().await;
        let id = open(&db, 1).await.unwrap();
        db.ticket_staff_wrote(id, UserId::new(8), 150, false)
            .await
            .unwrap();
        db.ticket_author_wrote(id, 200).await.unwrap();
        db.ticket_author_wrote(id, 300).await.unwrap();
        db.ticket_staff_wrote(id, UserId::new(9), 400, false)
            .await
            .unwrap();
        let ticket = db.ticket(id).await.unwrap().unwrap();
        assert_eq!(ticket.waiting_since, None);
        assert_eq!(ticket.first_reply_at, Some(150));
        assert_eq!(ticket.first_reply_by(), Some(UserId::new(8)));

        db.ticket_author_wrote(id, 500).await.unwrap();
        db.ticket_author_wrote(id, 600).await.unwrap();
        let ticket = db.ticket(id).await.unwrap().unwrap();
        assert_eq!((ticket.waiting_since, ticket.active_at), (Some(500), 600));
    }

    #[tokio::test]
    async fn removing_a_panel_removes_its_options_and_settings() {
        let db = crate::db::memory().await;
        let panel = db.add_ticket_item(Kind::Panel, None, "A").await.unwrap();
        let one = db.add_ticket_item(Kind::Option, Some(panel), "1");
        let one = one.await.unwrap();
        let two = db.add_ticket_item(Kind::Option, Some(panel), "2");
        let two = two.await.unwrap();
        db.set_ticket(one, "creator_can_close", Some("off"))
            .await
            .unwrap();
        db.swap_ticket_items(one, two).await.unwrap();

        let config = db.ticket_config().await.unwrap();
        let order: Vec<_> = config.children(panel).map(|item| item.id).collect();
        assert_eq!(order, [two, one]);
        assert!(!config.get(one).unwrap().is_on("creator_can_close"));
        // Never changed, so it has its default.
        assert!(config.get(two).unwrap().is_on("creator_can_close"));

        db.remove_ticket_item(panel).await.unwrap();
        let config = db.ticket_config().await.unwrap();
        assert!(config.get(one).is_none());
        let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ticket_settings")
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!(left, 0);
    }
}
