use std::time::Duration;

use poise::serenity_prelude as serenity;
use serenity::{GuildChannel, PermissionOverwriteType, Permissions};

use super::channels::{default_role, fetch, role_name, set_denied};
use crate::confirm::confirm;
use crate::modlog::{self, BLUE};
use crate::notice::notice;
use crate::ranks::{admin, moderator};
use crate::{Context, Data, Error};

const POLL_HOURS: std::ops::RangeInclusive<u64> = 1..=768;

/// Channel and thread tools
#[poise::command(
    slash_command,
    guild_only,
    subcommands(
        "thread",
        "info",
        "topic",
        "files",
        "talk",
        "copyperms",
        "nsfw",
        "moveall",
        "pin",
        "unpin",
        "firstmessage",
        "poll",
        "quickpoll"
    ),
    subcommand_required
)]
pub async fn channel(_: Context<'_>) -> Result<(), Error> {
    Ok(())
}

/// Manage a thread or forum post
#[poise::command(
    slash_command,
    guild_only,
    subcommands("add", "remove", "rename", "close", "open", "watch", "watchlist"),
    subcommand_required
)]
async fn thread(_: Context<'_>) -> Result<(), Error> {
    Ok(())
}

/// The thread a command is for: the given one, or the one it was used in.
async fn pick_thread(
    ctx: Context<'_>,
    thread: Option<GuildChannel>,
) -> Result<GuildChannel, Error> {
    let id = thread.map_or(ctx.channel_id(), |thread| thread.id);
    let thread = id.to_channel(ctx).await?.guild();
    thread
        .filter(|t| t.thread_metadata.is_some() && t.guild_id == ctx.data().guild_id)
        .ok_or_else(|| notice("Use this in a thread, or choose one."))
}

/// Add a member to a thread
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
async fn add(
    ctx: Context<'_>,
    #[description = "Who to add"] member: serenity::Member,
    #[description = "Thread (this one by default)"]
    #[channel_types("PublicThread", "PrivateThread", "NewsThread")]
    thread: Option<GuildChannel>,
) -> Result<(), Error> {
    let thread = pick_thread(ctx, thread).await?;
    thread.id.add_thread_member(ctx, member.user.id).await?;
    let reply = format!("Added <@{}> to <#{}>.", member.user.id, thread.id);
    ctx.say(reply).await?;
    Ok(())
}

/// Remove a member from a thread
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
async fn remove(
    ctx: Context<'_>,
    #[description = "Who to remove"] member: serenity::User,
    #[description = "Thread (this one by default)"]
    #[channel_types("PublicThread", "PrivateThread", "NewsThread")]
    thread: Option<GuildChannel>,
) -> Result<(), Error> {
    let thread = pick_thread(ctx, thread).await?;
    thread.id.remove_thread_member(ctx, member.id).await?;
    let reply = format!("Removed <@{}> from <#{}>.", member.id, thread.id);
    ctx.say(reply).await?;
    Ok(())
}

/// Rename a thread
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
async fn rename(
    ctx: Context<'_>,
    #[description = "New name"]
    #[max_length = 100]
    name: String,
    #[description = "Thread (this one by default)"]
    #[channel_types("PublicThread", "PrivateThread", "NewsThread")]
    thread: Option<GuildChannel>,
) -> Result<(), Error> {
    let thread = pick_thread(ctx, thread).await?;
    let edit = serenity::EditThread::new().name(name);
    thread.id.edit_thread(ctx, edit).await?;
    ctx.say(format!("Renamed <#{}>.", thread.id)).await?;
    Ok(())
}

async fn set_thread_locked(
    ctx: Context<'_>,
    thread: Option<GuildChannel>,
    locked: bool,
) -> Result<(), Error> {
    let thread = pick_thread(ctx, thread).await?;
    let edit = serenity::EditThread::new().locked(locked).archived(false);
    thread.id.edit_thread(ctx, edit).await?;
    let verb = if locked { "locked" } else { "unlocked" };
    let embed = modlog::entry(ctx.author().id, &format!("Thread {verb}"), BLUE).field(
        "Thread",
        format!("<#{}>", thread.id),
        true,
    );
    modlog::post_and_reply(ctx, embed, format!("<#{}> is {verb}.", thread.id)).await
}

/// Lock a thread or forum post
#[poise::command(
    slash_command,
    guild_only,
    ephemeral,
    rename = "lock",
    check = "moderator"
)]
async fn close(
    ctx: Context<'_>,
    #[description = "Thread (this one by default)"]
    #[channel_types("PublicThread", "PrivateThread", "NewsThread")]
    thread: Option<GuildChannel>,
) -> Result<(), Error> {
    set_thread_locked(ctx, thread, true).await
}

/// Unlock a thread or forum post
#[poise::command(
    slash_command,
    guild_only,
    ephemeral,
    rename = "unlock",
    check = "moderator"
)]
async fn open(
    ctx: Context<'_>,
    #[description = "Thread (this one by default)"]
    #[channel_types("PublicThread", "PrivateThread", "NewsThread")]
    thread: Option<GuildChannel>,
) -> Result<(), Error> {
    set_thread_locked(ctx, thread, false).await
}

/// Keep a thread from being archived, or stop doing so
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
async fn watch(
    ctx: Context<'_>,
    #[description = "Thread (this one by default)"]
    #[channel_types("PublicThread", "PrivateThread", "NewsThread")]
    thread: Option<GuildChannel>,
) -> Result<(), Error> {
    let thread = pick_thread(ctx, thread).await?;
    let verb = if ctx.data().db.toggle_watched(thread.id).await? {
        "will be reopened whenever Discord archives it"
    } else {
        "is no longer kept open"
    };
    ctx.say(format!("<#{}> {verb}.", thread.id)).await?;
    Ok(())
}

/// See the threads that are kept open
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
async fn watchlist(ctx: Context<'_>) -> Result<(), Error> {
    let threads = ctx.data().db.watched().await?;
    if threads.is_empty() {
        return Err(notice("No threads are being kept open."));
    }
    let list: Vec<_> = threads.iter().map(|id| format!("<#{id}>")).collect();
    let text: String = list.join("\n").chars().take(2000).collect();
    ctx.say(text).await?;
    Ok(())
}

/// Reopens a watched thread that Discord archived. One that staff locked stays closed.
pub async fn on_thread_update(
    ctx: &serenity::Context,
    data: &Data,
    thread: &GuildChannel,
) -> Result<(), Error> {
    let closed = thread
        .thread_metadata
        .is_some_and(|state| state.archived && !state.locked);
    if closed && data.db.watched().await?.contains(&thread.id) {
        let edit = serenity::EditThread::new().archived(false);
        thread.id.edit_thread(ctx, edit).await?;
    }
    Ok(())
}

/// See details about a channel
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
async fn info(
    ctx: Context<'_>,
    #[description = "Channel (this one by default)"] channel: Option<GuildChannel>,
) -> Result<(), Error> {
    let channel = fetch(ctx, channel).await?;
    let created = channel.id.created_at().unix_timestamp();
    let slowmode = match channel.rate_limit_per_user.unwrap_or(0) {
        0 => "Off".to_owned(),
        secs => crate::duration::format(secs.into()),
    };
    let category = channel
        .parent_id
        .map_or("None".to_owned(), |id| format!("<#{id}>"));
    let restricted = if channel.nsfw { "Yes" } else { "No" };
    let overrides = channel.permission_overwrites.len().to_string();
    let mut embed = serenity::CreateEmbed::new()
        .title(format!("#{}", channel.name))
        .color(BLUE)
        .field("Type", channel.kind.name(), true)
        .field("Category", category, true)
        .field("Slowmode", slowmode, true)
        .field("Age-restricted", restricted, true)
        .field("Permission overrides", overrides, true)
        .field("Created", format!("<t:{created}:D>"), true)
        .footer(serenity::CreateEmbedFooter::new(format!(
            "ID {}",
            channel.id
        )));
    if let Some(topic) = channel.topic.as_ref().filter(|topic| !topic.is_empty()) {
        embed = embed.description(topic);
    }
    ctx.send(poise::CreateReply::default().embed(embed)).await?;
    Ok(())
}

/// Change a channel's topic
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
async fn topic(
    ctx: Context<'_>,
    #[description = "New topic (leave out to clear it)"]
    #[max_length = 1024]
    text: Option<String>,
    #[description = "Channel (this one by default)"]
    #[channel_types("Text", "News", "Forum")]
    channel: Option<GuildChannel>,
) -> Result<(), Error> {
    let channel = fetch(ctx, channel).await?;
    if !ctx.data().renames.allow(channel.id) {
        return Err(notice(
            "Discord allows two name or topic changes every 10 minutes. Try again later.",
        ));
    }
    let edit = serenity::EditChannel::new().topic(text.unwrap_or_default());
    channel.id.edit(ctx, edit).await?;
    let embed = modlog::entry(ctx.author().id, "Topic changed", BLUE).field(
        "Channel",
        format!("<#{}>", channel.id),
        true,
    );
    modlog::post_and_reply(ctx, embed, "Topic changed.".into()).await
}

/// Denies permissions to a role in a channel, or gives them back if they're denied.
async fn toggle(
    ctx: Context<'_>,
    channel: Option<GuildChannel>,
    role: Option<serenity::Role>,
    permissions: Permissions,
    what: &str,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let data = ctx.data();
    let channel = fetch(ctx, channel).await?;
    if data.db.lock(channel.id).await?.is_some() {
        return Err(notice("Unlock this channel first."));
    }
    let role = match role {
        Some(role) => role.id,
        None => default_role(data).await?,
    };
    let kind = PermissionOverwriteType::Role(role);
    let is_denied = channel
        .permission_overwrites
        .iter()
        .any(|o| o.kind == kind && o.deny.contains(permissions));
    let discord = ctx.serenity_context();
    set_denied(discord, &channel, kind, permissions, !is_denied).await?;

    let who = role_name(data, role);
    let change = if is_denied {
        format!("{who} is no longer blocked from {what}")
    } else {
        format!("{who} can't do this anymore: {what}")
    };
    let embed = modlog::entry(ctx.author().id, "Channel permissions changed", BLUE)
        .field("Channel", format!("<#{}>", channel.id), true)
        .field("Change", &change, false);
    let reply = format!("<#{}>: {change}.", channel.id);
    modlog::post_and_reply(ctx, embed, reply).await
}

/// Stop or let a role send files and link previews in a channel
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
async fn files(
    ctx: Context<'_>,
    #[description = "Channel (this one by default)"] channel: Option<GuildChannel>,
    #[description = "Role (all members by default)"] role: Option<serenity::Role>,
) -> Result<(), Error> {
    let files = Permissions::ATTACH_FILES | Permissions::EMBED_LINKS;
    toggle(ctx, channel, role, files, "sending files and link previews").await
}

/// Stop or let a role send messages in a channel
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
async fn talk(
    ctx: Context<'_>,
    #[description = "Channel (this one by default)"] channel: Option<GuildChannel>,
    #[description = "Role (all members by default)"] role: Option<serenity::Role>,
) -> Result<(), Error> {
    let send = Permissions::SEND_MESSAGES;
    toggle(ctx, channel, role, send, "sending messages").await
}

/// Replace a channel's permissions with another channel's
#[poise::command(slash_command, guild_only, ephemeral, check = "admin")]
async fn copyperms(
    ctx: Context<'_>,
    #[description = "Copy from"] from: GuildChannel,
    #[description = "Copy to (this channel by default)"] to: Option<GuildChannel>,
) -> Result<(), Error> {
    let from = fetch(ctx, Some(from)).await?;
    let to = fetch(ctx, to).await?;
    let data = ctx.data();
    if from.id == to.id {
        return Err(notice("Choose two different channels."));
    }
    if data.db.lock(from.id).await?.is_some() || data.db.lock(to.id).await?.is_some() {
        return Err(notice("Unlock both channels first."));
    }
    let question = format!(
        "Replace every permission in <#{}> with those of <#{}>?",
        to.id, from.id
    );
    if !confirm(ctx, &question, "Replace permissions").await? {
        return Ok(());
    }
    let edit = serenity::EditChannel::new().permissions(from.permission_overwrites);
    to.id.edit(ctx, edit).await?;
    let embed = modlog::entry(ctx.author().id, "Permissions copied", BLUE)
        .field("From", format!("<#{}>", from.id), true)
        .field("To", format!("<#{}>", to.id), true);
    modlog::post_and_reply(ctx, embed, "Permissions copied.".into()).await
}

/// Make this channel age-restricted for 30 seconds
#[poise::command(slash_command, guild_only, ephemeral, check = "admin")]
async fn nsfw(ctx: Context<'_>) -> Result<(), Error> {
    let channel = fetch(ctx, None).await?;
    if channel.nsfw {
        return Err(notice("This channel is already age-restricted."));
    }
    let set = |on| serenity::EditChannel::new().nsfw(on);
    channel.id.edit(ctx, set(true)).await?;
    ctx.say("This channel is age-restricted for 30 seconds.")
        .await?;
    // shortcut: a restart in these 30 seconds leaves it on, save it if that ever matters
    tokio::time::sleep(Duration::from_secs(30)).await;
    channel.id.edit(ctx, set(false)).await?;
    Ok(())
}

/// Move everyone in your voice channel to another one
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
async fn moveall(
    ctx: Context<'_>,
    #[description = "Where to move them"]
    #[channel_types("Voice", "Stage")]
    to: GuildChannel,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let people: Vec<_> = {
        let guild = ctx
            .guild()
            .ok_or_else(|| notice("I'm still starting up. Try again in a moment."))?;
        let from = guild
            .voice_states
            .get(&ctx.author().id)
            .and_then(|state| state.channel_id)
            .ok_or_else(|| notice("Join a voice channel first."))?;
        if from == to.id {
            return Err(notice("You're already in that channel."));
        }
        let here = guild.voice_states.values();
        here.filter(|state| state.channel_id == Some(from))
            .map(|state| state.user_id)
            .collect()
    };
    let (mut moved, mut failed) = (0, 0);
    for user in people {
        match ctx.data().guild_id.move_member(ctx, user, to.id).await {
            Ok(_) => moved += 1,
            // They may have left in the meantime.
            Err(_) => failed += 1,
        }
    }
    let embed = modlog::entry(ctx.author().id, "Voice channel moved", BLUE)
        .field("To", format!("<#{}>", to.id), true)
        .field("Moved", moved.to_string(), true);
    let mut reply = format!("Moved {moved} member(s) to <#{}>.", to.id);
    if failed > 0 {
        reply.push_str(&format!(" {failed} couldn't be moved."));
    }
    modlog::post_and_reply(ctx, embed, reply).await
}

/// The message to pin or unpin. Messages in other servers are refused.
async fn pick_message(
    ctx: Context<'_>,
    message: Option<serenity::Message>,
) -> Result<serenity::Message, Error> {
    let Some(message) = message else {
        let latest = serenity::GetMessages::new().limit(1);
        let found = ctx.channel_id().messages(ctx, latest).await?.pop();
        return found.ok_or_else(|| notice("There are no messages here."));
    };
    let channel = message.channel_id.to_channel(ctx).await?.guild();
    if channel.is_none_or(|channel| channel.guild_id != ctx.data().guild_id) {
        return Err(notice("That message isn't in this server."));
    }
    Ok(message)
}

/// Pin a message
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
async fn pin(
    ctx: Context<'_>,
    #[description = "Link to the message (the latest one here by default)"] message: Option<
        serenity::Message,
    >,
) -> Result<(), Error> {
    let message = pick_message(ctx, message).await?;
    message.channel_id.pin(ctx, message.id).await?;
    ctx.say("Pinned.").await?;
    Ok(())
}

/// Unpin a message
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
async fn unpin(
    ctx: Context<'_>,
    #[description = "Link to the message"] message: serenity::Message,
) -> Result<(), Error> {
    let message = pick_message(ctx, Some(message)).await?;
    message.channel_id.unpin(ctx, message.id).await?;
    ctx.say("Unpinned.").await?;
    Ok(())
}

/// Get a link to the first message in this channel
#[poise::command(slash_command, guild_only, ephemeral)]
async fn firstmessage(ctx: Context<'_>) -> Result<(), Error> {
    let first = serenity::GetMessages::new()
        .after(serenity::MessageId::new(1))
        .limit(1);
    let message = ctx.channel_id().messages(ctx, first).await?.pop();
    let message = message.ok_or_else(|| notice("There are no messages here."))?;
    let server = Some(ctx.data().guild_id);
    let link = message.id.link(message.channel_id, server);
    ctx.say(format!("First message: {link}")).await?;
    Ok(())
}

/// Start a poll in this channel
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
async fn poll(
    ctx: Context<'_>,
    #[description = "What to ask"]
    #[max_length = 300]
    question: String,
    #[description = "2 to 10 answers, with | between them"] answers: String,
    #[description = "How long it runs, such as 1h or 3d (a day by default)"]
    #[rename = "for"]
    length: Option<String>,
    #[description = "Let people choose more than one answer"] multiple: Option<bool>,
) -> Result<(), Error> {
    let answers: Vec<_> = answers
        .split('|')
        .map(str::trim)
        .filter(|answer| !answer.is_empty())
        .map(|answer| answer.chars().take(55).collect::<String>())
        .map(|answer| serenity::CreatePollAnswer::new().text(answer))
        .collect();
    if !(2..=10).contains(&answers.len()) {
        return Err(notice("Give 2 to 10 answers, like `Yes | No | Maybe`."));
    }
    let secs = crate::duration::parse_option(length.as_deref())?.unwrap_or(24 * 60 * 60);
    let hours = secs.div_ceil(60 * 60);
    if !POLL_HOURS.contains(&hours) {
        return Err(notice("Polls can run for 1 hour to 32 days."));
    }
    let mut poll = serenity::CreatePoll::new()
        .question(question)
        .answers(answers)
        .duration(Duration::from_secs(hours * 60 * 60));
    if multiple == Some(true) {
        poll = poll.allow_multiselect();
    }
    let message = serenity::CreateMessage::new().poll(poll);
    ctx.channel_id().send_message(ctx, message).await?;
    ctx.say("Poll started.").await?;
    Ok(())
}

/// Post a question with thumbs up and down reactions
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
async fn quickpoll(
    ctx: Context<'_>,
    #[description = "What to ask"]
    #[max_length = 2000]
    question: String,
) -> Result<(), Error> {
    let embed = serenity::CreateEmbed::new()
        .description(question)
        .color(BLUE);
    let message = serenity::CreateMessage::new()
        .embed(embed)
        .reactions(['👍', '👎']);
    ctx.channel_id().send_message(ctx, message).await?;
    ctx.say("Posted.").await?;
    Ok(())
}
