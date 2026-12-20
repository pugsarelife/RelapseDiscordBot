use std::time::{Duration, Instant};

use poise::serenity_prelude as serenity;
use serenity::{
    ComponentInteractionDataKind as Kind, CreateActionRow, CreateButton, CreateSelectMenu,
    CreateSelectMenuKind as Menu,
};

use super::moderation::{Action, jail};
use crate::modlog::BLUE;
use crate::notice::{Notice, notice};
use crate::ranks::admin;
use crate::settings::{
    JAIL_CHANNEL, JAIL_ROLE, LOCKDOWN_ROLE, MOD_LOG, MODERATORS, SENIORS, Settings, join_roles,
};
use crate::{ApplicationContext, Context, Error};

/// Discord stops accepting edits to the panel 15 minutes after the command ran.
const PANEL_LIFETIME: Duration = Duration::from_secs(14 * 60);

/// Configure the bot
#[poise::command(
    slash_command,
    guild_only,
    subcommands("server", "messages"),
    subcommand_required,
    default_member_permissions = "ADMINISTRATOR"
)]
pub async fn setup(_: Context<'_>) -> Result<(), Error> {
    Ok(())
}

/// Choose the mod log, staff roles and jail
#[poise::command(slash_command, guild_only, ephemeral, check = "admin")]
async fn server(ctx: Context<'_>) -> Result<(), Error> {
    let closes_at = Instant::now() + PANEL_LIFETIME;
    let (embed, rows) = panel(&ctx.data().db.settings().await?);
    let reply = ctx
        .send(poise::CreateReply::default().embed(embed).components(rows))
        .await?;
    let message = reply.message().await?.id;

    while let Some(press) = serenity::ComponentInteractionCollector::new(ctx)
        .message_id(message)
        .author_id(ctx.author().id)
        .timeout(closes_at.saturating_duration_since(Instant::now()))
        .await
    {
        press.defer(ctx).await?;
        match apply(ctx, &press).await {
            Ok(None) => {}
            Ok(Some(text)) => followup(ctx, &press, text).await?,
            Err(err) => match err.downcast_ref::<Notice>() {
                Some(text) => followup(ctx, &press, text.to_string()).await?,
                None => return Err(err),
            },
        }
        let (embed, rows) = panel(&ctx.data().db.settings().await?);
        reply
            .edit(
                ctx,
                poise::CreateReply::default().embed(embed).components(rows),
            )
            .await?;
    }

    let (embed, _) = panel(&ctx.data().db.settings().await?);
    let closed = poise::CreateReply::default()
        .embed(embed)
        .components(vec![])
        .content("This panel has expired. Run `/setup server` to change anything else.");
    reply.edit(ctx, closed).await?;
    Ok(())
}

async fn followup(
    ctx: Context<'_>,
    press: &serenity::ComponentInteraction,
    text: String,
) -> Result<(), Error> {
    let message = serenity::CreateInteractionResponseFollowup::new()
        .content(text)
        .ephemeral(true);
    press.create_followup(ctx, message).await?;
    Ok(())
}

/// Saves one change from the panel. Returns text to show the admin, if any.
async fn apply(
    ctx: Context<'_>,
    press: &serenity::ComponentInteraction,
) -> Result<Option<String>, Error> {
    let data = ctx.data();
    let key = press.data.custom_id.as_str();
    match &press.data.kind {
        Kind::ChannelSelect { values } => {
            let Some(channel) = values.first() else {
                data.db.set(key, "").await?;
                return Ok(None);
            };
            let message = serenity::CreateMessage::new().embed(
                serenity::CreateEmbed::new()
                    .description("Staff actions will be posted here.")
                    .color(BLUE),
            );
            channel.send_message(ctx, message).await.map_err(|_| {
                notice(format!(
                    "I can't post in <#{channel}>. Let me view it, send messages and embed links there, then pick it again."
                ))
            })?;
            data.db.set(key, &channel.get().to_string()).await?;
            Ok(None)
        }
        Kind::RoleSelect { values } => {
            // @everyone has the server's ID. It must never become a staff role.
            let everyone = data.guild_id.get();
            let roles: Vec<_> = values
                .iter()
                .copied()
                .filter(|r| r.get() != everyone)
                .collect();
            data.db.set(key, &join_roles(&roles)).await?;
            Ok(None)
        }
        Kind::Button => {
            let failed = jail::prepare(ctx.serenity_context(), data).await?;
            Ok(Some(match failed {
                0 => "The jail is ready. Jailed members can only see the jail channel.".into(),
                n => format!(
                    "The jail is set up, but I couldn't hide {n} channel(s) from jailed members. Give me access to them and press the button again."
                ),
            }))
        }
        _ => Ok(None),
    }
}

fn panel(settings: &Settings) -> (serenity::CreateEmbed, Vec<CreateActionRow>) {
    let mentions = |key| {
        let roles = settings.roles(key);
        if roles.is_empty() {
            return "Not set".to_owned();
        }
        let roles: Vec<_> = roles.iter().map(|role| format!("<@&{role}>")).collect();
        roles.join(" ")
    };
    let channel = |key| match settings.channel(key) {
        Some(channel) => format!("<#{channel}>"),
        None => "Not set".to_owned(),
    };

    let embed = serenity::CreateEmbed::new()
        .title("Server setup")
        .color(BLUE)
        .description("Changes save as soon as you make them.")
        .field("Mod log", channel(MOD_LOG), true)
        .field("Jail", channel(JAIL_CHANNEL), true)
        .field(
            "Lockdown role",
            match settings.role(LOCKDOWN_ROLE) {
                Some(role) => format!("<@&{role}>"),
                None => "@everyone".to_owned(),
            },
            true,
        )
        .field(
            "Moderators: warn, timeout, jail, purge, lock",
            mentions(MODERATORS),
            false,
        )
        .field(
            "Senior staff: also kick, ban, delete cases",
            mentions(SENIORS),
            false,
        );

    let role_menu = |key, label, max| {
        let kind = Menu::Role {
            default_roles: Some(settings.roles(key)),
        };
        CreateActionRow::SelectMenu(
            CreateSelectMenu::new(key, kind)
                .placeholder(label)
                .min_values(0)
                .max_values(max),
        )
    };
    let log_menu = Menu::Channel {
        channel_types: Some(vec![serenity::ChannelType::Text]),
        default_channels: Some(settings.channel(MOD_LOG).into_iter().collect()),
    };
    let jail_label = match settings.role(JAIL_ROLE) {
        Some(_) => "Repair jail",
        None => "Set up jail",
    };
    let rows = vec![
        CreateActionRow::SelectMenu(
            CreateSelectMenu::new(MOD_LOG, log_menu)
                .placeholder("Mod log channel")
                .min_values(0),
        ),
        role_menu(MODERATORS, "Moderator roles", 10),
        role_menu(SENIORS, "Senior staff roles", 10),
        role_menu(LOCKDOWN_ROLE, "Lockdown role (empty for @everyone)", 1),
        CreateActionRow::Buttons(vec![
            CreateButton::new(JAIL_ROLE)
                .label(jail_label)
                .style(serenity::ButtonStyle::Secondary),
        ]),
    ];
    (embed, rows)
}

#[derive(Debug, poise::Modal)]
#[name = "DM messages (leave empty to send none)"]
struct Messages {
    #[name = "Warn: {server} {reason}"]
    #[paragraph]
    #[max_length = 1000]
    warn: Option<String>,
    #[name = "Timeout: {server} {reason} {duration}"]
    #[paragraph]
    #[max_length = 1000]
    timeout: Option<String>,
    #[name = "Jail: {server} {reason}"]
    #[paragraph]
    #[max_length = 1000]
    jail: Option<String>,
    #[name = "Kick: {server} {reason}"]
    #[paragraph]
    #[max_length = 1000]
    kick: Option<String>,
    #[name = "Ban: {server} {reason}"]
    #[paragraph]
    #[max_length = 1000]
    ban: Option<String>,
}

/// Edit the messages members are sent when they're punished
#[poise::command(slash_command, guild_only, check = "admin")]
async fn messages(ctx: ApplicationContext<'_>) -> Result<(), Error> {
    let db = &ctx.data().db;
    let settings = db.settings().await?;
    let current = |action: Action| action.dm_template(&settings).map(str::to_owned);
    let defaults = Messages {
        warn: current(Action::Warn),
        timeout: current(Action::Timeout),
        jail: current(Action::Jail),
        kick: current(Action::Kick),
        ban: current(Action::Ban),
    };
    let timeout = Some(Duration::from_secs(30 * 60));
    let Some(new) = poise::execute_modal(ctx, Some(defaults), timeout).await? else {
        return Ok(());
    };
    for (action, text) in [
        (Action::Warn, new.warn),
        (Action::Timeout, new.timeout),
        (Action::Jail, new.jail),
        (Action::Kick, new.kick),
        (Action::Ban, new.ban),
    ] {
        if let Some(key) = action.dm_key() {
            db.set(key, text.unwrap_or_default().trim()).await?;
        }
    }
    ctx.send(
        poise::CreateReply::default()
            .content("DM messages saved.")
            .ephemeral(true),
    )
    .await?;
    Ok(())
}
