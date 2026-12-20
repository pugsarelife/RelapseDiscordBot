use std::time::{Duration, SystemTime, UNIX_EPOCH};

use poise::serenity_prelude as serenity;
use serenity::{PermissionOverwrite, PermissionOverwriteType, Permissions, RoleId};

use crate::db::Lock;
use crate::modlog::{self, BLUE, GREEN, ORANGE};
use crate::notice::notice;
use crate::ranks::moderator;
use crate::settings::LOCKDOWN_ROLE;
use crate::{Context, Error};

const SENDING: Permissions =
    Permissions::SEND_MESSAGES.union(Permissions::SEND_MESSAGES_IN_THREADS);

/// Discord refuses to bulk delete messages older than 14 days. The spare minute
/// keeps a message from crossing that line while it's being deleted.
const BULK_DELETE_AGE: Duration = Duration::from_secs(14 * 24 * 60 * 60 - 60);

/// Delete recent messages in this channel
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
pub async fn purge(
    ctx: Context<'_>,
    #[description = "How many messages to delete"]
    #[min = 1]
    #[max = 100]
    amount: u8,
    #[description = "Only delete this user's messages (looks at the last 100)"] user: Option<
        serenity::User,
    >,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let oldest = (SystemTime::now() - BULK_DELETE_AGE)
        .duration_since(UNIX_EPOCH)?
        .as_secs() as i64;
    let recent = serenity::GetMessages::new().limit(100);
    let messages: Vec<_> = ctx
        .channel_id()
        .messages(ctx, recent)
        .await?
        .into_iter()
        .filter(|message| !message.pinned && message.timestamp.unix_timestamp() > oldest)
        .filter(|message| {
            user.as_ref()
                .is_none_or(|user| message.author.id == user.id)
        })
        .take(amount.into())
        .map(|message| message.id)
        .collect();
    if messages.is_empty() {
        return Err(notice(
            "There's nothing to delete. Pinned messages and messages older than 14 days are skipped.",
        ));
    }
    ctx.channel_id().delete_messages(ctx, &messages).await?;

    let count = messages.len();
    let mut embed = modlog::entry(ctx, "Messages purged", BLUE)
        .field("Channel", format!("<#{}>", ctx.channel_id()), true)
        .field("Deleted", count.to_string(), true);
    if let Some(user) = user {
        embed = embed.field("From", format!("<@{}>", user.id), true);
    }
    let plural = if count == 1 { "" } else { "s" };
    modlog::post_and_reply(ctx, embed, format!("Deleted {count} message{plural}.")).await
}

/// Fetches the channel from Discord, so its permissions are current.
async fn fetch(
    ctx: Context<'_>,
    channel: Option<serenity::GuildChannel>,
) -> Result<serenity::GuildChannel, Error> {
    let id = channel.map_or(ctx.channel_id(), |channel| channel.id);
    ctx.http()
        .get_channel(id)
        .await?
        .guild()
        .filter(|channel| channel.thread_metadata.is_none())
        .ok_or_else(|| notice("Run this in a channel, not a thread."))
}

/// Returns the send permissions `role` has in a channel, and the overwrite that
/// takes them away.
fn lock_overwrite(overwrites: &[PermissionOverwrite], role: RoleId) -> (Lock, PermissionOverwrite) {
    let kind = PermissionOverwriteType::Role(role);
    let (allow, deny) = overwrites
        .iter()
        .find(|overwrite| overwrite.kind == kind)
        .map_or((Permissions::empty(), Permissions::empty()), |found| {
            (found.allow, found.deny)
        });
    let before = Lock {
        role,
        allow: allow & SENDING,
        deny: deny & SENDING,
    };
    let locked = PermissionOverwrite {
        allow: allow - SENDING,
        deny: deny | SENDING,
        kind,
    };
    (before, locked)
}

/// Puts the send permissions back, keeping any other change made since.
fn unlock_overwrite(overwrites: &[PermissionOverwrite], before: &Lock) -> PermissionOverwrite {
    let (_, locked) = lock_overwrite(overwrites, before.role);
    PermissionOverwrite {
        allow: locked.allow | before.allow,
        deny: (locked.deny - SENDING) | before.deny,
        kind: locked.kind,
    }
}

/// Stop members from sending messages in a channel
#[poise::command(slash_command, guild_only, check = "moderator")]
pub async fn lock(
    ctx: Context<'_>,
    #[description = "Channel to lock (this one by default)"]
    #[channel_types("Text", "News", "Forum")]
    channel: Option<serenity::GuildChannel>,
    #[description = "Why"]
    #[max_length = 400]
    reason: Option<String>,
) -> Result<(), Error> {
    ctx.defer().await?;
    let data = ctx.data();
    let channel = fetch(ctx, channel).await?;
    let settings = data.db.settings().await?;
    let role = settings
        .role(LOCKDOWN_ROLE)
        .unwrap_or(data.guild_id.everyone_role());

    let (before, locked) = lock_overwrite(&channel.permission_overwrites, role);
    if !data.db.add_lock(channel.id, &before).await? {
        return Err(notice(
            "That channel is already locked. Use `/unlock` to open it.",
        ));
    }
    if let Err(err) = channel.create_permission(ctx, locked).await {
        data.db.remove_lock(channel.id).await?;
        return Err(err.into());
    }

    let mut embed = modlog::entry(ctx, "Channel locked", ORANGE).field(
        "Channel",
        format!("<#{}>", channel.id),
        true,
    );
    let mut reply = format!("Locked <#{}>.", channel.id);
    if let Some(reason) = reason {
        reply.push_str(&format!("\nReason: {reason}"));
        embed = embed.field("Reason", reason, false);
    }
    modlog::post_and_reply(ctx, embed, reply).await
}

/// Let members send messages in a locked channel again
#[poise::command(slash_command, guild_only, check = "moderator")]
pub async fn unlock(
    ctx: Context<'_>,
    #[description = "Channel to unlock (this one by default)"]
    #[channel_types("Text", "News", "Forum")]
    channel: Option<serenity::GuildChannel>,
) -> Result<(), Error> {
    ctx.defer().await?;
    let db = &ctx.data().db;
    let channel = fetch(ctx, channel).await?;
    let before = db
        .lock(channel.id)
        .await?
        .ok_or_else(|| notice("That channel wasn't locked with `/lock`."))?;
    let restored = unlock_overwrite(&channel.permission_overwrites, &before);
    channel.create_permission(ctx, restored).await?;
    db.remove_lock(channel.id).await?;

    let embed = modlog::entry(ctx, "Channel unlocked", GREEN).field(
        "Channel",
        format!("<#{}>", channel.id),
        true,
    );
    modlog::post_and_reply(ctx, embed, format!("Unlocked <#{}>.", channel.id)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unlocking_restores_what_locking_changed() {
        let role = RoleId::new(1);
        let kind = PermissionOverwriteType::Role(role);
        let view = Permissions::VIEW_CHANNEL;
        for (allow, deny) in [
            (Permissions::empty(), Permissions::empty()),
            (view | Permissions::SEND_MESSAGES, Permissions::empty()),
            (Permissions::empty(), view | Permissions::SEND_MESSAGES),
        ] {
            let original = PermissionOverwrite { allow, deny, kind };
            let (before, locked) = lock_overwrite(&[original], role);
            assert!(locked.deny.contains(SENDING));
            assert!((locked.allow & SENDING).is_empty());

            let restored = unlock_overwrite(&[locked], &before);
            assert_eq!((restored.allow, restored.deny), (allow, deny));
        }
    }

    #[test]
    fn unlocking_keeps_other_changes_made_while_locked() {
        let role = RoleId::new(1);
        let (before, mut locked) = lock_overwrite(&[], role);
        locked.deny |= Permissions::ATTACH_FILES;
        let restored = unlock_overwrite(&[locked], &before);
        assert_eq!(restored.deny, Permissions::ATTACH_FILES);
    }
}
