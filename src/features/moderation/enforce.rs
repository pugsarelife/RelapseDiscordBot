use poise::serenity_prelude as serenity;
use tracing::{error, warn};

use super::action::{Action, Placeholders, Target};
use crate::features::security;
use crate::notice::notice;
use crate::ranks::{Height, Standing, author_standing, can_act, height};
use crate::settings::Settings;
use crate::{Context, Data, Error, duration, modlog};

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

/// Fetches a member from Discord rather than the cache, which can be out of date.
/// Returns `None` if they aren't in the server.
pub async fn fetch_member(
    ctx: &serenity::Context,
    data: &Data,
    user: serenity::UserId,
) -> Result<Option<serenity::Member>, Error> {
    match ctx.http.get_member(data.guild_id, user).await {
        Ok(member) => Ok(Some(member)),
        Err(err) if is_not_found(&err) => Ok(None),
        Err(err) => Err(err.into()),
    }
}

/// How high the bot's own highest role is.
pub async fn bot_height(ctx: &serenity::Context, data: &Data) -> Result<Height, Error> {
    let id = ctx.cache.current_user().id;
    let bot = ctx.http.get_member(data.guild_id, id).await?;
    let guild = ctx
        .cache
        .guild(data.guild_id)
        .ok_or_else(|| notice("I'm still starting up. Try again in a moment."))?;
    Ok(height(&guild, &bot))
}

/// Checks that the author may act on `user`. Returns the member, or `None` if they
/// aren't in the server. `on_discord` is false for actions that only exist in the
/// bot, such as warnings, which Discord's role order doesn't limit.
pub async fn authorize(
    ctx: Context<'_>,
    user: &serenity::User,
    on_discord: bool,
) -> Result<Option<serenity::Member>, Error> {
    if user.id == ctx.author().id {
        return Err(notice("You can't do that to yourself."));
    }
    if user.id == ctx.framework().bot_id() {
        return Err(notice("You can't do that to me."));
    }
    let data = ctx.data();
    let Some(member) = fetch_member(ctx.serenity_context(), data, user.id).await? else {
        return Ok(None);
    };
    let actor = author_standing(ctx).await?;
    let settings = data.db.settings().await?;
    let bot = match on_discord {
        true => Some(bot_height(ctx.serenity_context(), data).await?),
        false => None,
    };
    {
        let guild = ctx
            .guild()
            .ok_or_else(|| notice("I'm still starting up. Try again in a moment."))?;
        can_act(actor, Standing::of(&guild, &settings, &member), bot).map_err(notice)?;
    }
    Ok(Some(member))
}

pub async fn authorize_member(
    ctx: Context<'_>,
    user: &serenity::User,
    on_discord: bool,
) -> Result<serenity::Member, Error> {
    authorize(ctx, user, on_discord)
        .await?
        .ok_or_else(|| notice("That user isn't in the server."))
}

pub struct Order<'a> {
    pub action: Action,
    pub user: &'a serenity::User,
    pub reason: &'a str,
    pub secs: Option<u64>,
    /// Skips the DM and the channel message.
    pub silent: bool,
}

impl Order<'_> {
    fn fill(
        &self,
        ctx: &serenity::Context,
        data: &Data,
        staff: serenity::UserId,
        template: &str,
    ) -> String {
        let server = ctx
            .cache
            .guild(data.guild_id)
            .map(|guild| guild.name.clone())
            .unwrap_or_default();
        Placeholders {
            user: &format!("<@{}>", self.user.id),
            moderator: &format!("<@{staff}>"),
            server: &server,
            reason: self.reason,
            secs: self.secs,
        }
        .fill(template)
    }

    /// Returns the DM if it was sent.
    async fn send_dm(
        &self,
        ctx: &serenity::Context,
        data: &Data,
        staff: serenity::UserId,
        template: &str,
    ) -> Option<serenity::Message> {
        let text = self.fill(ctx, data, staff, template);
        let message = serenity::CreateMessage::new().content(text);
        self.user.direct_message(ctx, message).await.ok()
    }

    /// Saves a case and posts it to the mod log. Returns notes about anything that
    /// failed: by now the action has happened, so failures here must not undo it.
    async fn record(
        &self,
        ctx: &serenity::Context,
        data: &Data,
        staff: serenity::UserId,
    ) -> String {
        let mut notes = String::new();
        let name = self.action.title();
        let title = match data
            .db
            .add_case(self.user.id, staff, name, self.reason, self.secs)
            .await
        {
            Ok(id) => format!("{name} | Case {id}"),
            Err(err) => {
                error!(?err, "failed to record a case");
                notes.push_str("\n-# It worked, but I couldn't save a case for it.");
                name.to_owned()
            }
        };
        let user = self.user;
        let mut embed = modlog::entry(staff, &title, self.action.color())
            .field("Member", format!("<@{}>\n{}", user.id, user.name), true)
            .field("Reason", self.reason, false)
            .footer(serenity::CreateEmbedFooter::new(format!(
                "User ID: {}",
                user.id
            )));
        if let Some(secs) = self.secs {
            embed = embed.field("Duration", duration::format(secs), true);
        }
        if !modlog::post(ctx, data, embed).await {
            notes.push_str(modlog::FAILED);
        }
        notes
    }

    fn template<'s>(&self, target: Target, settings: &'s Settings) -> Option<&'s str> {
        let text = self.action.template(target, settings);
        text.filter(|_| !self.silent)
    }

    /// Tells the member, runs `act` and records it. Returns notes about what failed.
    async fn execute(
        &self,
        ctx: &serenity::Context,
        data: &Data,
        staff: serenity::UserId,
        settings: &Settings,
        act: impl Future<Output = Result<(), Error>> + Send,
    ) -> Result<String, Error> {
        // Sent first, because a kicked or banned member can no longer be messaged.
        let dm_template = self.template(Target::Dm, settings);
        let dm = match dm_template {
            Some(template) => self.send_dm(ctx, data, staff, template).await,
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

        let mut notes = String::new();
        if dm_template.is_some() && dm.is_none() {
            notes.push_str("\n-# I couldn't DM them.");
        }
        notes.push_str(&self.record(ctx, data, staff).await);
        Ok(notes)
    }

    /// Carries out something a staff member asked for, and replies to them.
    /// The caller must have authorized the action first.
    pub async fn carry_out(
        self,
        ctx: Context<'_>,
        act: impl Future<Output = Result<(), Error>> + Send,
    ) -> Result<(), Error> {
        let (data, staff) = (ctx.data(), ctx.author().id);
        let discord = ctx.serenity_context();
        let settings = data.db.settings().await?;
        let notes = self.execute(discord, data, staff, &settings, act).await?;
        security::on_staff_action(discord, data, staff, self.action, self.user);

        let mut reply = format!("{} <@{}>.", self.action.past_tense(), self.user.id);
        reply.push_str(&notes);
        if let Some(template) = self.template(Target::Channel, &settings) {
            let message = serenity::CreateMessage::new()
                .content(self.fill(discord, data, staff, template))
                .allowed_mentions(serenity::CreateAllowedMentions::new().users([self.user.id]));
            if ctx.channel_id().send_message(ctx, message).await.is_err() {
                reply.push_str("\n-# I couldn't post the channel message here.");
            }
        }
        ctx.say(reply).await?;
        Ok(())
    }

    /// Carries out something the bot decided by itself.
    pub async fn carry_out_automatic(
        self,
        ctx: &serenity::Context,
        data: &Data,
        act: impl Future<Output = Result<(), Error>> + Send,
    ) -> Result<(), Error> {
        let bot = ctx.cache.current_user().id;
        let settings = data.db.settings().await?;
        self.execute(ctx, data, bot, &settings, act).await?;
        Ok(())
    }

    /// Records something the bot did by itself, such as ending a timed punishment.
    pub async fn record_automatic(&self, ctx: &serenity::Context, data: &Data) {
        let bot = ctx.cache.current_user().id;
        match data.db.settings().await {
            Ok(settings) => {
                if let Some(template) = self.action.template(Target::Dm, &settings) {
                    self.send_dm(ctx, data, bot, template).await;
                }
            }
            Err(err) => warn!(?err, "failed to read settings"),
        }
        self.record(ctx, data, bot).await;
    }
}
