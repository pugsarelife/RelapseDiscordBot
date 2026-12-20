//! Stops staff and bots who use their permissions to wreck the server. Discord reports
//! everything they do through the audit log.

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use poise::serenity_prelude as serenity;
use serenity::{
    AuditLogEntry, Change, ChannelAction, EmojiAction, MemberAction, Permissions, RoleAction,
    UserId, WebhookAction, audit_log::Action as Entry,
};

use super::panel;
use super::rules::{Group, Module, Rule, WINDOW};
use crate::features::moderation::{Action, Sentence, is_not_found, punish};
use crate::notice::notice;
use crate::settings::{Settings, join_ids};
use crate::{Context, Data, Error, duration};

/// The setting with the people who may change the antinuke.
pub const ADMINS: &str = "antinuke_admins";
/// The setting with the people and bots it ignores.
pub const TRUSTED: &str = "antinuke_trusted";

/// What people did lately.
#[derive(Default)]
pub struct Strikes(Mutex<HashMap<(Module, UserId), Recent>>);

#[derive(Default)]
struct Recent {
    times: VecDeque<Instant>,
    /// When they were last punished for it.
    caught: Option<Instant>,
}

impl Strikes {
    /// Counts something, and returns whether it's one too many. Someone who was just caught
    /// isn't caught again for what they did at the same time.
    fn add(
        &self,
        module: Module,
        user: UserId,
        count: usize,
        limit: usize,
        window: Duration,
    ) -> bool {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let recent = all.entry((module, user)).or_default();
        let now = Instant::now();
        recent
            .times
            .extend(std::iter::repeat_n(now, count.min(limit)));
        recent.times.retain(|time| now - *time < window);
        let is_caught = recent.caught.is_some_and(|time| now - time < window);
        let is_over = recent.times.len() >= limit && !is_caught;
        if is_over {
            recent.times.clear();
            recent.caught = Some(now);
        }
        is_over
    }
}

/// Whether the antinuke leaves someone alone.
fn is_trusted(ctx: &serenity::Context, data: &Data, settings: &Settings, user: UserId) -> bool {
    let guild = ctx.cache.guild(data.guild_id);
    // Until the server is known, anyone could be the owner.
    let is_owner = guild.is_none_or(|guild| guild.owner_id == user);
    is_owner || user == ctx.cache.current_user().id || is_listed(settings, TRUSTED, user)
}

pub fn is_listed(settings: &Settings, key: &str, user: UserId) -> bool {
    settings.users(key).contains(&user)
}

pub async fn on_entry(
    ctx: &serenity::Context,
    data: &Data,
    entry: &AuditLogEntry,
) -> Result<(), Error> {
    let changes = entry.changes.as_deref().unwrap_or_default();
    let module = match entry.action {
        Entry::Member(MemberAction::BanAdd) => Module::Bans,
        Entry::Member(MemberAction::Kick | MemberAction::Prune) => Module::Kicks,
        Entry::Member(MemberAction::BotAdd) => Module::Bots,
        Entry::Role(RoleAction::Delete) => Module::Roles,
        Entry::Role(RoleAction::Create | RoleAction::Update) => Module::Permissions,
        Entry::Channel(ChannelAction::Create | ChannelAction::Delete) => Module::Channels,
        Entry::Emoji(EmojiAction::Delete) => Module::Emojis,
        Entry::Webhook(WebhookAction::Create) => Module::Webhooks,
        Entry::GuildUpdate
            if changes
                .iter()
                .any(|change| matches!(change, Change::VanityUrlCode { .. })) =>
        {
            Module::Vanity
        }
        _ => return Ok(()),
    };
    let settings = data.db.settings().await?;
    let rule = Rule::load(&settings, module);
    let who = entry.user_id;
    if !rule.on {
        return Ok(());
    }
    let target = entry.target_id.map(|id| id.get());
    match module {
        Module::Bots => {
            let Some(bot) = target.map(UserId::new) else {
                return Ok(());
            };
            if is_listed(&settings, TRUSTED, bot) || is_trusted(ctx, data, &settings, who) {
                return Ok(());
            }
            let what = format!("They added <@{bot}>, a bot that isn't on the whitelist.");
            caught(ctx, data, &rule, who, &what).await
        }
        _ if is_trusted(ctx, data, &settings, who) => Ok(()),
        Module::Vanity => {
            let what = "They changed the server's custom invite link. I can't change it back.";
            caught(ctx, data, &rule, who, what).await
        }
        Module::Permissions => {
            let change = changes.iter().find_map(|change| match change {
                Change::Permissions { old, new } => {
                    Some((old.unwrap_or_default(), new.unwrap_or_default()))
                }
                _ => None,
            });
            let Some(((old, new), role)) = change.zip(target) else {
                return Ok(());
            };
            let changed = (old ^ new) & rule.watched();
            if changed.is_empty() {
                return Ok(());
            }
            let fixed = serenity::EditRole::new()
                .permissions(new ^ changed)
                .audit_log_reason("Antinuke: a watched permission was changed");
            let undone = data.guild_id.edit_role(ctx, role, fixed).await;
            let what = format!(
                "They changed watched permissions of <@&{role}>: {}. {}",
                names(changed),
                match undone {
                    Ok(_) => "I changed them back.",
                    Err(_) => "I couldn't change them back, so check that role.",
                }
            );
            caught(ctx, data, &rule, who, &what).await
        }
        _ => {
            let options = entry.options.as_ref();
            let pruned = options.and_then(|options| options.members_removed);
            strike(ctx, data, &rule, who, pruned.unwrap_or(1) as usize).await
        }
    }
}

fn names(permissions: Permissions) -> String {
    permissions.get_permission_names().join(", ")
}

/// Counts kicks and bans that staff do with the bot's commands.
pub async fn on_command(
    ctx: &serenity::Context,
    data: &Data,
    staff: UserId,
    action: Action,
) -> Result<(), Error> {
    let module = match action {
        Action::Ban | Action::Softban | Action::Hardban => Module::Bans,
        Action::Kick => Module::Kicks,
        _ => return Ok(()),
    };
    let settings = data.db.settings().await?;
    let rule = Rule::load(&settings, module);
    if !rule.on || !rule.is_on("commands") || is_trusted(ctx, data, &settings, staff) {
        return Ok(());
    }
    strike(ctx, data, &rule, staff, 1).await
}

async fn strike(
    ctx: &serenity::Context,
    data: &Data,
    rule: &Rule,
    who: UserId,
    count: usize,
) -> Result<(), Error> {
    let (limit, secs) = (rule.limit(), rule.secs(WINDOW).unwrap_or(10));
    let window = Duration::from_secs(secs);
    let strikes = &data.security.antinuke;
    if !strikes.add(rule.spec.module, who, count, limit, window) {
        return Ok(());
    }
    let what = format!(
        "{}: they reached the limit of {limit} within {}.",
        rule.spec.name,
        duration::format(secs)
    );
    caught(ctx, data, rule, who, &what).await
}

/// Punishes someone and raises the alarm.
async fn caught(
    ctx: &serenity::Context,
    data: &Data,
    rule: &Rule,
    who: UserId,
    what: &str,
) -> Result<(), Error> {
    let sentence = rule.sentence();
    let reason = format!("Antinuke: {}", rule.spec.name);
    let result = match who.to_user(ctx).await {
        // Telling them would take time they can use.
        Ok(user) => punish(ctx, data, &user, sentence, None, &reason, true).await,
        Err(err) => Err(err.into()),
    };
    let outcome = match result {
        Ok(()) if sentence == Sentence::Nothing => "They weren't punished.".to_owned(),
        Ok(()) => format!("Punishment: {}.", sentence.title().to_lowercase()),
        Err(err) => {
            let why = crate::describe(&err, "antinuke");
            format!("**I couldn't punish them, so you have to act.** {why}")
        }
    };
    let text = format!("<@{who}> ({who})\n{what}\n{outcome}");
    super::alert(ctx, data, "Antinuke", &text, Vec::new()).await;
    Ok(())
}

/// Kicks bots that weren't approved first.
pub async fn on_bot_join(
    ctx: &serenity::Context,
    data: &Data,
    bot: &serenity::Member,
) -> Result<(), Error> {
    let settings = data.db.settings().await?;
    let rule = Rule::load(&settings, Module::Bots);
    let id = bot.user.id;
    if !rule.on || is_listed(&settings, TRUSTED, id) {
        return Ok(());
    }
    let reason = "Antinuke: this bot isn't on the whitelist";
    let text = match data.guild_id.kick_with_reason(ctx, id, reason).await {
        Err(err) if !is_not_found(&err) => {
            "It isn't on the whitelist, but **I couldn't kick it**. Check it yourself."
        }
        _ => {
            "I kicked it, because it isn't on the whitelist. To let it in, run `/antinuke whitelist add` with its ID and add it again."
        }
    };
    let text = format!("<@{id}> ({id}), a bot, was added.\n{text}");
    super::alert(ctx, data, "Antinuke", &text, Vec::new()).await;
    Ok(())
}

/// Protect the server from its own staff
#[poise::command(
    slash_command,
    guild_only,
    subcommands("config", "admin", "whitelist"),
    subcommand_required,
    default_member_permissions = "ADMINISTRATOR"
)]
pub async fn antinuke(_: Context<'_>) -> Result<(), Error> {
    Ok(())
}

/// See and change what the antinuke does
#[poise::command(slash_command, guild_only, ephemeral)]
async fn config(ctx: Context<'_>) -> Result<(), Error> {
    panel::open(ctx, Group::Nuke, None).await
}

/// Choose who else can change the antinuke
#[poise::command(
    slash_command,
    guild_only,
    subcommands("admin_add", "admin_remove"),
    subcommand_required
)]
async fn admin(_: Context<'_>) -> Result<(), Error> {
    Ok(())
}

async fn owner(ctx: Context<'_>) -> Result<bool, Error> {
    let owner = ctx.guild().map(|guild| guild.owner_id);
    if owner == Some(ctx.author().id) {
        return Ok(true);
    }
    Err(notice("Only the server owner can do this."))
}

/// Let someone change the antinuke
#[poise::command(slash_command, guild_only, ephemeral, rename = "add", check = "owner")]
async fn admin_add(
    ctx: Context<'_>,
    #[description = "Who can turn it off and change all of it"] user: serenity::User,
) -> Result<(), Error> {
    if user.bot {
        return Err(notice("Bots can't change the antinuke."));
    }
    list(ctx, ADMINS, &user, true, "can change the antinuke").await
}

/// Stop someone from changing the antinuke
#[poise::command(
    slash_command,
    guild_only,
    ephemeral,
    rename = "remove",
    check = "owner"
)]
async fn admin_remove(
    ctx: Context<'_>,
    #[description = "Who can't change it anymore"] user: serenity::User,
) -> Result<(), Error> {
    list(ctx, ADMINS, &user, false, "can change the antinuke").await
}

/// Choose who the antinuke ignores
#[poise::command(
    slash_command,
    guild_only,
    subcommands("trust", "distrust"),
    subcommand_required
)]
async fn whitelist(_: Context<'_>) -> Result<(), Error> {
    Ok(())
}

/// Ignore a person or bot, whatever they do
#[poise::command(slash_command, guild_only, ephemeral, rename = "add")]
async fn trust(
    ctx: Context<'_>,
    #[description = "Who to ignore (paste a bot's ID before adding it)"] user: serenity::User,
) -> Result<(), Error> {
    panel::authorize_command(ctx, Group::Nuke).await?;
    list(ctx, TRUSTED, &user, true, "is ignored by the antinuke").await
}

/// Stop ignoring a person or bot
#[poise::command(slash_command, guild_only, ephemeral, rename = "remove")]
async fn distrust(
    ctx: Context<'_>,
    #[description = "Who to watch again"] user: serenity::User,
) -> Result<(), Error> {
    panel::authorize_command(ctx, Group::Nuke).await?;
    list(ctx, TRUSTED, &user, false, "is ignored by the antinuke").await
}

/// Adds someone to a list, or takes them off it, and says who's on it now.
pub async fn list(
    ctx: Context<'_>,
    key: &str,
    user: &serenity::User,
    add: bool,
    meaning: &str,
) -> Result<(), Error> {
    let data = ctx.data();
    let _guard = data.security.saving.lock().await;
    let mut users = data.db.settings().await?.users(key);
    if users.contains(&user.id) == add {
        let not = if add { "already" } else { "not" };
        return Err(notice(format!("<@{}> is {not} on the list.", user.id)));
    }
    users.retain(|id| *id != user.id);
    if add {
        users.push(user.id);
    }
    if users.len() > 50 {
        return Err(notice("The list can have at most 50 people."));
    }
    data.db.set(key, &join_ids(&users)).await?;
    let now = if add { "now" } else { "no longer" };
    let embed = crate::modlog::entry(
        ctx.author().id,
        "Security list changed",
        crate::modlog::BLUE,
    )
    .field("Change", format!("<@{}> {now} {meaning}.", user.id), false);
    let reply = format!(
        "<@{}> {now} {meaning}.\nOn the list: {}",
        user.id,
        mentions(&users)
    );
    crate::modlog::post_and_reply(ctx, embed, reply).await
}

pub fn mentions(users: &[UserId]) -> String {
    if users.is_empty() {
        return "Nobody".to_owned();
    }
    let users: Vec<_> = users.iter().map(|user| format!("<@{user}>")).collect();
    users.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn people_are_caught_once_for_the_same_spree() {
        let strikes = Strikes::default();
        let second = Duration::from_millis(200);
        let add = |user: u64, count| strikes.add(Module::Bans, UserId::new(user), count, 3, second);
        assert!(!add(1, 1) && !add(1, 1) && !add(2, 1));
        assert!(add(1, 1));
        assert!(!add(1, 5));
        assert!(add(2, 100));
        std::thread::sleep(second);
        assert!(!add(1, 2));
        assert!(add(1, 1));
    }
}
