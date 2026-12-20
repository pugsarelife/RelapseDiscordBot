use poise::serenity_prelude as serenity;
use serenity::{PermissionOverwrite, PermissionOverwriteType, Permissions, RoleId};

use tracing::warn;

use super::action::NO_REASON;
use crate::db::Lock;
use crate::features::security;
use crate::modlog::{self, BLUE, GREEN, ORANGE, RED};
use crate::notice::notice;
use crate::ranks::{admin, moderator, senior};
use crate::settings::{JAIL_CHANNEL, LOCKDOWN_IGNORED, LOCKDOWN_ROLE, Settings, join_ids};
use crate::{Context, Data, Error, duration};

const SENDING: Permissions =
    Permissions::SEND_MESSAGES.union(Permissions::SEND_MESSAGES_IN_THREADS);

/// Discord refuses to bulk delete messages older than 14 days. The spare minute
/// keeps a message from crossing that line while it's being deleted.
const BULK_DELETE_AGE: i64 = 14 * 24 * 60 * 60 - 60;

#[derive(Clone, Copy, Debug, PartialEq, poise::ChoiceParameter)]
enum Only {
    #[name = "From bots"]
    Bots,
    #[name = "From people"]
    People,
    #[name = "With links"]
    Links,
    #[name = "With server invites"]
    Invites,
    #[name = "With files or images"]
    Files,
    #[name = "With embeds"]
    Embeds,
}

impl Only {
    fn matches(self, message: &serenity::Message) -> bool {
        let text = message.content.to_lowercase();
        match self {
            Self::Bots => message.author.bot,
            Self::People => !message.author.bot,
            Self::Links => text.contains("https://") || text.contains("http://"),
            Self::Invites => [
                "discord.gg/",
                "discord.com/invite/",
                "discordapp.com/invite/",
            ]
            .iter()
            .any(|link| text.contains(link)),
            Self::Files => !message.attachments.is_empty(),
            Self::Embeds => !message.embeds.is_empty(),
        }
    }
}

/// Delete messages or reactions in this channel
#[poise::command(
    slash_command,
    guild_only,
    subcommands("messages", "reactions"),
    subcommand_required
)]
pub async fn purge(_: Context<'_>) -> Result<(), Error> {
    Ok(())
}

/// Delete recent messages. Looks at the last 100 and skips pinned ones
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
async fn messages(
    ctx: Context<'_>,
    #[description = "How many to delete"]
    #[min = 1]
    #[max = 100]
    amount: u8,
    #[description = "Only this user's messages"] user: Option<serenity::User>,
    #[description = "Only this kind of message"]
    #[rename = "type"]
    only: Option<Only>,
    #[description = "Only messages containing this text"] contains: Option<String>,
    #[description = "Only messages after this one (paste its link)"] after: Option<
        serenity::Message,
    >,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    if after
        .as_ref()
        .is_some_and(|m| m.channel_id != ctx.channel_id())
    {
        return Err(notice("That message is in another channel."));
    }
    let oldest = duration::now() - BULK_DELETE_AGE;
    let contains = contains.map(|text| text.to_lowercase());
    let recent = serenity::GetMessages::new().limit(100);
    let messages: Vec<_> = ctx
        .channel_id()
        .messages(ctx, recent)
        .await?
        .into_iter()
        .filter(|m| !m.pinned && m.timestamp.unix_timestamp() > oldest)
        .filter(|m| user.as_ref().is_none_or(|user| m.author.id == user.id))
        .filter(|m| only.is_none_or(|only| only.matches(m)))
        .filter(|m| after.as_ref().is_none_or(|after| m.id > after.id))
        .filter(|m| {
            contains
                .as_ref()
                .is_none_or(|text| m.content.to_lowercase().contains(text))
        })
        .take(amount.into())
        .collect();
    if messages.is_empty() {
        return Err(notice(
            "There's nothing to delete. Pinned messages and messages older than 14 days are skipped.",
        ));
    }
    ctx.channel_id().delete_messages(ctx, &messages).await?;
    security::on_purge(ctx.serenity_context(), ctx.data(), &messages);

    let count = messages.len();
    let mut embed = modlog::entry(ctx.author().id, "Messages purged", BLUE)
        .field("Channel", format!("<#{}>", ctx.channel_id()), true)
        .field("Deleted", count.to_string(), true);
    if let Some(user) = user {
        embed = embed.field("From", format!("<@{}>", user.id), true);
    }
    let plural = if count == 1 { "" } else { "s" };
    modlog::post_and_reply(ctx, embed, format!("Deleted {count} message{plural}.")).await
}

/// Remove every reaction from recent messages
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
async fn reactions(
    ctx: Context<'_>,
    #[description = "How many recent messages to clear"]
    #[min = 1]
    #[max = 100]
    amount: u8,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let recent = serenity::GetMessages::new().limit(amount);
    let mut count = 0;
    for message in ctx.channel_id().messages(ctx, recent).await? {
        if !message.reactions.is_empty() {
            message.delete_reactions(ctx).await?;
            count += 1;
        }
    }
    let embed = modlog::entry(ctx.author().id, "Reactions purged", BLUE)
        .field("Channel", format!("<#{}>", ctx.channel_id()), true)
        .field("Messages", count.to_string(), true);
    let reply = format!("Cleared the reactions on {count} message(s).");
    modlog::post_and_reply(ctx, embed, reply).await
}

/// Fetches the channel from Discord, so its permissions are current.
pub async fn fetch(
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

/// Locks one channel. Returns false if it's already locked.
async fn lock_channel(
    ctx: &serenity::Context,
    data: &Data,
    settings: &Settings,
    channel: &serenity::GuildChannel,
    bulk: bool,
) -> Result<bool, Error> {
    let role = settings
        .role(LOCKDOWN_ROLE)
        .unwrap_or(data.guild_id.everyone_role());
    let (before, locked) = lock_overwrite(&channel.permission_overwrites, role);
    if !data.db.add_lock(channel.id, &before, bulk).await? {
        return Ok(false);
    }
    if let Err(err) = channel.create_permission(ctx, locked).await {
        data.db.remove_lock(channel.id).await?;
        return Err(err.into());
    }
    Ok(true)
}

/// Unlocks one channel. Returns false if the bot didn't lock it.
async fn unlock_channel(
    ctx: &serenity::Context,
    data: &Data,
    channel: &serenity::GuildChannel,
) -> Result<bool, Error> {
    let Some(before) = data.db.lock(channel.id).await? else {
        return Ok(false);
    };
    let restored = unlock_overwrite(&channel.permission_overwrites, &before);
    channel.create_permission(ctx, restored).await?;
    data.db.remove_lock(channel.id).await?;
    Ok(true)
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
    if !lock_channel(ctx.serenity_context(), data, &settings, &channel, false).await? {
        return Err(notice(
            "That channel is already locked. Use `/unlock` to open it.",
        ));
    }

    let mut embed = modlog::entry(ctx.author().id, "Channel locked", ORANGE).field(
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
    let channel = fetch(ctx, channel).await?;
    if !unlock_channel(ctx.serenity_context(), ctx.data(), &channel).await? {
        return Err(notice(
            "That channel wasn't locked with `/lock` or `/lockdown`.",
        ));
    }

    let embed = modlog::entry(ctx.author().id, "Channel unlocked", GREEN).field(
        "Channel",
        format!("<#{}>", channel.id),
        true,
    );
    modlog::post_and_reply(ctx, embed, format!("Unlocked <#{}>.", channel.id)).await
}

/// Locks every channel, apart from ignored ones. Returns how many were locked and failed.
pub async fn lock_all(ctx: &serenity::Context, data: &Data) -> Result<(usize, usize), Error> {
    let settings = data.db.settings().await?;
    let mut ignored = settings.channels(LOCKDOWN_IGNORED);
    // Jailed members need to be able to reach staff.
    ignored.extend(settings.channel(JAIL_CHANNEL));
    // Tickets have their own permissions, and are how members reach staff in a lockdown.
    let tickets = data.db.live_tickets().await?;
    ignored.extend(tickets.iter().filter_map(|ticket| ticket.channel()));

    let (mut locked, mut failed) = (0, 0);
    for channel in data.guild_id.channels(ctx).await?.values() {
        let has_text = matches!(
            channel.kind,
            serenity::ChannelType::Text
                | serenity::ChannelType::News
                | serenity::ChannelType::Forum
                | serenity::ChannelType::Voice
                | serenity::ChannelType::Stage
        );
        if !has_text || ignored.contains(&channel.id) {
            continue;
        }
        match lock_channel(ctx, data, &settings, channel, true).await {
            Ok(true) => locked += 1,
            // Locked earlier with /lock, so it stays locked when the lockdown ends.
            Ok(false) => {}
            Err(err) => {
                warn!(?err, channel = %channel.id, "failed to lock a channel");
                failed += 1;
            }
        }
    }
    Ok((locked, failed))
}

/// Unlocks what `lock_all` locked. Returns how many were unlocked and failed.
pub async fn unlock_all(ctx: &serenity::Context, data: &Data) -> Result<(usize, usize), Error> {
    let locks = data.db.bulk_locks().await?;
    let channels = data.guild_id.channels(ctx).await?;
    let (mut unlocked, mut failed) = (0, 0);
    for id in locks {
        let Some(channel) = channels.get(&id) else {
            // Deleted during the lockdown.
            data.db.remove_lock(id).await?;
            continue;
        };
        match unlock_channel(ctx, data, channel).await {
            Ok(_) => unlocked += 1,
            Err(err) => {
                warn!(?err, channel = %id, "failed to unlock a channel");
                failed += 1;
            }
        }
    }
    Ok((unlocked, failed))
}

/// Lock or unlock the whole server
#[poise::command(
    slash_command,
    guild_only,
    subcommands("start", "end", "ignore"),
    subcommand_required
)]
pub async fn lockdown(_: Context<'_>) -> Result<(), Error> {
    Ok(())
}

/// Lock every channel, apart from ignored ones
#[poise::command(slash_command, guild_only, ephemeral, check = "senior")]
async fn start(
    ctx: Context<'_>,
    #[description = "Why"]
    #[max_length = 400]
    reason: Option<String>,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let data = ctx.data();
    let (locked, failed) = lock_all(ctx.serenity_context(), data).await?;
    let embed = modlog::entry(ctx.author().id, "Server locked down", RED)
        .field("Locked", locked.to_string(), true)
        .field("Failed", failed.to_string(), true)
        .field("Reason", reason.as_deref().unwrap_or(NO_REASON), false);
    let reply = format!("Locked {locked} channel(s). {failed} failed.");
    modlog::post_and_reply(ctx, embed, reply).await
}

/// Unlock every channel the lockdown locked
#[poise::command(slash_command, guild_only, ephemeral, check = "senior")]
async fn end(ctx: Context<'_>) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let data = ctx.data();
    if data.db.bulk_locks().await?.is_empty() {
        return Err(notice("The server isn't locked down."));
    }
    let (unlocked, failed) = unlock_all(ctx.serenity_context(), data).await?;
    let embed = modlog::entry(ctx.author().id, "Lockdown ended", GREEN)
        .field("Unlocked", unlocked.to_string(), true)
        .field("Failed", failed.to_string(), true);
    let mut reply = format!("Unlocked {unlocked} channel(s).");
    if failed > 0 {
        reply.push_str(&format!(" {failed} failed. Run this again to retry them."));
    }
    modlog::post_and_reply(ctx, embed, reply).await
}

/// Choose whether lockdowns skip a channel
#[poise::command(slash_command, guild_only, ephemeral, check = "admin")]
async fn ignore(
    ctx: Context<'_>,
    #[description = "Channel to skip, or to stop skipping"] channel: serenity::GuildChannel,
) -> Result<(), Error> {
    let db = &ctx.data().db;
    let mut ignored = db.settings().await?.channels(LOCKDOWN_IGNORED);
    let before = ignored.len();
    ignored.retain(|id| *id != channel.id);
    let added = ignored.len() == before;
    if added {
        ignored.push(channel.id);
    }
    db.set(LOCKDOWN_IGNORED, &join_ids(&ignored)).await?;

    let verb = if added {
        "will now skip"
    } else {
        "will no longer skip"
    };
    let list: Vec<_> = ignored.iter().map(|id| format!("<#{id}>")).collect();
    let mut reply = format!("Lockdowns {verb} <#{}>.", channel.id);
    if !list.is_empty() {
        reply.push_str(&format!("\nSkipped: {}", list.join(" ")));
    }
    ctx.say(reply).await?;
    Ok(())
}

/// The role that stands for ordinary members, as chosen in `/setup`.
pub async fn default_role(data: &Data) -> Result<RoleId, Error> {
    let role = data.db.settings().await?.role(LOCKDOWN_ROLE);
    Ok(role.unwrap_or(data.guild_id.everyone_role()))
}

pub fn role_name(data: &Data, role: RoleId) -> String {
    if role == data.guild_id.everyone_role() {
        "@everyone".to_owned()
    } else {
        format!("<@&{role}>")
    }
}

/// Denies permissions in a channel or stops denying them, keeping everything else.
pub async fn set_denied(
    ctx: &serenity::Context,
    channel: &serenity::GuildChannel,
    kind: PermissionOverwriteType,
    permissions: Permissions,
    denied: bool,
) -> Result<(), Error> {
    let current = channel
        .permission_overwrites
        .iter()
        .find(|o| o.kind == kind);
    let (allow, deny) = current.map_or((Permissions::empty(), Permissions::empty()), |found| {
        (found.allow, found.deny)
    });
    let changed = PermissionOverwrite {
        allow: if denied { allow - permissions } else { allow },
        deny: if denied {
            deny | permissions
        } else {
            deny - permissions
        },
        kind,
    };
    channel.create_permission(ctx, changed).await?;
    Ok(())
}

/// Shows or hides a channel for a member or role.
async fn set_hidden(
    ctx: Context<'_>,
    channel: Option<serenity::GuildChannel>,
    role: Option<serenity::Role>,
    member: Option<serenity::User>,
    hidden: bool,
) -> Result<(), Error> {
    if role.is_some() && member.is_some() {
        return Err(notice("Choose a role or a member, not both."));
    }
    ctx.defer_ephemeral().await?;
    let data = ctx.data();
    let channel = fetch(ctx, channel).await?;
    let bot_id = ctx.framework().bot_id();
    let (kind, who) = match (member, role) {
        (Some(member), _) if member.id == bot_id => {
            return Err(notice("I need to see the channel to manage it."));
        }
        (Some(member), _) => (
            PermissionOverwriteType::Member(member.id),
            format!("<@{}>", member.id),
        ),
        (None, role) => {
            let role = match role {
                Some(role) => role.id,
                None => default_role(data).await?,
            };
            (PermissionOverwriteType::Role(role), role_name(data, role))
        }
    };
    let view = Permissions::VIEW_CHANNEL;
    if hidden {
        // Otherwise the bot could hide the channel from itself.
        let bot = PermissionOverwriteType::Member(bot_id);
        let own = channel.permission_overwrites.iter().find(|o| o.kind == bot);
        let (allow, deny) = own.map_or((Permissions::empty(), Permissions::empty()), |own| {
            (own.allow, own.deny)
        });
        let own = PermissionOverwrite {
            allow: allow | view,
            deny: deny - view,
            kind: bot,
        };
        channel.create_permission(ctx, own).await?;
    }
    set_denied(ctx.serenity_context(), &channel, kind, view, hidden).await?;

    let verb = if hidden { "hidden" } else { "shown" };
    let embed = modlog::entry(ctx.author().id, &format!("Channel {verb}"), BLUE)
        .field("Channel", format!("<#{}>", channel.id), true)
        .field(if hidden { "From" } else { "To" }, &who, true);
    let reply = match hidden {
        true => format!("<#{}> is now hidden from {who}.", channel.id),
        false => format!("<#{}> is no longer hidden from {who}.", channel.id),
    };
    modlog::post_and_reply(ctx, embed, reply).await
}

/// Hide a channel from members, a role or one member
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
pub async fn hide(
    ctx: Context<'_>,
    #[description = "Channel to hide (this one by default)"] channel: Option<
        serenity::GuildChannel,
    >,
    #[description = "Role to hide it from (all members by default)"] role: Option<serenity::Role>,
    #[description = "Member to hide it from"] member: Option<serenity::User>,
) -> Result<(), Error> {
    set_hidden(ctx, channel, role, member, true).await
}

/// Stop hiding a channel from members, a role or one member
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
pub async fn unhide(
    ctx: Context<'_>,
    #[description = "Channel to show (this one by default)"] channel: Option<
        serenity::GuildChannel,
    >,
    #[description = "Role to show it to (all members by default)"] role: Option<serenity::Role>,
    #[description = "Member to show it to"] member: Option<serenity::User>,
) -> Result<(), Error> {
    set_hidden(ctx, channel, role, member, false).await
}

/// Limit how often members can send messages
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
pub async fn slowmode(
    ctx: Context<'_>,
    #[description = "Time between messages, such as 10s or 5m (6h at most), or off"] delay: String,
    #[description = "Channel to change (this one by default)"]
    #[channel_types("Text", "Forum", "Voice", "Stage")]
    channel: Option<serenity::GuildChannel>,
) -> Result<(), Error> {
    let secs = match delay.trim() {
        "off" | "0" => Some(0),
        text => duration::parse(text),
    };
    let secs = secs
        .and_then(|secs| u16::try_from(secs).ok())
        .filter(|secs| *secs <= 6 * 60 * 60)
        .ok_or_else(|| notice("Use a delay like `10s` or `5m`, up to 6 hours, or `off`."))?;
    ctx.defer_ephemeral().await?;
    let channel = channel.map_or(ctx.channel_id(), |channel| channel.id);
    let edit = serenity::EditChannel::new().rate_limit_per_user(secs);
    channel.edit(ctx, edit).await?;

    let shown = match secs {
        0 => "off".to_owned(),
        secs => duration::format(secs.into()),
    };
    let embed = modlog::entry(ctx.author().id, "Slowmode changed", BLUE)
        .field("Channel", format!("<#{channel}>"), true)
        .field("Delay", &shown, true);
    modlog::post_and_reply(ctx, embed, format!("Slowmode in <#{channel}> is {shown}.")).await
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
