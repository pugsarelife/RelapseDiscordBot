use poise::serenity_prelude as serenity;
use serenity::{PermissionOverwrite, PermissionOverwriteType, Permissions, RoleId};
use tracing::warn;

use super::action::{Action, NO_REASON, audit_reason, authorize_member, carry_out};
use crate::notice::notice;
use crate::ranks::{height, moderator, role_height};
use crate::settings::{JAIL_CHANNEL, JAIL_ROLE, MODERATORS, SENIORS};
use crate::{Context, Data, Error};

const JAIL_ACCESS: Permissions = Permissions::VIEW_CHANNEL
    .union(Permissions::SEND_MESSAGES)
    .union(Permissions::READ_MESSAGE_HISTORY);

/// Creates whatever part of the jail is missing and hides every other channel from
/// jailed members. Returns how many channels couldn't be hidden.
pub async fn prepare(ctx: &serenity::Context, data: &Data) -> Result<usize, Error> {
    let _guard = data.jail_lock.lock().await;
    let guild = data.guild_id;
    let settings = data.db.settings().await?;

    let roles = guild.roles(ctx).await?;
    let role = match settings.role(JAIL_ROLE).filter(|id| roles.contains_key(id)) {
        Some(role) => role,
        None => {
            let new = serenity::EditRole::new()
                .name("Jailed")
                .permissions(Permissions::empty());
            let role = guild.create_role(ctx, new).await?.id;
            data.db.set(JAIL_ROLE, &role.get().to_string()).await?;
            role
        }
    };

    let allow_in_jail = |kind| PermissionOverwrite {
        allow: JAIL_ACCESS,
        deny: Permissions::empty(),
        kind,
    };
    let bot = ctx.cache.current_user().id;
    let mut access = vec![
        PermissionOverwrite {
            allow: Permissions::empty(),
            deny: Permissions::VIEW_CHANNEL,
            kind: PermissionOverwriteType::Role(guild.everyone_role()),
        },
        allow_in_jail(PermissionOverwriteType::Member(bot)),
        allow_in_jail(PermissionOverwriteType::Role(role)),
    ];
    let staff = [settings.roles(MODERATORS), settings.roles(SENIORS)].concat();
    for id in staff.into_iter().filter(|id| roles.contains_key(id)) {
        access.push(allow_in_jail(PermissionOverwriteType::Role(id)));
    }

    let channels = guild.channels(ctx).await?;
    let jail = match settings
        .channel(JAIL_CHANNEL)
        .filter(|id| channels.contains_key(id))
    {
        Some(jail) => {
            for overwrite in access {
                jail.create_permission(ctx, overwrite).await?;
            }
            jail
        }
        None => {
            let new = serenity::CreateChannel::new("jail").permissions(access);
            let jail = guild.create_channel(ctx, new).await?.id;
            data.db.set(JAIL_CHANNEL, &jail.get().to_string()).await?;
            jail
        }
    };

    let mut failed = 0;
    for channel in channels.values().filter(|channel| channel.id != jail) {
        if let Err(err) = hide_from(ctx, channel, role).await {
            warn!(?err, channel = %channel.id, "failed to hide a channel from the jail role");
            failed += 1;
        }
    }
    Ok(failed)
}

async fn hide_from(
    ctx: &serenity::Context,
    channel: &serenity::GuildChannel,
    role: RoleId,
) -> serenity::Result<()> {
    let hidden = PermissionOverwrite {
        allow: Permissions::empty(),
        deny: Permissions::VIEW_CHANNEL,
        kind: PermissionOverwriteType::Role(role),
    };
    let already_hidden = channel.permission_overwrites.iter().any(|existing| {
        existing.kind == hidden.kind
            && existing.allow.is_empty()
            && existing.deny.contains(hidden.deny)
    });
    if already_hidden {
        return Ok(());
    }
    channel.create_permission(ctx, hidden).await
}

/// Hides new channels from jailed members too.
pub async fn on_channel_create(
    ctx: &serenity::Context,
    data: &Data,
    channel: &serenity::GuildChannel,
) -> Result<(), Error> {
    // Waits for `prepare`, so the jail channel is saved before it's compared here.
    let _guard = data.jail_lock.lock().await;
    let settings = data.db.settings().await?;
    if let Some(role) = settings.role(JAIL_ROLE)
        && settings.channel(JAIL_CHANNEL) != Some(channel.id)
    {
        hide_from(ctx, channel, role).await?;
    }
    Ok(())
}

/// The jail role, if it's set up and still exists.
async fn jail_role(ctx: Context<'_>) -> Result<RoleId, Error> {
    let settings = ctx.data().db.settings().await?;
    settings
        .role(JAIL_ROLE)
        .filter(|id| {
            ctx.guild()
                .is_some_and(|guild| guild.roles.contains_key(id))
        })
        .ok_or_else(|| {
            notice("The jail isn't set up. An administrator can do that in `/setup server`.")
        })
}

/// The roles the bot is allowed to give and take.
async fn manageable_roles(ctx: Context<'_>) -> Result<Vec<RoleId>, Error> {
    let bot = ctx
        .data()
        .guild_id
        .member(ctx, ctx.framework().bot_id())
        .await?;
    let guild = ctx
        .guild()
        .ok_or_else(|| notice("I'm still starting up. Try again in a moment."))?;
    let top = height(&guild, &bot);
    Ok(guild
        .roles
        .values()
        .filter(|role| !role.managed && role_height(role) < top)
        .map(|role| role.id)
        .collect())
}

// shortcut: leaving and rejoining escapes the jail. Re-jail on join once the Server
// Members intent is enabled for antiraid.
/// Take a member's roles and limit them to the jail channel
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
pub async fn jail(
    ctx: Context<'_>,
    #[description = "Who to jail"] member: serenity::User,
    #[description = "Why"]
    #[max_length = 400]
    reason: Option<String>,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let data = ctx.data();
    let _guard = data.jail_lock.lock().await;
    let jail = jail_role(ctx).await?;
    let target = authorize_member(ctx, &member, Action::Jail).await?;
    if target.roles.contains(&jail) {
        return Err(notice("That member is already jailed."));
    }
    let manageable = manageable_roles(ctx).await?;
    let (taken, mut roles): (Vec<RoleId>, Vec<RoleId>) = target
        .roles
        .iter()
        .copied()
        .partition(|role| manageable.contains(role));
    roles.push(jail);

    let reason = reason.as_deref().unwrap_or(NO_REASON);
    let audit = audit_reason(ctx, reason);
    carry_out(ctx, Action::Jail, &member, reason, None, async {
        // Saved before they're taken, so a crash can't lose them.
        data.db.save_jailed_roles(member.id, &taken).await?;
        let edit = serenity::EditMember::new()
            .roles(roles)
            .audit_log_reason(&audit);
        data.guild_id.edit_member(ctx, member.id, edit).await?;
        Ok(())
    })
    .await
}

/// Release a member from jail and give their roles back
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
pub async fn unjail(
    ctx: Context<'_>,
    #[description = "Who to release"] member: serenity::User,
    #[description = "Why"]
    #[max_length = 400]
    reason: Option<String>,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let data = ctx.data();
    let _guard = data.jail_lock.lock().await;
    let jail = jail_role(ctx).await?;
    let target = authorize_member(ctx, &member, Action::Unjail).await?;
    if !target.roles.contains(&jail) {
        return Err(notice("That member isn't jailed."));
    }
    let manageable = manageable_roles(ctx).await?;
    let mut roles = data.db.jailed_roles(member.id).await?;
    roles.retain(|role| manageable.contains(role));
    roles.extend(target.roles.iter().copied().filter(|role| *role != jail));
    roles.sort_unstable();
    roles.dedup();

    let reason = reason.as_deref().unwrap_or(NO_REASON);
    let audit = audit_reason(ctx, reason);
    carry_out(ctx, Action::Unjail, &member, reason, None, async {
        let edit = serenity::EditMember::new()
            .roles(roles)
            .audit_log_reason(&audit);
        data.guild_id.edit_member(ctx, member.id, edit).await?;
        data.db.clear_jailed_roles(member.id).await
    })
    .await
}
