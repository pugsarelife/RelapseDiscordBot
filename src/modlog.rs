use poise::serenity_prelude as serenity;
use tracing::warn;

use crate::settings::MOD_LOG;
use crate::{Context, Error};

pub const BLUE: u32 = 0x0266ff;
pub const RED: u32 = 0xe5484d;
pub const ORANGE: u32 = 0xf5a524;
pub const GREEN: u32 = 0x30a46c;

/// Posts to the mod log. Returns false if a log is set but couldn't be posted to:
/// the action itself already happened, so this must not fail the command.
async fn post(ctx: Context<'_>, embed: serenity::CreateEmbed) -> bool {
    let channel = match ctx.data().db.settings().await {
        Ok(settings) => settings.channel(MOD_LOG),
        Err(err) => {
            warn!(?err, "failed to read the mod log setting");
            return false;
        }
    };
    let Some(channel) = channel else { return true };
    let message = serenity::CreateMessage::new()
        .embed(embed.timestamp(serenity::Timestamp::now()))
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
pub fn entry(ctx: Context<'_>, title: &str, color: u32) -> serenity::CreateEmbed {
    serenity::CreateEmbed::new()
        .title(title)
        .color(color)
        .field("Staff", format!("<@{}>", ctx.author().id), true)
}

/// Posts to the mod log, then replies to the staff member.
pub async fn post_and_reply(
    ctx: Context<'_>,
    embed: serenity::CreateEmbed,
    mut reply: String,
) -> Result<(), Error> {
    if !post(ctx, embed).await {
        reply
            .push_str("\n-# I couldn't post this to the mod log. Check my access to that channel.");
    }
    ctx.say(reply).await?;
    Ok(())
}
