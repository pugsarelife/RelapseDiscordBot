//! Ticket timers, and what happens when someone writes in a ticket or it disappears.

use std::time::Duration;

use poise::serenity_prelude as serenity;
use serenity::{ChannelId, GuildChannel, Message, UserId};
use tracing::{error, warn};

use super::desk::{Desk, INACTIVE, LEFT, Outgoing};
use super::open::is_open_now;
use super::schema::Kind;
use super::store::{Item, Ticket};
use super::vars::secs;
use crate::{Data, Error, duration, wait_for_server};

const CHECK_EVERY: Duration = Duration::from_secs(5);
const RETRY_AFTER_SECS: i64 = 60;

#[derive(Debug, PartialEq)]
enum Due {
    Delete,
    /// The creator didn't answer a close request in time.
    Request,
    Close,
    Remind,
    Alert,
}

/// What should happen to a ticket now.
fn due(ticket: &Ticket, option: &Item, is_open_now: bool, now: i64) -> Option<Due> {
    if !ticket.is_open() {
        return ticket
            .delete_at
            .is_some_and(|at| at <= now)
            .then_some(Due::Delete);
    }
    if ticket.request_ends_at.is_some_and(|at| at <= now) {
        return Some(Due::Request);
    }
    let passed = |key: &str, since: i64| {
        let limit = secs(option, key);
        limit.is_some_and(|limit| limit > 0 && now - since >= limit as i64)
    };
    if let Some(since) = ticket.waiting_since {
        // Staff owe a reply, so the creator's silence doesn't count against them.
        let alert = !ticket.alerted && is_open_now && passed("staff_reply", since);
        return alert.then_some(Due::Alert);
    }
    if passed("auto_close", ticket.active_at) {
        Some(Due::Close)
    } else if !ticket.reminded && passed("inactivity", ticket.active_at) {
        Some(Due::Remind)
    } else {
        None
    }
}

pub async fn run(ctx: serenity::Context, data: Data) {
    let mut timer = tokio::time::interval(CHECK_EVERY);
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        timer.tick().await;
        wait_for_server(&ctx, &data).await;
        if let Err(err) = check_all(&ctx, &data).await {
            error!(?err, "failed to check ticket timers");
        }
    }
}

async fn check_all(ctx: &serenity::Context, data: &Data) -> Result<(), Error> {
    let tickets = data.db.live_tickets().await?;
    if tickets.is_empty() {
        return Ok(());
    }
    let desk = Desk::new(ctx, data).await?;
    let now = duration::now();
    for ticket in tickets {
        let option = desk.option(&ticket);
        let Some(due) = due(&ticket, option, is_open_now(&desk, option), now) else {
            continue;
        };
        if let Err(err) = handle(&desk, &ticket, &due).await {
            warn!(?err, ticket = ticket.id, ?due, "a ticket timer failed");
            if due == Due::Delete {
                let retry = Some(now + RETRY_AFTER_SECS);
                let ticket = desk.ticket(ticket.id).await?;
                data.db.postpone_ticket_delete(&ticket, retry).await?;
            }
        }
    }
    Ok(())
}

async fn handle(desk: &Desk<'_>, ticket: &Ticket, due: &Due) -> Result<(), Error> {
    let db = &desk.data.db;
    let key = match due {
        Due::Delete => return desk.finish_delete(ticket).await,
        Due::Request => {
            let reason = ticket.request_reason.clone().unwrap_or_default();
            desk.close(ticket, None, &reason).await?;
            return Ok(());
        }
        Due::Close => {
            desk.close(ticket, None, INACTIVE).await?;
            return Ok(());
        }
        // Saved first, so a message that can't be sent isn't tried every few seconds.
        Due::Remind => {
            db.ticket_reminded(ticket.id).await?;
            "inactivity_message"
        }
        Due::Alert => {
            db.ticket_alerted(ticket.id).await?;
            "staff_reply_message"
        }
    };
    let vars = desk.vars(ticket).await?;
    let out = Outgoing {
        item: desk.option(ticket),
        key,
        rows: Vec::new(),
    };
    desk.send(ticket, out, &vars).await?;
    Ok(())
}

/// Someone wrote in the server.
pub async fn on_message(
    ctx: &serenity::Context,
    data: &Data,
    message: &Message,
) -> Result<(), Error> {
    if message.author.bot {
        return Ok(());
    }
    let Some(ticket) = data.db.ticket_in(message.channel_id).await? else {
        return Ok(());
    };
    let desk = Desk::new(ctx, data).await?;
    let option = desk.option(&ticket);
    let now = duration::now();
    if ticket.is_closed() {
        let cancels = ticket.delete_at.is_some() && option.is_on("delete_cancel");
        if cancels && data.db.postpone_ticket_delete(&ticket, None).await? {
            message
                .channel_id
                .say(ctx, "The delete timer was stopped.")
                .await?;
        }
        return Ok(());
    }
    if message.author.id == ticket.author() {
        data.db.ticket_author_wrote(ticket.id, now).await?;
        return desk.end_request(&ticket).await;
    }
    let member = data.guild_id.member(ctx, message.author.id).await?;
    let is_staff =
        desk.viewer(&member, option)?.is_team() || ticket.claimer() == Some(member.user.id);
    if is_staff {
        let once = option.is_on("staff_reply_once");
        data.db
            .ticket_staff_wrote(ticket.id, member.user.id, now, once)
            .await?;
    }
    Ok(())
}

/// A ticket's channel was deleted by hand.
pub async fn on_channel_delete(
    ctx: &serenity::Context,
    data: &Data,
    channel: ChannelId,
) -> Result<(), Error> {
    let Some(ticket) = data.db.ticket_in(channel).await? else {
        return Ok(());
    };
    if ticket.state == "deleting" {
        // The bot did it, and finishes the rest itself.
        return Ok(());
    }
    if data.db.finish_deleting_ticket(ticket.id).await? {
        let reason = "Its channel was deleted.";
        let now = duration::now();
        data.db
            .add_ticket_event(ticket.id, "delete", None, reason, now)
            .await?;
        let desk = Desk::new(ctx, data).await?;
        desk.log(&desk.ticket(ticket.id).await?, None).await;
    }
    Ok(())
}

/// Moving a ticket's channel into another option's category moves the ticket.
pub async fn on_channel_update(
    ctx: &serenity::Context,
    data: &Data,
    old: Option<&GuildChannel>,
    new: &GuildChannel,
) -> Result<(), Error> {
    let Some(category) = new.parent_id else {
        return Ok(());
    };
    if old.is_none_or(|old| old.parent_id == new.parent_id) {
        return Ok(());
    }
    let Some(ticket) = data.db.ticket_in(new.id).await?.filter(Ticket::is_open) else {
        return Ok(());
    };
    let desk = Desk::new(ctx, data).await?;
    if let Some(option) = option_for(&desk, &ticket, category) {
        desk.move_to(&ticket, option, None, "", true).await?;
    }
    Ok(())
}

/// The only other option whose tickets open in a category, if there's just one.
fn option_for<'a>(desk: &'a Desk<'_>, ticket: &Ticket, category: ChannelId) -> Option<&'a Item> {
    let home = |option: &Item| {
        if option.is_on("threads") != ticket.is_thread {
            return false;
        }
        let panel = desk.config.panel(option.parent_id.unwrap_or_default());
        let own = option.channel("category");
        own.or(panel.channel("category")) == Some(category)
            || (own.is_none() && panel.channel("overflow") == Some(category))
    };
    // The bot itself moves tickets between the categories of their own option.
    let (current, panel) = (desk.option(ticket), desk.panel(ticket));
    let is_own = ["category", "claim_category", "close_category"]
        .iter()
        .any(|key| current.channel(key) == Some(category))
        || panel.channel("overflow") == Some(category)
        || home(current)
        || desk
            .config
            .all(Kind::Profile)
            .any(|profile| profile.channel("claim_category") == Some(category));
    let mut fitting = desk.config.all(Kind::Option).filter(|option| home(option));
    let first = fitting.next().filter(|_| !is_own)?;
    fitting.next().is_none().then_some(first)
}

/// Discord archives quiet threads after a week, which open tickets shouldn't be.
pub async fn on_thread_update(
    ctx: &serenity::Context,
    data: &Data,
    thread: &GuildChannel,
) -> Result<(), Error> {
    let is_archived = thread.thread_metadata.is_some_and(|state| state.archived);
    if is_archived
        && let Some(ticket) = data.db.ticket_in(thread.id).await?
        && ticket.is_open()
    {
        let edit = serenity::EditThread::new().archived(false);
        thread.id.edit_thread(ctx, edit).await?;
    }
    Ok(())
}

pub async fn on_leave(ctx: &serenity::Context, data: &Data, user: UserId) -> Result<(), Error> {
    let tickets = data.db.live_tickets().await?;
    let is_theirs = |ticket: &Ticket| ticket.is_open() && ticket.author() == user;
    if !tickets.iter().any(is_theirs) {
        return Ok(());
    }
    let desk = Desk::new(ctx, data).await?;
    for ticket in &tickets {
        if is_theirs(ticket) && desk.option(ticket).is_on("close_on_leave") {
            desk.close(ticket, None, LEFT).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::memory;

    async fn option(settings: &[(&str, &str)]) -> Item {
        let db = memory().await;
        let id = db.add_ticket_item(Kind::Option, None, "x").await.unwrap();
        for (key, value) in settings {
            db.set_ticket(id, key, Some(value)).await.unwrap();
        }
        db.ticket_config().await.unwrap().take(id).unwrap()
    }

    fn open() -> Ticket {
        Ticket::example(None, UserId::new(1), 1000)
    }

    #[tokio::test]
    async fn a_member_is_never_closed_out_while_waiting_for_staff() {
        let option = option(&[("auto_close", "100"), ("inactivity", "50")]).await;
        let mut ticket = open();
        ticket.waiting_since = Some(1000);
        assert_eq!(due(&ticket, &option, true, 9000), None);

        ticket.waiting_since = None;
        assert_eq!(due(&ticket, &option, true, 1049), None);
        assert_eq!(due(&ticket, &option, true, 1050), Some(Due::Remind));
        ticket.reminded = true;
        assert_eq!(due(&ticket, &option, true, 1099), None);
        assert_eq!(due(&ticket, &option, true, 1100), Some(Due::Close));
    }

    #[tokio::test]
    async fn staff_are_alerted_once_and_only_in_open_hours() {
        let option = option(&[("staff_reply", "120")]).await;
        let mut ticket = open();
        ticket.waiting_since = Some(1000);
        assert_eq!(due(&ticket, &option, true, 1119), None);
        assert_eq!(due(&ticket, &option, false, 1120), None);
        assert_eq!(due(&ticket, &option, true, 1120), Some(Due::Alert));
        ticket.alerted = true;
        assert_eq!(due(&ticket, &option, true, 9999), None);
    }

    #[tokio::test]
    async fn timers_are_off_until_set() {
        let option = option(&[]).await;
        let mut ticket = open();
        assert_eq!(due(&ticket, &option, true, i64::MAX), None);
        ticket.request_ends_at = Some(2000);
        assert_eq!(due(&ticket, &option, true, 2000), Some(Due::Request));
        ticket.state = "closed".into();
        assert_eq!(due(&ticket, &option, true, i64::MAX), None);
        ticket.delete_at = Some(3000);
        assert_eq!(due(&ticket, &option, true, 2999), None);
        assert_eq!(due(&ticket, &option, true, 3000), Some(Due::Delete));
    }
}
