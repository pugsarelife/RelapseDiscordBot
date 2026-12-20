use std::time::Duration;

use poise::serenity_prelude as serenity;
use serenity::futures::StreamExt;
use tracing::warn;

use super::action::{Action, NO_REASON};
use super::enforce::{Order, audit_reason, authorize, is_not_found};
use crate::confirm::confirm;
use crate::modlog::{self, ORANGE, RED};
use crate::notice::notice;
use crate::ranks::{Rank, admin, author_standing, senior};
use crate::{Context, Data, Error, duration};

/// The kind under which a ban that ends by itself is saved.
pub const BAN: &str = "ban";
/// The kind under which a ban that can't be undone outside the bot is saved.
pub const HARDBAN: &str = "hardban";

#[derive(Clone, Copy, Debug, PartialEq, poise::ChoiceParameter)]
pub enum BanType {
    Normal,
    #[name = "Soft: kick and delete their messages"]
    Soft,
    #[name = "Hard: ban again if someone unbans them"]
    Hard,
}

/// Ban a user, even if they aren't in the server
#[poise::command(slash_command, guild_only, ephemeral, check = "senior")]
pub async fn ban(
    ctx: Context<'_>,
    #[description = "Who to ban"] user: serenity::User,
    #[description = "Why"]
    #[max_length = 400]
    reason: Option<String>,
    #[description = "How long, such as 7d (permanent by default)"]
    #[rename = "duration"]
    length: Option<String>,
    #[description = "Kind of ban (normal by default)"]
    #[rename = "type"]
    kind: Option<BanType>,
    #[description = "Delete their messages from this many past days"]
    #[min = 0]
    #[max = 7]
    delete_days: Option<u8>,
    #[description = "Don't message them about it"] silent: Option<bool>,
) -> Result<(), Error> {
    let secs = duration::parse_option(length.as_deref())?;
    let kind = kind.unwrap_or(BanType::Normal);
    if secs.is_some() && kind != BanType::Normal {
        return Err(notice("Only normal bans can have a duration."));
    }
    if kind == BanType::Hard && author_standing(ctx).await?.rank < Rank::Admin {
        return Err(notice("Only administrators can hardban."));
    }
    ctx.defer_ephemeral().await?;
    let member = authorize(ctx, &user, true).await?;
    if kind == BanType::Soft && member.is_none() {
        return Err(notice("That user isn't in the server."));
    }
    let data = ctx.data();
    if data.db.active(user.id, HARDBAN).await?.is_some() {
        return Err(notice("That user is already hardbanned."));
    }

    let reason = reason.as_deref().unwrap_or(NO_REASON);
    let audit = audit_reason(ctx, reason);
    let order = Order {
        action: match kind {
            BanType::Normal => Action::Ban,
            BanType::Soft => Action::Softban,
            BanType::Hard => Action::Hardban,
        },
        user: &user,
        reason,
        secs,
        silent: silent.unwrap_or(false),
    };
    order
        .carry_out(ctx, async {
            // Deleting messages is the point of a softban, so it does by default.
            let days = delete_days.unwrap_or(if kind == BanType::Soft { 1 } else { 0 });
            let guild = data.guild_id;
            guild.ban_with_reason(ctx, user.id, days, &audit).await?;
            // This ban replaces any earlier one that was due to end.
            data.db.end(user.id, BAN).await?;
            match kind {
                BanType::Normal => {
                    if let Some(secs) = secs {
                        let ends_at = duration::now() + secs as i64;
                        data.db.start(user.id, BAN, Some(ends_at), "").await?;
                    }
                }
                BanType::Soft => guild.unban(ctx, user.id).await.map_err(|_| {
                    notice("They're banned, but I couldn't lift the ban again. Use `/unban`.")
                })?,
                BanType::Hard => data.db.start(user.id, HARDBAN, None, reason).await?,
            }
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
    let data = ctx.data();
    let hardban = data.db.active(user.id, HARDBAN).await?;
    if hardban.is_some() && author_standing(ctx).await?.rank < Rank::Admin {
        return Err(notice("Only administrators can lift a hardban."));
    }
    let reason = reason.as_deref().unwrap_or(NO_REASON);
    let audit = audit_reason(ctx, reason);
    let order = Order {
        action: Action::Unban,
        user: &user,
        reason,
        secs: None,
        silent: false,
    };
    order
        .carry_out(ctx, async {
            // Cleared first, or the bot would see the unban and ban them again.
            data.db.end(user.id, HARDBAN).await?;
            let result = ctx
                .http()
                .remove_ban(data.guild_id, user.id, Some(&audit))
                .await;
            match result {
                Err(err) if is_not_found(&err) => Err(notice("That user isn't banned.")),
                Err(err) => {
                    if let Some(hardban) = hardban {
                        data.db.start(user.id, HARDBAN, None, &hardban.data).await?;
                    }
                    Err(err.into())
                }
                Ok(()) => data.db.end(user.id, BAN).await,
            }
        })
        .await
}

/// Lift every ban except hardbans
#[poise::command(slash_command, guild_only, ephemeral, check = "admin")]
pub async fn unbanall(ctx: Context<'_>) -> Result<(), Error> {
    let question = "Unban **everyone** who is banned, except hardbans? The ban list can't be brought back afterwards.";
    if !confirm(ctx, question, "Unban everyone").await? {
        return Ok(());
    }
    let data = ctx.data();
    let stop = serenity::CreateButton::new("stop")
        .label("Stop")
        .style(serenity::ButtonStyle::Danger);
    let progress = ctx
        .send(
            poise::CreateReply::default()
                .content("Unbanning everyone. This can take a while.")
                .components(vec![serenity::CreateActionRow::Buttons(vec![stop])]),
        )
        .await?;
    let message = progress.message().await?.id;
    // A stream listens right away, so a press isn't missed while the first bans load.
    let mut stop = serenity::ComponentInteractionCollector::new(ctx)
        .message_id(message)
        .timeout(Duration::from_secs(60 * 60))
        .stream();

    let (mut count, mut failed, mut after) = (0, 0, None);
    'pages: loop {
        let page = data
            .guild_id
            .bans(ctx, after.map(serenity::UserPagination::After), None)
            .await?;
        let Some(last) = page.last() else { break };
        after = Some(last.user.id);
        for ban in &page {
            let user = ban.user.id;
            if data.db.active(user, HARDBAN).await?.is_some() {
                continue;
            }
            tokio::select! {
                biased;
                Some(press) = stop.next() => {
                    press.defer(ctx).await?;
                    break 'pages;
                }
                result = data.guild_id.unban(ctx, user) => match result {
                    Ok(()) => {
                        data.db.end(user, BAN).await?;
                        count += 1;
                    }
                    Err(err) => {
                        warn!(?err, %user, "failed to unban a user");
                        failed += 1;
                    }
                },
            }
        }
    }

    let embed = modlog::entry(ctx.author().id, "Mass unban", ORANGE)
        .field("Unbanned", count.to_string(), true)
        .field("Failed", failed.to_string(), true);
    let logged = modlog::post(ctx.serenity_context(), data, embed).await;
    let mut reply = format!("Unbanned {count} user(s). {failed} failed.");
    if !logged {
        reply.push_str(modlog::FAILED);
    }
    let done = poise::CreateReply::default()
        .content(reply)
        .components(vec![]);
    progress.edit(ctx, done).await?;
    Ok(())
}

/// Repeats a hardban that was lifted outside the bot.
pub async fn on_unban(
    ctx: &serenity::Context,
    data: &Data,
    user: &serenity::User,
) -> Result<(), Error> {
    let Some(hardban) = data.db.active(user.id, HARDBAN).await? else {
        // Someone lifted the ban by hand, so there's nothing left to end.
        return data.db.end(user.id, BAN).await;
    };
    let reason = format!("Hardban: {}", hardban.data);
    data.guild_id
        .ban_with_reason(ctx, user.id, 0, &reason)
        .await?;
    let bot = ctx.cache.current_user().id;
    let embed = modlog::entry(bot, "Hardban enforced", RED)
        .field("Member", format!("<@{}>\n{}", user.id, user.name), true)
        .field("Why", "They were unbanned outside the bot.", false);
    modlog::post(ctx, data, embed).await;
    Ok(())
}
