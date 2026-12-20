mod access;
mod actions;
mod automation;
mod commands;
mod desk;
mod hours;
mod menu;
mod open;
mod schema;
mod stats;
mod store;
mod template;
mod transcript;
mod vars;

use poise::serenity_prelude as serenity;
use serenity::{ChannelId, FullEvent, GuildId, Interaction};
use tracing::error;

pub use automation::run as run_ticket_timers;
pub use commands::tickets;

use crate::press::{Press, Source};
use crate::{Data, Error};
use desk::Desk;

/// Starts the ID of every ticket button, menu and form.
const PREFIX: &str = "t:";

/// What tickets keep in memory. Everything else is in the database.
#[derive(Default)]
pub struct TicketState {
    /// Held while changing a ticket channel's permissions.
    sync: tokio::sync::Mutex<()>,
    /// Held while logging a ticket, so it never gets two log messages.
    log: tokio::sync::Mutex<()>,
    drafts: open::Drafts,
}

fn server_of(event: &FullEvent) -> Option<GuildId> {
    match event {
        FullEvent::Message { new_message } => new_message.guild_id,
        FullEvent::GuildMemberRemoval { guild_id, .. } => Some(*guild_id),
        FullEvent::ChannelDelete { channel, .. } => Some(channel.guild_id),
        FullEvent::ChannelUpdate { new, .. } => Some(new.guild_id),
        FullEvent::ThreadUpdate { new, .. } => Some(new.guild_id),
        FullEvent::ThreadDelete { thread, .. } => Some(thread.guild_id),
        _ => None,
    }
}

pub async fn on_event(
    ctx: &serenity::Context,
    data: &Data,
    event: &FullEvent,
) -> Result<(), Error> {
    if let FullEvent::InteractionCreate { interaction } = event {
        return on_interaction(ctx, data, interaction).await;
    }
    if server_of(event) != Some(data.guild_id) {
        return Ok(());
    }
    match event {
        FullEvent::Message { new_message } => automation::on_message(ctx, data, new_message).await,
        FullEvent::GuildMemberRemoval { user, .. } => {
            automation::on_leave(ctx, data, user.id).await
        }
        FullEvent::ChannelDelete { channel, .. } => {
            automation::on_channel_delete(ctx, data, channel.id).await
        }
        FullEvent::ChannelUpdate { old, new } => {
            automation::on_channel_update(ctx, data, old.as_ref(), new).await
        }
        FullEvent::ThreadUpdate { new, .. } => automation::on_thread_update(ctx, data, new).await,
        FullEvent::ThreadDelete { thread, .. } => {
            automation::on_channel_delete(ctx, data, thread.id).await
        }
        _ => Ok(()),
    }
}

async fn on_interaction(
    ctx: &serenity::Context,
    data: &Data,
    interaction: &Interaction,
) -> Result<(), Error> {
    let (source, server) = match interaction {
        Interaction::Component(press) => (Source::Component(press), press.guild_id),
        Interaction::Modal(modal) => (Source::Modal(modal), modal.guild_id),
        _ => return Ok(()),
    };
    let press = Press { ctx, data, source };
    let Some(id) = press.id().strip_prefix(PREFIX) else {
        return Ok(());
    };
    // Ratings are answered in direct messages, which have no server.
    if server.is_some_and(|server| server != data.guild_id) {
        return Ok(());
    }
    if let Err(err) = dispatch(&press, id).await {
        let text = crate::describe(&err, "ticket button");
        if let Err(err) = press.fail(&text).await {
            error!(?err, "failed to answer a ticket button");
        }
    }
    Ok(())
}

async fn dispatch(press: &Press<'_>, id: &str) -> Result<(), Error> {
    let mut parts = id.split(':');
    let action = parts.next().unwrap_or_default();
    let args: Vec<_> = parts.collect();
    let number = args.first().and_then(|arg| arg.parse().ok()).unwrap_or(0);
    match action {
        "open" => open::start(press, number).await,
        "pick" => {
            let picked = press.picked();
            let option = picked.first().and_then(|id| id.parse().ok()).unwrap_or(0);
            let started = open::start(press, option).await;
            open::reset_menu(press, number).await;
            started
        }
        "draft" => {
            let drafts = &press.data.tickets.drafts;
            drafts.save(press.user().id, number, press.picked());
            press
                .respond(serenity::CreateInteractionResponse::Acknowledge)
                .await
        }
        "next" | "form" => open::proceed(press, number).await,
        _ if menu::handle(press, action, &args).await? => Ok(()),
        _ => actions::handle(press, action, number, &args).await,
    }
}

/// Whether a channel is a ticket, so commands for ordinary channels can leave it alone.
pub async fn is_ticket(data: &Data, channel: ChannelId) -> Result<bool, Error> {
    Ok(data.db.ticket_in(channel).await?.is_some())
}

/// Points the ticket settings at a channel's replacement and posts its panels again.
pub async fn on_channel_replaced(
    ctx: &serenity::Context,
    data: &Data,
    old: ChannelId,
    new: ChannelId,
) -> Result<(), Error> {
    data.db.move_ticket_channel(old, new).await?;
    let desk = Desk::new(ctx, data).await?;
    for panel in desk.config.all(schema::Kind::Panel) {
        if panel.channel("posted_in") == Some(new) {
            desk.post_panel(panel).await?;
        }
    }
    Ok(())
}
