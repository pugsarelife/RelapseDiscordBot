mod config;
mod features;

use anyhow::Context as _;
use poise::serenity_prelude as serenity;
use tracing::{error, info};
use tracing_subscriber::EnvFilter;

use crate::config::Config;

/// State shared by every command.
struct Data {}

type Error = anyhow::Error;
type Context<'a> = poise::Context<'a, Data, Error>;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // A missing .env is fine: in production the variables come from the host.
    if let Err(err) = dotenvy::dotenv()
        && !err.not_found()
    {
        return Err(err).context("failed to read .env");
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let config = Config::from_env()?;
    let guild_id = serenity::GuildId::from(config.guild_id);

    let framework = poise::Framework::builder()
        .options(poise::FrameworkOptions {
            commands: features::commands(),
            on_error: |err| Box::pin(on_error(err)),
            ..Default::default()
        })
        .setup(move |ctx, ready, framework| {
            Box::pin(async move {
                poise::builtins::register_in_guild(ctx, &framework.options().commands, guild_id)
                    .await
                    .context("failed to register commands")?;
                info!(user = %ready.user.name, "connected");
                Ok(Data {})
            })
        })
        .build();

    serenity::ClientBuilder::new(&config.token, serenity::GatewayIntents::GUILDS)
        .framework(framework)
        .await
        .context("failed to create client")?
        .start()
        .await
        .context("client stopped")
}

/// Logs command failures in full, but shows the user only a generic message.
async fn on_error(err: poise::FrameworkError<'_, Data, Error>) {
    match err {
        poise::FrameworkError::Command { error, ctx, .. } => {
            error!(command = %ctx.command().qualified_name, ?error, "command failed");
            let reply = poise::CreateReply::default()
                .content("Something went wrong. Please try again.")
                .ephemeral(true);
            if let Err(err) = ctx.send(reply).await {
                error!(?err, "failed to send error reply");
            }
        }
        other => {
            if let Err(err) = poise::builtins::on_error(other).await {
                error!(?err, "failed to handle framework error");
            }
        }
    }
}
