//! Antinuke, antiraid and message filters. `rules` lists every protection, and `panel` is
//! where they're all set up.

mod antinuke;
mod antiraid;
mod checks;
mod filters;
mod names;
mod panel;
mod points;
mod rules;

use poise::serenity_prelude as serenity;
use serenity::{CreateActionRow, FullEvent, GuildId, Interaction, UserId};
use tracing::{error, warn};

pub use filters::{can_snipe, hides};

use super::moderation::Action;
use crate::modlog::{self, RED};
use crate::press::{Press, Source};
use crate::{Data, Error};

/// Starts the ID of every button, menu and form here.
const PREFIX: &str = "s:";

/// What the security features keep in memory. Everything else is in the database.
#[derive(Default)]
pub struct SecurityState {
    /// Held while changing a protection's settings.
    saving: tokio::sync::Mutex<()>,
    antinuke: antinuke::Strikes,
    antiraid: antiraid::Joins,
    filters: filters::Recent,
}

pub fn commands() -> Vec<poise::Command<Data, Error>> {
    vec![
        antinuke::antinuke(),
        antiraid::antiraid(),
        filters::filter(),
    ]
}

fn server_of(event: &FullEvent) -> Option<GuildId> {
    match event {
        FullEvent::GuildAuditLogEntryCreate { guild_id, .. } => Some(*guild_id),
        FullEvent::GuildMemberAddition { new_member } => Some(new_member.guild_id),
        FullEvent::GuildMemberUpdate { event, .. } => Some(event.guild_id),
        FullEvent::Message { new_message } => new_message.guild_id,
        FullEvent::MessageUpdate { event, .. } => event.guild_id,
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
        FullEvent::GuildAuditLogEntryCreate { entry, .. } => {
            antinuke::on_entry(ctx, data, entry).await
        }
        FullEvent::GuildMemberAddition { new_member } if new_member.user.bot => {
            antinuke::on_bot_join(ctx, data, new_member).await
        }
        FullEvent::GuildMemberAddition { new_member } => {
            if antiraid::on_join(ctx, data, new_member).await? {
                return Ok(());
            }
            names::check(ctx, data, &names::Named::from(new_member)).await
        }
        FullEvent::GuildMemberUpdate { event, .. } => {
            names::check(ctx, data, &names::Named::from(event)).await
        }
        FullEvent::Message { new_message } => filters::on_message(ctx, data, new_message).await,
        FullEvent::MessageUpdate { event, .. } => filters::on_edit(ctx, data, event).await,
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
    if server != Some(data.guild_id) {
        return Ok(());
    }
    if let Err(err) = panel::handle(&press, id).await {
        let text = crate::describe(&err, "security panel");
        if let Err(err) = press.fail(&text).await {
            error!(?err, "failed to answer a security panel");
        }
    }
    Ok(())
}

/// Called after staff did something with a command. It may lead to a punishment, which has
/// to wait for the command to finish, so that happens on its own.
pub fn on_staff_action(
    ctx: &serenity::Context,
    data: &Data,
    staff: UserId,
    action: Action,
    user: &serenity::User,
) {
    let (ctx, data, user) = (ctx.clone(), data.clone(), user.clone());
    tokio::spawn(async move {
        if let Err(err) = antinuke::on_command(&ctx, &data, staff, action).await {
            error!(?err, "failed to check a staff action");
        }
        if let Err(err) = points::on_command(&ctx, &data, action, &user).await {
            error!(?err, "failed to add points for a staff action");
        }
    });
}

/// Called after staff deleted members' messages with a command.
pub fn on_purge(ctx: &serenity::Context, data: &Data, messages: &[serenity::Message]) {
    let authors = messages
        .iter()
        .map(|message| (message.author.id, &message.author));
    let authors: std::collections::HashMap<_, _> = authors.collect();
    let authors: Vec<_> = authors.into_values().cloned().collect();
    let (ctx, data) = (ctx.clone(), data.clone());
    tokio::spawn(async move {
        for author in authors {
            if let Err(err) = points::for_staff_action(&ctx, &data, "purge", &author).await {
                error!(?err, "failed to add points for a purge");
            }
        }
    });
}

/// Tells staff and the owner about an attack.
async fn alert(
    ctx: &serenity::Context,
    data: &Data,
    title: &str,
    text: &str,
    buttons: Vec<CreateActionRow>,
) {
    let embed = serenity::CreateEmbed::new()
        .title(title)
        .color(RED)
        .description(text);
    modlog::post_with(ctx, data, embed.clone(), buttons).await;
    let owner = ctx.cache.guild(data.guild_id).map(|guild| guild.owner_id);
    let Some(owner) = owner else { return };
    let message = serenity::CreateMessage::new().embed(embed);
    let sent = match owner.to_user(ctx).await {
        Ok(owner) => owner.direct_message(ctx, message).await.map(drop),
        Err(err) => Err(err),
    };
    if let Err(err) = sent {
        warn!(?err, "failed to message the owner about an attack");
    }
}
