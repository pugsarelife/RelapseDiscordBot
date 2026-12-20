mod action;
mod auto;
mod bans;
mod cases;
mod channels;
mod enforce;
mod expiry;
mod members;
mod nukes;
mod restrict;
mod snipe;
mod tools;

use poise::serenity_prelude::{Context, FullEvent, GuildId};

pub use action::{Action, Placeholders, Target};
pub use auto::{Sentence, punish};
pub use channels::{lock_all, unlock_all};
pub use enforce::{fetch_member, is_not_found};
pub use expiry::run as end_expired_punishments;
pub use members::NICKNAME;
pub use nukes::run as run_scheduled_nukes;
pub use restrict::{Restriction, manageable_roles, prepare};
pub use snipe::Snipes;

use crate::{Data, Error};

pub fn commands() -> Vec<poise::Command<Data, Error>> {
    vec![
        members::warn(),
        members::note(),
        members::timeout(),
        members::untimeout(),
        members::kick(),
        members::stripstaff(),
        members::nickname(),
        members::drag(),
        bans::ban(),
        bans::unban(),
        bans::unbanall(),
        restrict::jail(),
        restrict::unjail(),
        restrict::mute(),
        restrict::unmute(),
        channels::purge(),
        channels::lock(),
        channels::unlock(),
        channels::lockdown(),
        channels::hide(),
        channels::unhide(),
        channels::slowmode(),
        nukes::nuke(),
        tools::channel(),
        cases::history(),
        cases::punished(),
        cases::case(),
        snipe::snipe(),
    ]
}

/// The server an event happened in, for the events handled below.
fn server_of(event: &FullEvent) -> Option<GuildId> {
    match event {
        FullEvent::ChannelCreate { channel } => Some(channel.guild_id),
        FullEvent::GuildMemberAddition { new_member } => Some(new_member.guild_id),
        FullEvent::GuildMemberUpdate { event, .. } => Some(event.guild_id),
        FullEvent::GuildBanRemoval { guild_id, .. } => Some(*guild_id),
        FullEvent::MessageDelete { guild_id, .. } => *guild_id,
        FullEvent::MessageUpdate { event, .. } => event.guild_id,
        FullEvent::ReactionRemove { removed_reaction } => removed_reaction.guild_id,
        FullEvent::ThreadUpdate { new, .. } => Some(new.guild_id),
        _ => None,
    }
}

pub async fn on_event(ctx: &Context, data: &Data, event: &FullEvent) -> Result<(), Error> {
    // The bot may be in other servers, but it only manages this one.
    if server_of(event) != Some(data.guild_id) {
        return Ok(());
    }
    match event {
        FullEvent::ChannelCreate { channel } => {
            restrict::on_channel_create(ctx, data, channel).await
        }
        FullEvent::GuildMemberAddition { new_member } => {
            restrict::on_member_join(ctx, data, new_member).await
        }
        FullEvent::GuildMemberUpdate { event, .. } => {
            members::on_member_update(ctx, data, event).await
        }
        FullEvent::GuildBanRemoval { unbanned_user, .. } => {
            bans::on_unban(ctx, data, unbanned_user).await
        }
        FullEvent::MessageDelete {
            channel_id,
            deleted_message_id,
            ..
        } => snipe::on_delete(ctx, data, *channel_id, *deleted_message_id).await,
        FullEvent::MessageUpdate {
            old_if_available: Some(old),
            event,
            ..
        } => snipe::on_edit(data, old, event).await,
        FullEvent::ReactionRemove { removed_reaction } => {
            snipe::on_reaction_remove(data, removed_reaction);
            Ok(())
        }
        FullEvent::ThreadUpdate { new, .. } => tools::on_thread_update(ctx, data, new).await,
        _ => Ok(()),
    }
}
