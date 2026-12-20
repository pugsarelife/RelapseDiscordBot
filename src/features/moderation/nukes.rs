use std::time::Duration;

use poise::serenity_prelude as serenity;
use serenity::{ChannelId, GuildChannel};
use tracing::{error, warn};

use crate::confirm::confirm;
use crate::db::ScheduledNuke;
use crate::features::tickets;
use crate::modlog::{self, BLUE, RED};
use crate::notice::notice;
use crate::ranks::admin;
use crate::settings::{JAIL_CHANNEL, LOCKDOWN_IGNORED, MOD_LOG, join_ids};
use crate::{Context, Data, Error, duration, wait_for_server};

const CHECK_EVERY: Duration = Duration::from_secs(30);
const RETRY_AFTER_SECS: i64 = 60 * 60;
const MIN_INTERVAL_SECS: u64 = 60 * 60;

/// Refuses channels the bot depends on.
async fn check(data: &Data, channel: ChannelId) -> Result<(), Error> {
    let settings = data.db.settings().await?;
    if [settings.channel(MOD_LOG), settings.channel(JAIL_CHANNEL)].contains(&Some(channel)) {
        return Err(notice("The mod log and jail channels can't be nuked."));
    }
    if tickets::is_ticket(data, channel).await? {
        return Err(notice(
            "Tickets can't be nuked. Use `/tickets delete` instead.",
        ));
    }
    if data.db.lock(channel).await?.is_some() {
        return Err(notice("Unlock this channel first."));
    }
    Ok(())
}

/// Replaces a channel with an empty copy and moves everything that pointed at it.
async fn replace(
    ctx: &serenity::Context,
    data: &Data,
    old: &GuildChannel,
) -> Result<GuildChannel, Error> {
    let mut copy = serenity::CreateChannel::new(&old.name)
        .kind(old.kind)
        .position(old.position)
        .nsfw(old.nsfw)
        .permissions(old.permission_overwrites.clone());
    if let Some(topic) = old.topic.as_ref().filter(|topic| !topic.is_empty()) {
        copy = copy.topic(topic);
    }
    if let Some(parent) = old.parent_id {
        copy = copy.category(parent);
    }
    if let Some(delay) = old.rate_limit_per_user {
        copy = copy.rate_limit_per_user(delay);
    }
    let new = data.guild_id.create_channel(ctx, copy).await?;
    if let Err(err) = old.delete(ctx).await {
        // Discord won't delete some channels, such as the rules channel.
        new.delete(ctx).await?;
        return Err(err.into());
    }

    let mut ignored = data.db.settings().await?.channels(LOCKDOWN_IGNORED);
    if let Some(id) = ignored.iter_mut().find(|id| **id == old.id) {
        *id = new.id;
        data.db.set(LOCKDOWN_IGNORED, &join_ids(&ignored)).await?;
    }
    data.db.move_nuke(old.id, new.id).await?;
    // The nuke is done, so a panel that can't be posted again only gets logged.
    if let Err(err) = tickets::on_channel_replaced(ctx, data, old.id, new.id).await {
        warn!(?err, "failed to move ticket panels to a new channel");
    }
    Ok(new)
}

/// Replace a channel with an empty copy
#[poise::command(
    slash_command,
    guild_only,
    subcommands("now", "schedule", "cancel", "list", "preview"),
    subcommand_required
)]
pub async fn nuke(_: Context<'_>) -> Result<(), Error> {
    Ok(())
}

/// Delete this channel and replace it with an empty copy
#[poise::command(slash_command, guild_only, ephemeral, check = "admin")]
async fn now(ctx: Context<'_>) -> Result<(), Error> {
    let data = ctx.data();
    let old = super::channels::fetch(ctx, None).await?;
    check(data, old.id).await?;
    let question = format!(
        "Permanently delete **every message** in <#{}>? The channel is replaced with an empty copy, and links, webhooks and integrations that use it stop working.",
        old.id
    );
    if !confirm(ctx, &question, "Delete everything").await? {
        return Ok(());
    }
    let new = replace(ctx.serenity_context(), data, &old).await?;
    // The channel the command was used in is gone, so there's nowhere to reply.
    let embed = modlog::entry(ctx.author().id, "Channel nuked", RED).field(
        "Channel",
        format!("<#{}>\n{}", new.id, old.name),
        true,
    );
    modlog::post(ctx.serenity_context(), data, embed).await;
    Ok(())
}

/// Regularly replace a channel with an empty copy
#[poise::command(slash_command, guild_only, ephemeral, check = "admin")]
async fn schedule(
    ctx: Context<'_>,
    #[description = "Channel to clear"]
    #[channel_types("Text", "News")]
    channel: GuildChannel,
    #[description = "How often, such as 12h or 7d (1h at least)"] every: String,
    #[description = "Posted in the new channel each time"]
    #[max_length = 2000]
    message: Option<String>,
    #[description = "Copy pinned messages to this channel first"]
    #[channel_types("Text")]
    archive: Option<GuildChannel>,
) -> Result<(), Error> {
    let secs = duration::parse_option(Some(&every))?.unwrap_or_default();
    if secs < MIN_INTERVAL_SECS {
        return Err(notice("The shortest interval is 1 hour."));
    }
    if archive.as_ref().is_some_and(|to| to.id == channel.id) {
        return Err(notice("Pins need to be copied to a different channel."));
    }
    let data = ctx.data();
    check(data, channel.id).await?;
    let length = duration::format(secs);
    let question = format!(
        "Permanently delete **every message** in <#{}> every {length}, starting {length} from now? Links, webhooks and integrations that use the channel stop working each time.",
        channel.id
    );
    if !confirm(ctx, &question, "Schedule it").await? {
        return Ok(());
    }
    let next_at = duration::now() + secs as i64;
    data.db
        .schedule_nuke(
            channel.id,
            secs,
            next_at,
            message.as_deref().unwrap_or_default(),
            archive.map(|to| to.id),
        )
        .await?;
    let embed = modlog::entry(ctx.author().id, "Nuke scheduled", RED)
        .field("Channel", format!("<#{}>", channel.id), true)
        .field("Every", &length, true);
    let reply = format!("<#{}> will be cleared <t:{next_at}:R>.", channel.id);
    modlog::post_and_reply(ctx, embed, reply).await
}

/// Stop regularly clearing a channel
#[poise::command(slash_command, guild_only, ephemeral, check = "admin")]
async fn cancel(
    ctx: Context<'_>,
    #[description = "Channel to keep"] channel: GuildChannel,
) -> Result<(), Error> {
    if !ctx.data().db.cancel_nuke(channel.id).await? {
        return Err(notice("That channel isn't scheduled to be cleared."));
    }
    let embed = modlog::entry(ctx.author().id, "Scheduled nuke cancelled", BLUE).field(
        "Channel",
        format!("<#{}>", channel.id),
        true,
    );
    let reply = format!("<#{}> will no longer be cleared.", channel.id);
    modlog::post_and_reply(ctx, embed, reply).await
}

/// See which channels are regularly cleared
#[poise::command(slash_command, guild_only, ephemeral, check = "admin")]
async fn list(ctx: Context<'_>) -> Result<(), Error> {
    let nukes = ctx.data().db.nukes().await?;
    if nukes.is_empty() {
        return Err(notice("No channels are scheduled to be cleared."));
    }
    let lines: Vec<_> = nukes
        .iter()
        .map(|nuke| {
            let archive = nuke
                .archive()
                .map_or(String::new(), |to| format!(", pins copied to <#{to}>"));
            format!(
                "<#{}>: every {}, next <t:{}:R>{archive}",
                nuke.channel(),
                duration::format(nuke.every_secs as u64),
                nuke.next_at
            )
        })
        .collect();
    let embed = serenity::CreateEmbed::new()
        .title("Scheduled nukes")
        .color(BLUE)
        .description(lines.join("\n").chars().take(4000).collect::<String>());
    ctx.send(poise::CreateReply::default().embed(embed)).await?;
    Ok(())
}

/// See the message posted after a scheduled nuke
#[poise::command(slash_command, guild_only, ephemeral, check = "admin")]
async fn preview(
    ctx: Context<'_>,
    #[description = "Scheduled channel"] channel: GuildChannel,
) -> Result<(), Error> {
    let nukes = ctx.data().db.nukes().await?;
    let nuke = nukes
        .iter()
        .find(|nuke| nuke.channel() == channel.id)
        .ok_or_else(|| notice("That channel isn't scheduled to be cleared."))?;
    if nuke.message.is_empty() {
        return Err(notice("No message is posted after that nuke."));
    }
    ctx.say(&nuke.message).await?;
    Ok(())
}

/// Runs scheduled nukes when they're due.
pub async fn run(ctx: serenity::Context, data: Data) {
    let mut timer = tokio::time::interval(CHECK_EVERY);
    loop {
        timer.tick().await;
        wait_for_server(&ctx, &data).await;
        let nukes = match data.db.nukes().await {
            Ok(nukes) => nukes,
            Err(err) => {
                error!(?err, "failed to look up scheduled nukes");
                continue;
            }
        };
        for nuke in nukes {
            if nuke.next_at > duration::now() {
                continue;
            }
            let (channel, wait) = match run_one(&ctx, &data, &nuke).await {
                Ok(new) => (new, nuke.every_secs),
                Err(err) => {
                    warn!(?err, ?nuke, "a scheduled nuke failed");
                    (nuke.channel(), RETRY_AFTER_SECS)
                }
            };
            let next = duration::now() + wait;
            if let Err(err) = data.db.delay_nuke(channel, next).await {
                error!(?err, "failed to save when the next nuke is due");
                // Without a new time this would clear the channel over and over.
                return;
            }
        }
    }
}

/// Returns the channel that now has the schedule.
async fn run_one(
    ctx: &serenity::Context,
    data: &Data,
    nuke: &ScheduledNuke,
) -> Result<ChannelId, Error> {
    let channels = data.guild_id.channels(ctx).await?;
    let Some(old) = channels.get(&nuke.channel()) else {
        data.db.cancel_nuke(nuke.channel()).await?;
        return Ok(nuke.channel());
    };
    check(data, old.id).await?;
    if let Some(archive) = nuke.archive() {
        let mut pins = old.pins(ctx).await?;
        pins.reverse();
        for pin in pins {
            // A failed copy stops the nuke, so pins are never lost.
            archive.send_message(ctx, copy_of(&pin, &old.name)).await?;
        }
    }
    let new = replace(ctx, data, old).await?;
    if !nuke.message.is_empty() {
        let message = serenity::CreateMessage::new()
            .content(&nuke.message)
            .allowed_mentions(serenity::CreateAllowedMentions::new());
        if let Err(err) = new.send_message(ctx, message).await {
            warn!(?err, "failed to post the message after a nuke");
        }
    }
    let bot = ctx.cache.current_user().id;
    let embed = modlog::entry(bot, "Channel nuked on schedule", RED).field(
        "Channel",
        format!("<#{}>", new.id),
        true,
    );
    modlog::post(ctx, data, embed).await;
    Ok(new.id)
}

fn copy_of(pin: &serenity::Message, channel: &str) -> serenity::CreateMessage {
    let files: Vec<_> = pin
        .attachments
        .iter()
        .map(|file| format!("\n[{}]({})", file.filename, file.url))
        .collect();
    let text: String = format!("{}{}", pin.content, files.concat())
        .chars()
        .take(4000)
        .collect();
    let embed = serenity::CreateEmbed::new()
        .author(serenity::CreateEmbedAuthor::new(&pin.author.name).icon_url(pin.author.face()))
        .description(text)
        .footer(serenity::CreateEmbedFooter::new(format!(
            "Pinned in #{channel}"
        )))
        .timestamp(pin.timestamp)
        .color(BLUE);
    serenity::CreateMessage::new().embed(embed)
}
