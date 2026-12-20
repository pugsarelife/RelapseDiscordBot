use std::time::Duration;

use poise::serenity_prelude as serenity;
use serenity::futures::StreamExt;
use serenity::{
    ComponentInteractionDataKind as Kind, CreateActionRow, CreateButton, CreateSelectMenu,
    CreateSelectMenuKind as Menu,
};

use super::moderation::{Action, Placeholders, Restriction, Target, prepare};
use crate::modlog::BLUE;
use crate::notice::{Notice, notice};
use crate::ranks::admin;
use crate::settings::{
    JAIL_CELLS, JAIL_CHANNEL, LOCKDOWN_ROLE, MOD_LOG, MODERATORS, SENIORS, Settings, join_ids,
};
use crate::{ApplicationContext, Context, Error};

/// Discord stops accepting edits to the panel 15 minutes after the command ran.
const PANEL_LIFETIME: Duration = Duration::from_secs(14 * 60);

/// Configure the bot
#[poise::command(
    slash_command,
    guild_only,
    subcommands("server", "messages", "preview"),
    subcommand_required,
    default_member_permissions = "ADMINISTRATOR"
)]
pub async fn setup(_: Context<'_>) -> Result<(), Error> {
    Ok(())
}

/// Choose the mod log, staff roles and jail
#[poise::command(slash_command, guild_only, ephemeral, check = "admin")]
async fn server(ctx: Context<'_>) -> Result<(), Error> {
    let (embed, rows) = panel(&ctx.data().db.settings().await?);
    let reply = ctx
        .send(poise::CreateReply::default().embed(embed).components(rows))
        .await?;
    let message = reply.message().await?.id;

    // A stream keeps the presses that arrive while an earlier one is being saved.
    let mut presses = serenity::ComponentInteractionCollector::new(ctx)
        .message_id(message)
        .author_id(ctx.author().id)
        .timeout(PANEL_LIFETIME)
        .stream();
    while let Some(press) = presses.next().await {
        if press.defer(ctx).await.is_err() {
            // It waited too long, so Discord already told the admin that it failed.
            continue;
        }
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
            data.db.set(key, &join_ids(&roles)).await?;
            Ok(None)
        }
        Kind::Button => {
            if key == JAIL_CELLS {
                let on = data.db.settings().await?.is_on(JAIL_CELLS);
                data.db.set(key, if on { "off" } else { "on" }).await?;
            }
            Ok(Some(match prepare(ctx.serenity_context(), data).await? {
                0 => "Jail and mutes are ready.".into(),
                n => format!(
                    "Jail and mutes are set up, but I couldn't change the permissions of {n} channel(s). Give me access to them and press the button again."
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
            "Moderators: warn, time out, mute, jail, purge, lock",
            mentions(MODERATORS),
            false,
        )
        .field(
            "Senior staff: also kick, ban, lock down, delete cases",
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
    let is_ready = settings.role(Restriction::Jail.role_key()).is_some()
        && settings.role(Restriction::Mute.role_key()).is_some();
    let prepare_label = if is_ready {
        "Repair jail and mutes"
    } else {
        "Set up jail and mutes"
    };
    let cells_label = if settings.is_on(JAIL_CELLS) {
        "Private jail cells: on"
    } else {
        "Private jail cells: off"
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
            CreateButton::new("prepare")
                .label(prepare_label)
                .style(serenity::ButtonStyle::Secondary),
            CreateButton::new(JAIL_CELLS)
                .label(cells_label)
                .style(serenity::ButtonStyle::Secondary),
        ]),
    ];
    (embed, rows)
}

#[derive(Debug, poise::Modal)]
#[name = "Messages (leave empty to send none)"]
struct Messages {
    #[name = "Direct message"]
    #[placeholder = "{user} {server} {reason} {duration} {moderator}"]
    #[paragraph]
    #[max_length = 1000]
    dm: Option<String>,
    #[name = "Message in the channel"]
    #[placeholder = "{user} {server} {reason} {duration} {moderator}"]
    #[paragraph]
    #[max_length = 1000]
    channel: Option<String>,
}

/// Edit what is sent when a member is punished
#[poise::command(slash_command, guild_only, check = "admin")]
async fn messages(
    ctx: ApplicationContext<'_>,
    #[description = "Which punishment"] punishment: Action,
) -> Result<(), Error> {
    if punishment == Action::Note {
        return Err(notice("Notes are never sent to anyone."));
    }
    let db = &ctx.data().db;
    let settings = db.settings().await?;
    let current = |target| punishment.template(target, &settings).map(str::to_owned);
    let defaults = Messages {
        dm: current(Target::Dm),
        channel: current(Target::Channel),
    };
    let timeout = Some(Duration::from_secs(30 * 60));
    let Some(new) = poise::execute_modal(ctx, Some(defaults), timeout).await? else {
        return Ok(());
    };
    for (target, text) in [(Target::Dm, new.dm), (Target::Channel, new.channel)] {
        let key = punishment.message_key(target);
        db.set(&key, text.unwrap_or_default().trim()).await?;
    }
    let saved = format!("Messages for {} saved.", punishment.title().to_lowercase());
    let reply = poise::CreateReply::default().content(saved).ephemeral(true);
    ctx.send(reply).await?;
    Ok(())
}

/// See what is sent when a member is punished
#[poise::command(slash_command, guild_only, ephemeral, check = "admin")]
async fn preview(
    ctx: Context<'_>,
    #[description = "Which punishment"] punishment: Action,
) -> Result<(), Error> {
    let settings = ctx.data().db.settings().await?;
    let you = format!("<@{}>", ctx.author().id);
    let server = ctx
        .guild()
        .map_or(String::new(), |guild| guild.name.clone());
    let example = Placeholders {
        user: &you,
        moderator: &you,
        server: &server,
        reason: "Example reason",
        secs: Some(60 * 60),
    };
    let mut embed = serenity::CreateEmbed::new()
        .title(format!("{} messages", punishment.title()))
        .color(BLUE);
    for (name, target) in [
        ("Direct message", Target::Dm),
        ("Message in the channel", Target::Channel),
    ] {
        let text = match punishment.template(target, &settings) {
            // An embed field holds at most 1024 characters.
            Some(text) => example.fill(text).chars().take(1024).collect(),
            None => "Nothing is sent".to_owned(),
        };
        embed = embed.field(name, text, false);
    }
    ctx.send(poise::CreateReply::default().embed(embed)).await?;
    Ok(())
}
