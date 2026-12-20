mod config;
mod db;
mod duration;
mod features;
mod modlog;
mod notice;
mod ranks;
mod settings;

use anyhow::Context as _;
use poise::serenity_prelude as serenity;
use tracing::{error, info};
use tracing_subscriber::EnvFilter;

use crate::config::Config;
use crate::db::Db;
use crate::notice::Notice;

/// State shared by every command.
struct Data {
    db: Db,
    guild_id: serenity::GuildId,
    /// Held while jailing or changing the jail, so two staff members acting at
    /// once can't overwrite the roles saved for a jailed member.
    jail_lock: tokio::sync::Mutex<()>,
}

type Error = anyhow::Error;
type Context<'a> = poise::Context<'a, Data, Error>;
type ApplicationContext<'a> = poise::ApplicationContext<'a, Data, Error>;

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
    // Named after the server, so a test server's settings never reach the real one.
    let db = Db::open(format!("relapse-{guild_id}.db")).await?;

    let framework = poise::Framework::builder()
        .options(poise::FrameworkOptions {
            commands: features::commands(),
            on_error: |err| Box::pin(on_error(err)),
            event_handler: |framework, event| {
                Box::pin(async move {
                    if let serenity::FullEvent::ChannelCreate { channel } = event {
                        features::on_channel_create(
                            framework.serenity_context,
                            framework.user_data().await,
                            channel,
                        )
                        .await?;
                    }
                    Ok(())
                })
            },
            allowed_mentions: Some(serenity::CreateAllowedMentions::new()),
            ..Default::default()
        })
        .setup(move |ctx, ready, framework| {
            Box::pin(async move {
                poise::builtins::register_in_guild(ctx, &framework.options().commands, guild_id)
                    .await
                    .context("failed to register commands")?;
                info!(user = %ready.user.name, "connected");
                Ok(Data {
                    db,
                    guild_id,
                    jail_lock: tokio::sync::Mutex::new(()),
                })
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

/// Shows notices and missing permissions to the user. Everything else is logged in
/// full, and the user sees only a generic message.
async fn on_error(err: poise::FrameworkError<'_, Data, Error>) {
    let (error, ctx) = match err {
        poise::FrameworkError::Command { error, ctx, .. }
        | poise::FrameworkError::CommandCheckFailed {
            error: Some(error),
            ctx,
            ..
        } => (error, ctx),
        other => {
            if let Err(err) = poise::builtins::on_error(other).await {
                error!(?err, "failed to handle framework error");
            }
            return;
        }
    };

    let text = if let Some(Notice(text)) = error.downcast_ref() {
        text.as_str()
    } else {
        error!(command = %ctx.command().qualified_name, ?error, "command failed");
        if is_missing_permission(&error) {
            "Discord didn't let me do that. Check my permissions and that my role is high enough."
        } else {
            "Something went wrong. Please try again."
        }
    };
    let reply = poise::CreateReply::default().content(text).ephemeral(true);
    if let Err(err) = ctx.send(reply).await {
        error!(?err, "failed to send error reply");
    }
}

fn is_missing_permission(error: &Error) -> bool {
    matches!(
        error.downcast_ref(),
        Some(serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(response)))
            if response.status_code == serenity::StatusCode::FORBIDDEN
    )
}
