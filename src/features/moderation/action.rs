use poise::serenity_prelude as serenity;
use tracing::{error, warn};

use crate::modlog::{self, GREEN, ORANGE, RED};
use crate::notice::notice;
use crate::ranks::{Standing, author_standing, can_act, height};
use crate::settings::Settings;
use crate::{Context, Error, duration};

pub const NO_REASON: &str = "No reason given";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Warn,
    Timeout,
    Untimeout,
    Jail,
    Unjail,
    Kick,
    Ban,
    Unban,
}

impl Action {
    pub fn name(self) -> &'static str {
        match self {
            Self::Warn => "Warn",
            Self::Timeout => "Timeout",
            Self::Untimeout => "Timeout removed",
            Self::Jail => "Jail",
            Self::Unjail => "Unjail",
            Self::Kick => "Kick",
            Self::Ban => "Ban",
            Self::Unban => "Unban",
        }
    }

    fn past_tense(self) -> &'static str {
        match self {
            Self::Warn => "Warned",
            Self::Timeout => "Timed out",
            Self::Untimeout => "Removed the timeout from",
            Self::Jail => "Jailed",
            Self::Unjail => "Unjailed",
            Self::Kick => "Kicked",
            Self::Ban => "Banned",
            Self::Unban => "Unbanned",
        }
    }

    fn color(self) -> u32 {
        match self {
            Self::Warn | Self::Timeout | Self::Jail => ORANGE,
            Self::Kick | Self::Ban => RED,
            Self::Untimeout | Self::Unjail | Self::Unban => GREEN,
        }
    }

    /// The setting that holds this action's DM. Actions without one send no DM.
    pub fn dm_key(self) -> Option<&'static str> {
        match self {
            Self::Warn => Some("dm_warn"),
            Self::Timeout => Some("dm_timeout"),
            Self::Jail => Some("dm_jail"),
            Self::Kick => Some("dm_kick"),
            Self::Ban => Some("dm_ban"),
            Self::Untimeout | Self::Unjail | Self::Unban => None,
        }
    }

    /// The DM for this action, or `None` if it's turned off.
    pub fn dm_template(self, settings: &Settings) -> Option<&str> {
        let default = match self {
            Self::Warn => "You were warned in **{server}**.\nReason: {reason}",
            Self::Timeout => "You were timed out in **{server}** for {duration}.\nReason: {reason}",
            Self::Jail => "You were jailed in **{server}**.\nReason: {reason}",
            Self::Kick => "You were kicked from **{server}**.\nReason: {reason}",
            Self::Ban => "You were banned from **{server}**.\nReason: {reason}",
            Self::Untimeout | Self::Unjail | Self::Unban => return None,
        };
        let text = settings.text(self.dm_key()?).unwrap_or(default);
        (!text.is_empty()).then_some(text)
    }
}

fn render(template: &str, server: &str, reason: &str, secs: Option<u64>) -> String {
    let text = template
        .replace("{server}", server)
        .replace(
            "{duration}",
            &secs.map(duration::format).unwrap_or_default(),
        )
        .replace("{reason}", reason);
    // Discord's message limit.
    text.chars().take(2000).collect()
}

/// Shown in Discord's own audit log, where the bot is listed as the one acting.
pub fn audit_reason(ctx: Context<'_>, reason: &str) -> String {
    format!("{}: {reason}", ctx.author().name)
}

pub fn is_not_found(err: &serenity::Error) -> bool {
    matches!(
        err,
        serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(response))
            if response.status_code == serenity::StatusCode::NOT_FOUND
    )
}

/// Checks that the author may act on `user`. Returns the member, or `None` if
/// they aren't in the server.
pub async fn authorize(
    ctx: Context<'_>,
    user: &serenity::User,
    action: Action,
) -> Result<Option<serenity::Member>, Error> {
    if user.id == ctx.author().id {
        return Err(notice("You can't do that to yourself."));
    }
    if user.id == ctx.framework().bot_id() {
        return Err(notice("You can't do that to me."));
    }
    let guild_id = ctx.data().guild_id;
    // Fetched from Discord rather than the cache, which can be out of date.
    let member = match ctx.http().get_member(guild_id, user.id).await {
        Ok(member) => member,
        Err(err) if is_not_found(&err) => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    let actor = author_standing(ctx).await?;
    let settings = ctx.data().db.settings().await?;
    let bot = guild_id.member(ctx, ctx.framework().bot_id()).await?;
    {
        let guild = ctx
            .guild()
            .ok_or_else(|| notice("I'm still starting up. Try again in a moment."))?;
        let target = Standing::of(&guild, &settings, &member);
        // Warnings only exist in the bot, so Discord's role order doesn't limit them.
        let bot = (action != Action::Warn).then(|| height(&guild, &bot));
        can_act(actor, target, bot).map_err(notice)?;
    }
    Ok(Some(member))
}

pub async fn authorize_member(
    ctx: Context<'_>,
    user: &serenity::User,
    action: Action,
) -> Result<serenity::Member, Error> {
    authorize(ctx, user, action)
        .await?
        .ok_or_else(|| notice("That user isn't in the server."))
}

/// Tells the member, runs `act`, then records a case and posts it to the mod log.
/// The caller must have authorized the action first.
pub async fn carry_out(
    ctx: Context<'_>,
    action: Action,
    user: &serenity::User,
    reason: &str,
    secs: Option<u64>,
    act: impl Future<Output = Result<(), Error>> + Send,
) -> Result<(), Error> {
    let db = &ctx.data().db;

    // Sent first, because a kicked or banned member can no longer be messaged.
    let settings = db.settings().await?;
    let template = action.dm_template(&settings);
    let dm = match template {
        Some(template) => {
            let server = ctx
                .guild()
                .map(|guild| guild.name.clone())
                .unwrap_or_default();
            let text = render(template, &server, reason, secs);
            let message = serenity::CreateMessage::new().content(text);
            user.direct_message(ctx, message).await.ok()
        }
        None => None,
    };

    if let Err(err) = act.await {
        // It didn't happen after all, so don't leave the member thinking it did.
        if let Some(dm) = dm
            && let Err(err) = dm.delete(ctx).await
        {
            warn!(?err, "failed to delete the DM for a failed action");
        }
        return Err(err);
    }

    let mut reply = format!("{} <@{}>.", action.past_tense(), user.id);
    if template.is_some() && dm.is_none() {
        reply.push_str("\n-# I couldn't DM them.");
    }
    let case = match db
        .add_case(user.id, ctx.author().id, action.name(), reason, secs)
        .await
    {
        Ok(id) => Some(id),
        Err(err) => {
            error!(?err, "failed to record a case");
            reply.push_str("\n-# It worked, but I couldn't save a case for it.");
            None
        }
    };

    let title = match case {
        Some(id) => format!("{} | Case {id}", action.name()),
        None => action.name().to_owned(),
    };
    let mut embed = modlog::entry(ctx, &title, action.color())
        .field("Member", format!("<@{}>\n{}", user.id, user.name), true)
        .field("Reason", reason, false)
        .footer(serenity::CreateEmbedFooter::new(format!(
            "User ID: {}",
            user.id
        )));
    if let Some(secs) = secs {
        embed = embed.field("Duration", duration::format(secs), true);
    }
    modlog::post_and_reply(ctx, embed, reply).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dm_uses_the_default_until_changed_and_can_be_turned_off() {
        let settings = |value: &str| Settings::from_rows(vec![("dm_ban".into(), value.into())]);
        let default = Settings::default();
        assert!(
            Action::Ban
                .dm_template(&default)
                .unwrap()
                .contains("banned")
        );
        assert_eq!(Action::Ban.dm_template(&settings("bye")), Some("bye"));
        assert_eq!(Action::Ban.dm_template(&settings("")), None);
        assert_eq!(Action::Unban.dm_template(&default), None);
    }

    #[test]
    fn dm_placeholders_are_filled_in_within_the_message_limit() {
        let text = render(
            "{server} {duration} {reason}",
            "Relapse",
            "{server}",
            Some(60),
        );
        assert_eq!(text, "Relapse 1 minute {server}");
        let long = render("{reason}{reason}", "", &"é".repeat(1500), None);
        assert_eq!(long.chars().count(), 2000);
    }
}
