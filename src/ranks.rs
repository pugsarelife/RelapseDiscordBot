use std::cmp::Reverse;

use poise::serenity_prelude as serenity;

use crate::notice::notice;
use crate::settings::{MODERATORS, SENIORS, Settings};
use crate::{Context, Error};

/// What someone may do through the bot. Staff roles are chosen in `/setup`, so
/// staff don't need any moderation permissions on Discord itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rank {
    Member,
    Moderator,
    Senior,
    Admin,
    Owner,
}

/// Where a role sits in the server's list. When positions tie, the older role wins.
pub type Height = (u16, Reverse<u64>);

#[derive(Clone, Copy, Debug)]
pub struct Standing {
    pub rank: Rank,
    pub height: Height,
}

impl Standing {
    pub fn of(guild: &serenity::Guild, settings: &Settings, member: &serenity::Member) -> Self {
        Self {
            rank: rank(guild, settings, member.user.id, &member.roles),
            height: height(guild, member),
        }
    }
}

pub fn rank(
    guild: &serenity::Guild,
    settings: &Settings,
    user: serenity::UserId,
    roles: &[serenity::RoleId],
) -> Rank {
    let has = |key| settings.roles(key).iter().any(|r| roles.contains(r));
    let is_admin = guild.roles.values().any(|role| {
        (roles.contains(&role.id) || role.id.get() == guild.id.get())
            && role.permissions.administrator()
    });
    if user == guild.owner_id {
        Rank::Owner
    } else if is_admin {
        Rank::Admin
    } else if has(SENIORS) {
        Rank::Senior
    } else if has(MODERATORS) {
        Rank::Moderator
    } else {
        Rank::Member
    }
}

pub fn role_height(role: &serenity::Role) -> Height {
    (role.position, Reverse(role.id.get()))
}

pub fn height(guild: &serenity::Guild, member: &serenity::Member) -> Height {
    member
        .roles
        .iter()
        .filter_map(|id| guild.roles.get(id))
        .map(role_height)
        .max()
        .unwrap_or((0, Reverse(guild.id.get())))
}

/// Checks that `actor` may act on `target`. `bot` is the bot's own height, for
/// actions where Discord requires the bot to be above the target.
pub fn can_act(actor: Standing, target: Standing, bot: Option<Height>) -> Result<(), &'static str> {
    if target.rank == Rank::Owner {
        return Err("The server owner can't be moderated.");
    }
    if actor.rank <= target.rank {
        return Err("You can't moderate someone with the same or a higher staff rank.");
    }
    if actor.rank != Rank::Owner && actor.height <= target.height {
        return Err("You can't moderate someone whose highest role is level with or above yours.");
    }
    if bot.is_some_and(|bot| bot <= target.height) {
        return Err("My role is below that member's highest role. Move my role up and try again.");
    }
    Ok(())
}

pub async fn author_standing(ctx: Context<'_>) -> Result<Standing, Error> {
    let settings = ctx.data().db.settings().await?;
    let member = ctx
        .author_member()
        .await
        .ok_or_else(|| notice("This only works in the server."))?;
    let guild = ctx
        .guild()
        .ok_or_else(|| notice("I'm still starting up. Try again in a moment."))?;
    Ok(Standing::of(&guild, &settings, &member))
}

async fn require(ctx: Context<'_>, rank: Rank, refusal: &str) -> Result<bool, Error> {
    if author_standing(ctx).await?.rank >= rank {
        Ok(true)
    } else {
        Err(notice(refusal))
    }
}

pub async fn moderator(ctx: Context<'_>) -> Result<bool, Error> {
    require(ctx, Rank::Moderator, "Only staff can use this command.").await
}

pub async fn senior(ctx: Context<'_>) -> Result<bool, Error> {
    require(ctx, Rank::Senior, "Only senior staff can use this command.").await
}

pub async fn admin(ctx: Context<'_>) -> Result<bool, Error> {
    require(
        ctx,
        Rank::Admin,
        "Only administrators can use this command.",
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(rank: Rank, position: u16, role: u64) -> Standing {
        Standing {
            rank,
            height: (position, Reverse(role)),
        }
    }

    const BOT: Option<Height> = Some((50, Reverse(1)));

    #[test]
    fn staff_can_act_on_members_below_them() {
        assert!(can_act(at(Rank::Moderator, 5, 1), at(Rank::Member, 0, 9), BOT).is_ok());
        assert!(can_act(at(Rank::Senior, 6, 1), at(Rank::Moderator, 5, 9), BOT).is_ok());
    }

    #[test]
    fn staff_cannot_act_on_equals_or_superiors() {
        let moderator = at(Rank::Moderator, 5, 1);
        assert!(can_act(moderator, at(Rank::Moderator, 4, 9), BOT).is_err());
        assert!(can_act(moderator, at(Rank::Senior, 1, 9), BOT).is_err());
        assert!(can_act(at(Rank::Admin, 9, 1), at(Rank::Admin, 1, 9), BOT).is_err());
        assert!(can_act(at(Rank::Admin, 9, 1), at(Rank::Owner, 0, 9), BOT).is_err());
    }

    #[test]
    fn role_order_is_respected() {
        let moderator = at(Rank::Moderator, 5, 10);
        assert!(can_act(moderator, at(Rank::Member, 6, 1), BOT).is_err());
        // Same position: the older role (lower ID) is the higher one.
        assert!(can_act(moderator, at(Rank::Member, 5, 9), BOT).is_err());
        assert!(can_act(moderator, at(Rank::Member, 5, 11), BOT).is_ok());
    }

    #[test]
    fn owner_ignores_role_order_but_the_bot_cannot() {
        let owner = at(Rank::Owner, 0, 9);
        let target = at(Rank::Member, 60, 2);
        assert!(can_act(owner, target, None).is_ok());
        assert!(can_act(owner, target, BOT).is_err());
    }
}
