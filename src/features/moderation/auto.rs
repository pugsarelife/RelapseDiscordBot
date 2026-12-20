//! Punishments the bot hands out by itself, for the security features.

use poise::serenity_prelude as serenity;
use serenity::Permissions;
use tracing::warn;

use super::action::Action;
use super::bans::{BAN, HARDBAN};
use super::enforce::{Order, fetch_member};
use super::members::{Strip, TIMEOUT, staff_roles};
use super::restrict::{Plan, Restriction, open_cell};
use crate::{Data, Error, duration};

/// Permissions that can wreck a server.
pub const DANGEROUS: Permissions = Permissions::ADMINISTRATOR
    .union(Permissions::BAN_MEMBERS)
    .union(Permissions::KICK_MEMBERS)
    .union(Permissions::MANAGE_GUILD)
    .union(Permissions::MANAGE_CHANNELS)
    .union(Permissions::MANAGE_ROLES)
    .union(Permissions::MANAGE_WEBHOOKS)
    .union(Permissions::MANAGE_GUILD_EXPRESSIONS);

/// Discord doesn't allow longer ones.
const MAX_TIMEOUT_SECS: u64 = 28 * 24 * 60 * 60;
const DEFAULT_TIMEOUT_SECS: u64 = 10 * 60;
/// How many days of messages go with a ban for something that was written.
const CLEAN_DAYS: u8 = 1;

/// What happens to someone, from mildest to harshest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Sentence {
    Nothing,
    Delete,
    Warn,
    Timeout,
    Jail,
    Strip,
    Kick,
    Softban,
    Ban,
    Hardban,
}

impl Sentence {
    const ALL: [Self; 10] = [
        Self::Nothing,
        Self::Delete,
        Self::Warn,
        Self::Timeout,
        Self::Jail,
        Self::Strip,
        Self::Kick,
        Self::Softban,
        Self::Ban,
        Self::Hardban,
    ];

    /// The name it's saved under, which is also what people type.
    pub fn key(self) -> &'static str {
        match self {
            Self::Nothing => "nothing",
            Self::Delete => "delete",
            Self::Warn => "warn",
            Self::Timeout => "timeout",
            Self::Jail => "jail",
            Self::Strip => "strip",
            Self::Kick => "kick",
            Self::Softban => "softban",
            Self::Ban => "ban",
            Self::Hardban => "hardban",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|sentence| sentence.key() == key)
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Nothing => "Nothing else",
            Self::Delete => "Only delete",
            Self::Warn => "Warn",
            Self::Timeout => "Timeout",
            Self::Jail => "Jail",
            Self::Strip => "Remove staff roles",
            Self::Kick => "Kick",
            Self::Softban => "Softban",
            Self::Ban => "Ban",
            Self::Hardban => "Hardban",
        }
    }

    pub fn action(self) -> Option<Action> {
        Some(match self {
            Self::Nothing | Self::Delete => return None,
            Self::Warn => Action::Warn,
            Self::Timeout => Action::Timeout,
            Self::Jail => Action::Jail,
            Self::Strip => Action::StripStaff,
            Self::Kick => Action::Kick,
            Self::Softban => Action::Softban,
            Self::Ban => Action::Ban,
            Self::Hardban => Action::Hardban,
        })
    }

    /// Whether it can end by itself.
    pub fn has_length(self) -> bool {
        matches!(self, Self::Timeout | Self::Jail | Self::Ban)
    }
}

/// Punishes someone without a staff member. It's recorded as a case by the bot.
/// `silent` skips telling them, which is faster during an attack.
pub async fn punish(
    ctx: &serenity::Context,
    data: &Data,
    user: &serenity::User,
    sentence: Sentence,
    secs: Option<u64>,
    reason: &str,
    silent: bool,
) -> Result<(), Error> {
    // A bot's power comes from its own role, which nobody can take from it.
    let sentence = match sentence {
        Sentence::Strip if user.bot => Sentence::Kick,
        sentence => sentence,
    };
    let Some(action) = sentence.action() else {
        return Ok(());
    };
    let secs = match sentence {
        Sentence::Timeout => Some(secs.unwrap_or(DEFAULT_TIMEOUT_SECS).min(MAX_TIMEOUT_SECS)),
        sentence => secs.filter(|_| sentence.has_length()),
    };
    let order = Order {
        action,
        user,
        reason,
        secs,
        silent,
    };
    let guild = data.guild_id;
    let id = user.id;
    match sentence {
        Sentence::Jail | Sentence::Strip => {
            let _guard = data.punishing.lock().await;
            let Some(member) = fetch_member(ctx, data, id).await? else {
                return Ok(());
            };
            if sentence == Sentence::Strip {
                let staff = staff_roles(ctx, data, DANGEROUS).await?;
                let strip = Strip::new(ctx, data, &member, staff).await?;
                return order
                    .carry_out_automatic(ctx, data, strip.apply(ctx, data, reason))
                    .await;
            }
            let plan = Plan::new(ctx, data, Restriction::Jail, &member).await?;
            order
                .carry_out_automatic(ctx, data, plan.start(ctx, data, secs, reason))
                .await?;
            if let Err(err) = open_cell(ctx, data, user).await {
                warn!(?err, "failed to open a jail cell");
            }
            Ok(())
        }
        _ => {
            order
                .carry_out_automatic(ctx, data, async {
                    match sentence {
                        Sentence::Timeout => {
                            let secs = secs.unwrap_or(DEFAULT_TIMEOUT_SECS) as i64;
                            let until = duration::now() + secs;
                            let time = serenity::Timestamp::from_unix_timestamp(until)?;
                            let edit = serenity::EditMember::new()
                                .disable_communication_until_datetime(time)
                                .audit_log_reason(reason);
                            guild.edit_member(ctx, id, edit).await?;
                            data.db.start(id, TIMEOUT, Some(until), "").await?;
                        }
                        Sentence::Kick => guild.kick_with_reason(ctx, id, reason).await?,
                        Sentence::Softban => {
                            guild.ban_with_reason(ctx, id, CLEAN_DAYS, reason).await?;
                            guild.unban(ctx, id).await?;
                        }
                        Sentence::Ban | Sentence::Hardban => {
                            guild.ban_with_reason(ctx, id, CLEAN_DAYS, reason).await?;
                            data.db.end(id, BAN).await?;
                            if sentence == Sentence::Hardban {
                                data.db.start(id, HARDBAN, None, reason).await?;
                            } else if let Some(secs) = secs {
                                let until = duration::now() + secs as i64;
                                data.db.start(id, BAN, Some(until), "").await?;
                            }
                        }
                        _ => {}
                    }
                    Ok(())
                })
                .await
        }
    }
}
