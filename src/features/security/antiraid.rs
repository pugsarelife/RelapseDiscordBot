//! Stops waves of fake accounts.

use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use poise::serenity_prelude as serenity;
use serenity::futures::{StreamExt, TryStreamExt};
use serenity::{ChannelId, CreateActionRow, UserId};
use tracing::warn;

use super::panel;
use super::rules::{Group, LENGTH, LIMIT, Module, Rule, WINDOW};
use crate::confirm::confirm;
use crate::features::moderation::{Sentence, is_not_found, lock_all, punish, unlock_all};
use crate::modlog::{self, GREEN, RED};
use crate::notice::notice;
use crate::ranks::{Rank, admin};
use crate::settings::{Settings, join_ids};
use crate::{Context, Data, Error, duration};

/// The setting with people who can join once without being checked.
pub const INVITED: &str = "antiraid_invited";
/// The setting that says since when there's a raid, and whether the server was locked for it.
const RAID: &str = "raid";
/// How many members can be removed with one command.
const MOST: usize = 1000;

/// Who joined lately.
#[derive(Default)]
pub struct Joins {
    recent: Mutex<VecDeque<(Instant, UserId)>>,
    /// Held while a raid starts or ends.
    raid: tokio::sync::Mutex<()>,
}

impl Joins {
    /// Remembers a join. Returns everyone who joined in this window.
    fn add(&self, user: UserId, window: Duration) -> Vec<UserId> {
        let mut recent = self.recent.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        recent.retain(|(time, id)| now - *time < window && *id != user);
        recent.push_back((now, user));
        recent.iter().map(|(_, user)| *user).collect()
    }
}

pub struct Raid {
    pub since: i64,
    is_locked: bool,
}

pub fn raid(settings: &Settings) -> Option<Raid> {
    let mut words = settings.text(RAID)?.split_whitespace();
    Some(Raid {
        since: words.next()?.parse().ok()?,
        is_locked: words.next().is_some(),
    })
}

/// Checks someone who joined. Returns whether they were punished.
pub async fn on_join(
    ctx: &serenity::Context,
    data: &Data,
    member: &serenity::Member,
) -> Result<bool, Error> {
    let user = &member.user;
    let settings = data.db.settings().await?;
    if settings.users(INVITED).contains(&user.id) {
        let _guard = data.security.saving.lock().await;
        let mut invited = data.db.settings().await?.users(INVITED);
        invited.retain(|id| *id != user.id);
        data.db.set(INVITED, &join_ids(&invited)).await?;
        return Ok(false);
    }

    let rule = Rule::load(&settings, Module::MassJoins);
    if raid(&settings).is_some() {
        if rule.on && rule.is_on("during") {
            return sentence(ctx, data, &rule, user, "joined during a raid", true).await;
        }
    } else if rule.on {
        let window = Duration::from_secs(rule.secs(WINDOW).unwrap_or(10));
        let recent = data.security.antiraid.add(user.id, window);
        if recent.len() >= rule.limit() {
            return start(ctx, data, &rule, &recent, user).await;
        }
    }

    let rule = Rule::load(&settings, Module::NewAccounts);
    let age = duration::now() - user.created_at().unix_timestamp();
    let days = rule.number(LIMIT);
    if rule.on && age < days as i64 * 24 * 60 * 60 {
        let why = format!("their account is younger than {days} day(s)");
        return sentence(ctx, data, &rule, user, &why, false).await;
    }
    let rule = Rule::load(&settings, Module::Avatars);
    if rule.on && user.avatar.is_none() {
        return sentence(
            ctx,
            data,
            &rule,
            user,
            "they have no profile picture",
            false,
        )
        .await;
    }
    Ok(false)
}

/// `silent` is for raids, because Discord punishes bots that message many people.
async fn sentence(
    ctx: &serenity::Context,
    data: &Data,
    rule: &Rule,
    user: &serenity::User,
    why: &str,
    silent: bool,
) -> Result<bool, Error> {
    let sentence = rule.sentence();
    let reason = format!("Antiraid: {why}");
    let length = rule.secs(LENGTH);
    let result = punish(ctx, data, user, sentence, length, &reason, silent).await;
    // Another check may have removed them a moment earlier.
    let is_gone = |err: &Error| err.downcast_ref().is_some_and(is_not_found);
    match result {
        Err(err) if !is_gone(&err) => return Err(err),
        _ => {}
    }
    Ok(sentence != Sentence::Nothing)
}

/// Puts the server in raid mode and punishes everyone who was part of it.
async fn start(
    ctx: &serenity::Context,
    data: &Data,
    rule: &Rule,
    recent: &[UserId],
    last: &serenity::User,
) -> Result<bool, Error> {
    let guard = data.security.antiraid.raid.lock().await;
    let why = "part of a raid";
    if raid(&data.db.settings().await?).is_some() {
        // Someone who joined at the same moment was faster, and may have missed this one.
        drop(guard);
        return sentence(ctx, data, rule, last, why, true).await;
    }
    // A lockdown that staff started must not end with the raid.
    let lock = rule.is_on("lock") && data.db.bulk_locks().await?.is_empty();
    let saved = format!("{}{}", duration::now(), if lock { " locked" } else { "" });
    data.db.set(RAID, &saved).await?;
    let text = format!(
        "{} accounts joined within {}. The server is in raid mode until you end it here or in `/antiraid config`.\nEveryone who joined: {}",
        recent.len(),
        duration::format(rule.secs(WINDOW).unwrap_or(10)),
        rule.sentence().title().to_lowercase(),
    );
    let buttons = vec![CreateActionRow::Buttons(vec![panel::calm_button()])];
    // Locking takes a while in a big server, and nobody should wait for it.
    let lock_server = async {
        if lock && let Err(err) = lock_all(ctx, data).await {
            warn!(?err, "failed to lock the server during a raid");
        }
        drop(guard);
    };
    let punish_everyone = async {
        super::alert(ctx, data, "Raid detected", &text, buttons).await;
        for user in recent {
            let result = match user.to_user(ctx).await {
                Ok(user) => sentence(ctx, data, rule, &user, why, true).await,
                Err(err) => Err(err.into()),
            };
            if let Err(err) = result {
                warn!(?err, %user, "failed to punish a raider");
            }
        }
    };
    tokio::join!(punish_everyone, lock_server);
    Ok(rule.sentence() != Sentence::Nothing)
}

/// Ends raid mode. Returns what to tell the staff member.
pub async fn end(ctx: &serenity::Context, data: &Data, staff: UserId) -> Result<String, Error> {
    let _guard = data.security.antiraid.raid.lock().await;
    let Some(raid) = raid(&data.db.settings().await?) else {
        return Err(notice("The server isn't in raid mode."));
    };
    data.db.set(RAID, "").await?;
    let mut text = "Raid mode ended.".to_owned();
    if raid.is_locked {
        let (unlocked, failed) = unlock_all(ctx, data).await?;
        text.push_str(&format!(" Unlocked {unlocked} channel(s)."));
        if failed > 0 {
            text.push_str(&format!(
                " {failed} failed. Run `/lockdown end` to retry them."
            ));
        }
    }
    modlog::post(ctx, data, modlog::entry(staff, "Raid mode ended", GREEN)).await;
    Ok(text)
}

/// Punishes someone who wrote in a bait channel. Returns whether they did.
pub async fn on_message(
    ctx: &serenity::Context,
    data: &Data,
    settings: &Settings,
    channels: &[ChannelId],
    message: &serenity::Message,
) -> Result<bool, Error> {
    let rule = Rule::load(settings, Module::Honeypot);
    let bait = rule.channels();
    if !rule.on || !channels.iter().any(|id| bait.contains(id)) {
        return Ok(false);
    }
    if let Err(err) = message.channel_id.delete_message(ctx, message.id).await {
        warn!(?err, "failed to delete a message in a honeypot");
    }
    sentence(
        ctx,
        data,
        &rule,
        &message.author,
        "wrote in a honeypot channel",
        false,
    )
    .await
}

/// Protect the server from raids
#[poise::command(
    slash_command,
    guild_only,
    subcommands("config", "whitelist", "sweep"),
    subcommand_required,
    default_member_permissions = "ADMINISTRATOR"
)]
pub async fn antiraid(_: Context<'_>) -> Result<(), Error> {
    Ok(())
}

/// See and change what the antiraid does, or end a raid
#[poise::command(slash_command, guild_only, ephemeral)]
async fn config(ctx: Context<'_>) -> Result<(), Error> {
    panel::open(ctx, Group::Raid, None).await
}

/// Let someone join once without being checked
#[poise::command(
    slash_command,
    guild_only,
    subcommands("add", "remove"),
    subcommand_required
)]
async fn whitelist(_: Context<'_>) -> Result<(), Error> {
    Ok(())
}

const CAN_JOIN: &str = "can join once without being checked";

/// Let someone in, such as a friend with a new account
#[poise::command(slash_command, guild_only, ephemeral, check = "admin")]
async fn add(
    ctx: Context<'_>,
    #[description = "Who to let in (paste their user ID)"] user: serenity::User,
) -> Result<(), Error> {
    super::antinuke::list(ctx, INVITED, &user, true, CAN_JOIN).await
}

/// Check someone like anyone else again
#[poise::command(slash_command, guild_only, ephemeral, check = "admin")]
async fn remove(
    ctx: Context<'_>,
    #[description = "Who to check again (paste their user ID)"] user: serenity::User,
) -> Result<(), Error> {
    super::antinuke::list(ctx, INVITED, &user, false, CAN_JOIN).await
}

#[derive(Clone, Copy, Debug, PartialEq, poise::ChoiceParameter)]
enum Removal {
    Kick,
    Ban,
}

/// Remove everyone who joined recently. Staff and bots stay
#[poise::command(slash_command, guild_only, ephemeral, rename = "raid", check = "admin")]
async fn sweep(
    ctx: Context<'_>,
    #[description = "How long ago they joined at most, such as 10m or 2h"] within: String,
    #[description = "What to do with them"] action: Removal,
    #[description = "Only this many of the newest members"]
    #[min = 1]
    #[max = 1000]
    count: Option<usize>,
    #[description = "Why"]
    #[max_length = 400]
    reason: Option<String>,
) -> Result<(), Error> {
    let secs = duration::parse(&within)
        .filter(|secs| *secs <= 7 * 24 * 60 * 60)
        .ok_or_else(|| notice("Use a time like `10m` or `2h`, up to 7 days."))?;
    ctx.defer_ephemeral().await?;
    let (discord, data) = (ctx.serenity_context(), ctx.data());
    let settings = data.db.settings().await?;
    let since = duration::now() - secs as i64;
    let everyone = data.guild_id.members_iter(discord).boxed();
    let mut found: Vec<_> = everyone
        .try_filter(|member| {
            let joined = member.joined_at.map_or(0, |time| time.unix_timestamp());
            std::future::ready(joined >= since && !member.user.bot)
        })
        .try_collect()
        .await?;
    {
        let guild = ctx
            .guild()
            .ok_or_else(|| notice("I'm still starting up. Try again in a moment."))?;
        found.retain(|member| {
            crate::ranks::rank(&guild, &settings, member.user.id, &member.roles) == Rank::Member
        });
    }
    found.sort_by_key(|member| std::cmp::Reverse(member.joined_at));
    found.truncate(count.unwrap_or(MOST).min(MOST));
    if found.is_empty() {
        return Err(notice(
            "Nobody joined in that time, apart from staff and bots.",
        ));
    }

    let verb = match action {
        Removal::Kick => "Kick",
        Removal::Ban => "Ban",
    };
    let names: Vec<_> = found
        .iter()
        .take(20)
        .map(|m| format!("<@{}>", m.user.id))
        .collect();
    let more = match found.len() {
        all @ 21.. => format!(" and {} more", all - 20),
        _ => String::new(),
    };
    let question = format!(
        "{verb} **{}** member(s) who joined in the last {}?\n{}{more}",
        found.len(),
        duration::format(secs),
        names.join(" ")
    );
    let button = format!("{verb} them");
    if !confirm(ctx, &question, &button).await? {
        return Ok(());
    }
    let reason = reason.as_deref().unwrap_or("Joined during a raid");
    let audit = format!("{}: {reason}", ctx.author().name);
    let (mut done, mut failed) = (0, 0);
    for member in &found {
        let id = member.user.id;
        let result = match action {
            Removal::Kick => data.guild_id.kick_with_reason(ctx, id, &audit).await,
            Removal::Ban => data.guild_id.ban_with_reason(ctx, id, 1, &audit).await,
        };
        if let Err(err) = result {
            warn!(?err, user = %id, "failed to remove a raider");
            failed += 1;
            continue;
        }
        done += 1;
        data.db
            .add_case(id, ctx.author().id, verb, reason, None)
            .await?;
    }
    let embed = modlog::entry(ctx.author().id, "Raid cleaned up", RED)
        .field("Action", verb, true)
        .field("Members", done.to_string(), true)
        .field("Failed", failed.to_string(), true)
        .field("Reason", reason, false);
    let past = if action == Removal::Kick {
        "Kicked"
    } else {
        "Banned"
    };
    let reply = format!("{past} {done} member(s). {failed} failed.");
    modlog::post_and_reply(ctx, embed, reply).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_are_counted_within_the_window() {
        let joins = Joins::default();
        let window = Duration::from_millis(100);
        let add = |user: u64| joins.add(UserId::new(user), window).len();
        assert_eq!((add(1), add(2), add(2)), (1, 2, 2));
        std::thread::sleep(window);
        assert_eq!(add(3), 1);
    }
}
