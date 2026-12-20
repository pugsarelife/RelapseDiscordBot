use std::time::Duration;

use poise::serenity_prelude as serenity;
use tracing::error;

use super::action::Action;
use super::bans::BAN;
use super::enforce::{Order, is_not_found};
use super::restrict::{Restriction, release};
use crate::db::Punishment;
use crate::{Data, Error, duration, wait_for_server};

const CHECK_EVERY: Duration = Duration::from_secs(15);
/// How long to wait before trying again when a punishment couldn't be ended.
const RETRY_AFTER_SECS: i64 = 10 * 60;
const REASON: &str = "Time expired";

/// Ends timed punishments when they're due. End times are saved, so any that pass
/// while the bot is offline are handled when it's back.
pub async fn run(ctx: serenity::Context, data: Data) {
    let mut timer = tokio::time::interval(CHECK_EVERY);
    loop {
        timer.tick().await;
        wait_for_server(&ctx, &data).await;
        let due = match data.db.due(duration::now()).await {
            Ok(due) => due,
            Err(err) => {
                error!(?err, "failed to look up expired punishments");
                continue;
            }
        };
        for punishment in due {
            if let Err(err) = end(&ctx, &data, &punishment).await {
                error!(?err, ?punishment, "failed to end a punishment");
                let retry = duration::now() + RETRY_AFTER_SECS;
                if let Err(err) = data.db.postpone(&punishment, retry).await {
                    error!(?err, "failed to postpone a punishment");
                }
            }
        }
    }
}

async fn end(ctx: &serenity::Context, data: &Data, expired: &Punishment) -> Result<(), Error> {
    let _guard = data.punishing.lock().await;
    let id = expired.user();
    // It may have been lifted or extended while waiting for the lock.
    let current = data.db.active(id, &expired.kind).await?;
    if current.is_none_or(|current| current.ends_at != expired.ends_at) {
        return Ok(());
    }

    let action = if let Some(restriction) = Restriction::from_kind(&expired.kind) {
        release(ctx, data, id, restriction, REASON).await?;
        restriction.end()
    } else if expired.kind == BAN {
        match ctx.http.remove_ban(data.guild_id, id, Some(REASON)).await {
            Err(err) if !is_not_found(&err) => return Err(err.into()),
            _ => data.db.end(id, BAN).await?,
        }
        Action::Unban
    } else {
        // Discord ends timeouts by itself.
        return data.db.end(id, &expired.kind).await;
    };

    let user = id.to_user(ctx).await?;
    let order = Order {
        action,
        user: &user,
        reason: REASON,
        secs: None,
        silent: false,
    };
    order.record_automatic(ctx, data).await;
    Ok(())
}
