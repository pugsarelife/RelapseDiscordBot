//! Keeps names readable and in order.

use poise::serenity_prelude as serenity;
use serenity::RoleId;

use super::checks::clean_name;
use super::rules::{Module, Rule};
use crate::features::moderation::{NICKNAME, manageable_roles};
use crate::ranks::{Rank, rank};
use crate::settings::Settings;
use crate::{Data, Error};

/// A member, as far as their name matters.
pub struct Named<'a> {
    user: &'a serenity::User,
    nick: Option<&'a str>,
    roles: &'a [RoleId],
}

impl<'a> From<&'a serenity::Member> for Named<'a> {
    fn from(member: &'a serenity::Member) -> Self {
        Self {
            user: &member.user,
            nick: member.nick.as_deref(),
            roles: &member.roles,
        }
    }
}

impl<'a> From<&'a serenity::GuildMemberUpdateEvent> for Named<'a> {
    fn from(event: &'a serenity::GuildMemberUpdateEvent) -> Self {
        Self {
            user: &event.user,
            nick: event.nick.as_deref(),
            roles: &event.roles,
        }
    }
}

/// Cleans a name that just changed, if the filter is on.
pub async fn check(ctx: &serenity::Context, data: &Data, member: &Named<'_>) -> Result<(), Error> {
    let settings = data.db.settings().await?;
    let rule = Rule::load(&settings, Module::Names);
    if rule.on {
        clean(ctx, data, &settings, &rule, member).await?;
    }
    Ok(())
}

/// Returns whether the name was changed.
pub async fn clean(
    ctx: &serenity::Context,
    data: &Data,
    settings: &Settings,
    rule: &Rule,
    member: &Named<'_>,
) -> Result<bool, Error> {
    let user = member.user;
    let shown = member.nick.or(user.global_name.as_deref());
    let Some(name) = clean_name(shown.unwrap_or(&user.name)) else {
        return Ok(false);
    };
    if user.bot || rule.exempts(member.roles) {
        return Ok(false);
    }
    let is_member = ctx
        .cache
        .guild(data.guild_id)
        .is_some_and(|guild| rank(&guild, settings, user.id, member.roles) == Rank::Member);
    // Staff chose forced names themselves. Discord doesn't let me rename anyone above me.
    if !is_member
        || data.db.active(user.id, NICKNAME).await?.is_some()
        || is_above_me(ctx, data, member.roles).await?
    {
        return Ok(false);
    }
    let edit = serenity::EditMember::new()
        .nickname(name)
        .audit_log_reason("Name filter");
    data.guild_id.edit_member(ctx, user.id, edit).await?;
    Ok(true)
}

async fn is_above_me(
    ctx: &serenity::Context,
    data: &Data,
    roles: &[RoleId],
) -> Result<bool, Error> {
    if roles.is_empty() {
        return Ok(false);
    }
    let mine = manageable_roles(ctx, data).await?;
    let Some(guild) = ctx.cache.guild(data.guild_id) else {
        return Ok(true);
    };
    // Roles that belong to a bot or to boosters can't be given by anyone.
    let is_managed = |role: &RoleId| guild.roles.get(role).is_some_and(|role| role.managed);
    Ok(roles
        .iter()
        .any(|role| !mine.contains(role) && !is_managed(role)))
}
