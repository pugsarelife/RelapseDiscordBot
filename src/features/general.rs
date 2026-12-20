use crate::{Context, Error};

/// Check that the bot is online
#[poise::command(slash_command, guild_only, ephemeral)]
pub async fn ping(ctx: Context<'_>) -> Result<(), Error> {
    ctx.say("Pong!").await?;
    Ok(())
}
