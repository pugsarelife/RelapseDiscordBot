use std::time::{Duration, SystemTime, UNIX_EPOCH};

use poise::serenity_prelude as serenity;

use super::action::{
    Action, NO_REASON, audit_reason, authorize, authorize_member, carry_out, is_not_found,
};
use crate::notice::notice;
use crate::ranks::{moderator, senior};
use crate::{Context, Error, duration};

/// Discord's own limit on timeouts.
const MAX_TIMEOUT_SECS: u64 = 28 * 24 * 60 * 60;

/// Warn a member
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
pub async fn warn(
    ctx: Context<'_>,
    #[description = "Who to warn"] member: serenity::User,
    #[description = "Why"]
    #[max_length = 400]
    reason: String,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    authorize_member(ctx, &member, Action::Warn).await?;
    carry_out(ctx, Action::Warn, &member, &reason, None, async { Ok(()) }).await
}

/// Stop a member from talking for a while
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
pub async fn timeout(
    ctx: Context<'_>,
    #[description = "Who to time out"] member: serenity::User,
    #[description = "How long, such as 10m, 2h or 1d12h (28 days at most)"]
    #[rename = "duration"]
    length: String,
    #[description = "Why"]
    #[max_length = 400]
    reason: Option<String>,
) -> Result<(), Error> {
    let secs = duration::parse(&length)
        .filter(|secs| *secs <= MAX_TIMEOUT_SECS)
        .ok_or_else(|| notice("Use a duration like `10m`, `2h` or `1d12h`, up to 28 days."))?;
    ctx.defer_ephemeral().await?;
    authorize_member(ctx, &member, Action::Timeout).await?;

    let reason = reason.as_deref().unwrap_or(NO_REASON);
    let audit = audit_reason(ctx, reason);
    carry_out(ctx, Action::Timeout, &member, reason, Some(secs), async {
        let until = SystemTime::now() + Duration::from_secs(secs);
        let until = until.duration_since(UNIX_EPOCH)?.as_secs() as i64;
        let edit = serenity::EditMember::new()
            .disable_communication_until_datetime(serenity::Timestamp::from_unix_timestamp(until)?)
            .audit_log_reason(&audit);
        ctx.data()
            .guild_id
            .edit_member(ctx, member.id, edit)
            .await?;
        Ok(())
    })
    .await
}

/// End a member's timeout early
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
pub async fn untimeout(
    ctx: Context<'_>,
    #[description = "Whose timeout to end"] member: serenity::User,
    #[description = "Why"]
    #[max_length = 400]
    reason: Option<String>,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let target = authorize_member(ctx, &member, Action::Untimeout).await?;
    if target
        .communication_disabled_until
        .is_none_or(|until| until <= serenity::Timestamp::now())
    {
        return Err(notice("That member isn't timed out."));
    }

    let reason = reason.as_deref().unwrap_or(NO_REASON);
    let audit = audit_reason(ctx, reason);
    carry_out(ctx, Action::Untimeout, &member, reason, None, async {
        let edit = serenity::EditMember::new()
            .enable_communication()
            .audit_log_reason(&audit);
        ctx.data()
            .guild_id
            .edit_member(ctx, member.id, edit)
            .await?;
        Ok(())
    })
    .await
}

/// Remove a member from the server
#[poise::command(slash_command, guild_only, ephemeral, check = "senior")]
pub async fn kick(
    ctx: Context<'_>,
    #[description = "Who to kick"] member: serenity::User,
    #[description = "Why"]
    #[max_length = 400]
    reason: Option<String>,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    authorize_member(ctx, &member, Action::Kick).await?;

    let reason = reason.as_deref().unwrap_or(NO_REASON);
    let audit = audit_reason(ctx, reason);
    carry_out(ctx, Action::Kick, &member, reason, None, async {
        let guild = ctx.data().guild_id;
        guild.kick_with_reason(ctx, member.id, &audit).await?;
        Ok(())
    })
    .await
}

/// Ban a user, even if they aren't in the server
#[poise::command(slash_command, guild_only, ephemeral, check = "senior")]
pub async fn ban(
    ctx: Context<'_>,
    #[description = "Who to ban"] user: serenity::User,
    #[description = "Why"]
    #[max_length = 400]
    reason: Option<String>,
    #[description = "Delete their messages from this many past days (none by default)"]
    #[min = 0]
    #[max = 7]
    delete_days: Option<u8>,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    authorize(ctx, &user, Action::Ban).await?;

    let reason = reason.as_deref().unwrap_or(NO_REASON);
    let audit = audit_reason(ctx, reason);
    carry_out(ctx, Action::Ban, &user, reason, None, async {
        let days = delete_days.unwrap_or(0);
        let guild = ctx.data().guild_id;
        guild.ban_with_reason(ctx, user.id, days, &audit).await?;
        Ok(())
    })
    .await
}

/// Lift a user's ban
#[poise::command(slash_command, guild_only, ephemeral, check = "senior")]
pub async fn unban(
    ctx: Context<'_>,
    #[description = "Who to unban (paste their user ID)"] user: serenity::User,
    #[description = "Why"]
    #[max_length = 400]
    reason: Option<String>,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let reason = reason.as_deref().unwrap_or(NO_REASON);
    let audit = audit_reason(ctx, reason);
    carry_out(ctx, Action::Unban, &user, reason, None, async {
        let guild = ctx.data().guild_id;
        match ctx.http().remove_ban(guild, user.id, Some(&audit)).await {
            Err(err) if is_not_found(&err) => Err(notice("That user isn't banned.")),
            result => Ok(result?),
        }
    })
    .await
}
