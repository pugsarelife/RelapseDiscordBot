use poise::serenity_prelude as serenity;
use tracing::warn;

use crate::settings::MOD_LOG;
use crate::{Context, Data, Error};

pub const BLUE: u32 = 0x0266ff;
pub const RED: u32 = 0xe5484d;
pub const ORANGE: u32 = 0xf5a524;
pub const GREEN: u32 = 0x30a46c;

/// Added to a reply when posting to the mod log failed.
pub const FAILED: &str =
    "\n-# I couldn't post this to the mod log. Check my access to that channel.";

/// Posts to the mod log. Returns false if a log is set but couldn't be posted to:
/// the action itself already happened, so this must not fail the command.
pub async fn post(ctx: &serenity::Context, data: &Data, embed: serenity::CreateEmbed) -> bool {
    post_with(ctx, data, embed, Vec::new()).await
}

pub async fn post_with(
    ctx: &serenity::Context,
    data: &Data,
    embed: serenity::CreateEmbed,
    buttons: Vec<serenity::CreateActionRow>,
) -> bool {
    let channel = match data.db.settings().await {
        Ok(settings) => settings.channel(MOD_LOG),
        Err(err) => {
            warn!(?err, "failed to read the mod log setting");
            return false;
        }
    };
    let Some(channel) = channel else { return true };
    let message = serenity::CreateMessage::new()
        .embed(embed.timestamp(serenity::Timestamp::now()))
        .components(buttons)
        .allowed_mentions(serenity::CreateAllowedMentions::new());
    match channel.send_message(ctx, message).await {
        Ok(_) => true,
        Err(err) => {
            warn!(?err, "failed to post to the mod log");
            false
        }
    }
}

/// An entry for something that isn't a case against a member.
pub fn entry(staff: serenity::UserId, title: &str, color: u32) -> serenity::CreateEmbed {
    serenity::CreateEmbed::new()
        .title(title)
        .color(color)
        .field("Staff", format!("<@{staff}>"), true)
}

/// Posts to the mod log, then replies to the staff member.
pub async fn post_and_reply(
    ctx: Context<'_>,
    embed: serenity::CreateEmbed,
    mut reply: String,
) -> Result<(), Error> {
    if !post(ctx.serenity_context(), ctx.data(), embed).await {
        reply.push_str(FAILED);
    }
    ctx.say(reply).await?;
    Ok(())
}
