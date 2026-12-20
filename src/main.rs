mod config;
mod confirm;
mod db;
mod duration;
mod features;
mod modlog;
mod notice;
mod press;
mod ranks;
mod renames;
mod settings;

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use poise::serenity_prelude as serenity;
use tracing::{error, info};
use tracing_subscriber::EnvFilter;

use crate::config::Config;
use crate::db::Db;
use crate::notice::Notice;

struct Shared {
    db: Db,
    guild_id: serenity::GuildId,
    /// Held while changing a member's punishment roles, so two changes at once
    /// can't overwrite the roles saved for a jailed member.
    punishing: tokio::sync::Mutex<()>,
    snipes: features::Snipes,
    renames: renames::Renames,
    tickets: features::TicketState,
    security: features::SecurityState,
}

/// State shared by every command and event.
type Data = Arc<Shared>;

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
                    let data = framework.user_data().await;
                    features::on_event(framework.serenity_context, data, event).await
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
                let data = Arc::new(Shared {
                    db,
                    guild_id,
                    punishing: tokio::sync::Mutex::new(()),
                    snipes: features::Snipes::default(),
                    renames: renames::Renames::default(),
                    tickets: features::TicketState::default(),
                    security: features::SecurityState::default(),
                });
                tokio::spawn(features::end_expired_punishments(ctx.clone(), data.clone()));
                tokio::spawn(features::run_scheduled_nukes(ctx.clone(), data.clone()));
                tokio::spawn(features::run_ticket_timers(ctx.clone(), data.clone()));
                Ok(data)
            })
        })
        .build();

    let intents = serenity::GatewayIntents::GUILDS
        | serenity::GatewayIntents::GUILD_MEMBERS
        | serenity::GatewayIntents::GUILD_MODERATION
        | serenity::GatewayIntents::GUILD_VOICE_STATES
        | serenity::GatewayIntents::GUILD_MESSAGES
        | serenity::GatewayIntents::GUILD_MESSAGE_REACTIONS
        | serenity::GatewayIntents::MESSAGE_CONTENT;
    let mut cache = poise::serenity_prelude::cache::Settings::default();
    // Needed by /snipe, since Discord doesn't say what a deleted message said.
    cache.max_messages = 200;

    let mut http = serenity::HttpBuilder::new(&config.token);
    if let Some(url) = config.api_url {
        http = http.proxy(url).ratelimiter_disabled(true);
    }

    serenity::ClientBuilder::new_with_http(http.build(), intents)
        .cache_settings(cache)
        .framework(framework)
        .await
        .context("failed to create client")?
        .start()
        .await
        .context("client stopped")
}

/// Waits until Discord has sent the server's details. They arrive after the bot starts and
/// are missing during an outage, and timers can't check roles without them.
async fn wait_for_server(ctx: &serenity::Context, data: &Data) {
    while ctx.cache.guild(data.guild_id).is_none() {
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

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

    let text = describe(&error, &ctx.command().qualified_name);
    let reply = poise::CreateReply::default().content(text).ephemeral(true);
    if let Err(err) = ctx.send(reply).await {
        error!(?err, "failed to send error reply");
    }
}

/// What to tell the user. Notices and missing permissions are shown. Everything else is
/// logged in full, and the user sees only a generic message.
fn describe(error: &Error, source: &str) -> String {
    if let Some(Notice(text)) = error.downcast_ref() {
        return text.clone();
    }
    error!(source, ?error, "command failed");
    if is_missing_permission(error) {
        "Discord didn't let me do that. Check my permissions and that my role is high enough."
            .to_owned()
    } else {
        "Something went wrong. Please try again.".to_owned()
    }
}

fn is_missing_permission(error: &Error) -> bool {
    matches!(
        error.downcast_ref(),
        Some(serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(response)))
            if response.status_code == serenity::StatusCode::FORBIDDEN
    )
}
