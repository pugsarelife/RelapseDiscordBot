//! Jail and mutes: punishments that work by giving the member a role.

use poise::serenity_prelude as serenity;
use serenity::{PermissionOverwrite, PermissionOverwriteType, Permissions, RoleId, UserId};
use tracing::warn;

use super::action::{Action, NO_REASON};
use super::enforce::{Order, audit_reason, authorize_member, bot_height, fetch_member};
use crate::notice::notice;
use crate::ranks::{moderator, role_height};
use crate::settings::{
    JAIL_CELLS, JAIL_CHANNEL, MODERATORS, SENIORS, Settings, join_ids, parse_ids,
};
use crate::{Context, Data, Error, duration};

/// The kind under which a jailed member's private thread is saved.
const CELL: &str = "cell";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Restriction {
    Jail,
    Mute,
    ImageMute,
    ReactionMute,
}

#[derive(Clone, Copy, Debug, poise::ChoiceParameter)]
pub enum MuteType {
    Text,
    Images,
    Reactions,
}

impl From<MuteType> for Restriction {
    fn from(mute: MuteType) -> Self {
        match mute {
            MuteType::Text => Self::Mute,
            MuteType::Images => Self::ImageMute,
            MuteType::Reactions => Self::ReactionMute,
        }
    }
}

impl Restriction {
    pub const ALL: [Self; 4] = [Self::Jail, Self::Mute, Self::ImageMute, Self::ReactionMute];

    /// The kind under which an active punishment is saved.
    pub fn kind(self) -> &'static str {
        match self {
            Self::Jail => "jail",
            Self::Mute => "mute",
            Self::ImageMute => "image_mute",
            Self::ReactionMute => "reaction_mute",
        }
    }

    pub fn from_kind(kind: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.kind() == kind)
    }

    /// The setting that holds this restriction's role.
    pub fn role_key(self) -> &'static str {
        match self {
            Self::Jail => "jail_role",
            Self::Mute => "mute_role",
            Self::ImageMute => "image_mute_role",
            Self::ReactionMute => "reaction_mute_role",
        }
    }

    fn role_name(self) -> &'static str {
        match self {
            Self::Jail => "Jailed",
            Self::Mute => "Muted",
            Self::ImageMute => "Image Muted",
            Self::ReactionMute => "Reaction Muted",
        }
    }

    /// What the role takes away in every channel.
    fn denied(self) -> Permissions {
        match self {
            Self::Jail => Permissions::VIEW_CHANNEL,
            Self::Mute => {
                Permissions::SEND_MESSAGES
                    | Permissions::SEND_MESSAGES_IN_THREADS
                    | Permissions::CREATE_PUBLIC_THREADS
                    | Permissions::CREATE_PRIVATE_THREADS
                    | Permissions::ADD_REACTIONS
                    | Permissions::SPEAK
            }
            Self::ImageMute => Permissions::ATTACH_FILES | Permissions::EMBED_LINKS,
            Self::ReactionMute => Permissions::ADD_REACTIONS,
        }
    }

    fn start(self) -> Action {
        match self {
            Self::Jail => Action::Jail,
            Self::Mute => Action::Mute,
            Self::ImageMute => Action::ImageMute,
            Self::ReactionMute => Action::ReactionMute,
        }
    }

    pub fn end(self) -> Action {
        match self {
            Self::Jail => Action::Unjail,
            Self::Mute => Action::Unmute,
            Self::ImageMute => Action::ImageUnmute,
            Self::ReactionMute => Action::ReactionUnmute,
        }
    }
}

/// Creates whatever roles and channels are missing, and sets the roles' permissions
/// in every channel. Returns how many channels couldn't be set up.
pub async fn prepare(ctx: &serenity::Context, data: &Data) -> Result<usize, Error> {
    let _guard = data.punishing.lock().await;
    let guild = data.guild_id;
    let settings = data.db.settings().await?;

    let existing = guild.roles(ctx).await?;
    let mut roles = Vec::new();
    for restriction in Restriction::ALL {
        let key = restriction.role_key();
        let saved = settings.role(key).filter(|id| existing.contains_key(id));
        let role = match saved {
            Some(role) => role,
            None => {
                let new = serenity::EditRole::new()
                    .name(restriction.role_name())
                    .permissions(Permissions::empty());
                let role = guild.create_role(ctx, new).await?.id;
                data.db.set(key, &role.get().to_string()).await?;
                role
            }
        };
        roles.push((restriction, role));
    }

    let channels = guild.channels(ctx).await?;
    let staff = [settings.roles(MODERATORS), settings.roles(SENIORS)].concat();
    let access = jail_access(
        &settings,
        guild.everyone_role(),
        ctx.cache.current_user().id,
        roles[0].1,
        staff.into_iter().filter(|id| existing.contains_key(id)),
    );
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
        if let Err(err) = apply_to(ctx, channel, &roles).await {
            warn!(?err, channel = %channel.id, "failed to set up a channel for punishments");
            failed += 1;
        }
    }
    Ok(failed)
}

/// Who can do what in the jail channel.
fn jail_access(
    settings: &Settings,
    everyone: RoleId,
    bot: UserId,
    jailed: RoleId,
    staff: impl Iterator<Item = RoleId>,
) -> Vec<PermissionOverwrite> {
    let read = Permissions::VIEW_CHANNEL | Permissions::READ_MESSAGE_HISTORY;
    let write = Permissions::SEND_MESSAGES | Permissions::SEND_MESSAGES_IN_THREADS;
    let cells = settings.is_on(JAIL_CELLS);
    let mut access = vec![
        PermissionOverwrite {
            allow: Permissions::empty(),
            deny: Permissions::VIEW_CHANNEL,
            kind: PermissionOverwriteType::Role(everyone),
        },
        PermissionOverwrite {
            allow: read | write,
            deny: Permissions::empty(),
            kind: PermissionOverwriteType::Member(bot),
        },
        // With cells on, jailed members can only talk in their own thread.
        PermissionOverwrite {
            allow: if cells {
                read | Permissions::SEND_MESSAGES_IN_THREADS
            } else {
                read | write
            },
            deny: if cells {
                Permissions::SEND_MESSAGES
            } else {
                Permissions::empty()
            },
            kind: PermissionOverwriteType::Role(jailed),
        },
    ];
    access.extend(staff.map(|role| PermissionOverwrite {
        // Seeing other people's private threads takes Manage Threads.
        allow: read | write | Permissions::MANAGE_THREADS,
        deny: Permissions::empty(),
        kind: PermissionOverwriteType::Role(role),
    }));
    access
}

async fn apply_to(
    ctx: &serenity::Context,
    channel: &serenity::GuildChannel,
    roles: &[(Restriction, RoleId)],
) -> serenity::Result<()> {
    for (restriction, role) in roles {
        let wanted = PermissionOverwrite {
            allow: Permissions::empty(),
            deny: restriction.denied(),
            kind: PermissionOverwriteType::Role(*role),
        };
        let done = channel.permission_overwrites.iter().any(|existing| {
            existing.kind == wanted.kind
                && existing.allow.is_empty()
                && existing.deny.contains(wanted.deny)
        });
        if !done {
            channel.create_permission(ctx, wanted).await?;
        }
    }
    Ok(())
}

/// Makes jails and mutes apply in new channels too.
pub async fn on_channel_create(
    ctx: &serenity::Context,
    data: &Data,
    channel: &serenity::GuildChannel,
) -> Result<(), Error> {
    // Waits for `prepare`, so the jail channel is saved before it's compared here.
    let _guard = data.punishing.lock().await;
    let settings = data.db.settings().await?;
    if settings.channel(JAIL_CHANNEL) == Some(channel.id) {
        return Ok(());
    }
    let roles: Vec<_> = Restriction::ALL
        .into_iter()
        .filter_map(|r| Some((r, settings.role(r.role_key())?)))
        .collect();
    Ok(apply_to(ctx, channel, &roles).await?)
}

/// Repeats a member's punishments when they rejoin, so leaving doesn't end them.
pub async fn on_member_join(
    ctx: &serenity::Context,
    data: &Data,
    member: &serenity::Member,
) -> Result<(), Error> {
    let _guard = data.punishing.lock().await;
    let active = data.db.active_for(member.user.id).await?;
    if active.is_empty() {
        return Ok(());
    }
    let settings = data.db.settings().await?;
    let mut roles = member.roles.clone();
    if active.iter().any(|p| p.kind == Restriction::Jail.kind()) {
        roles.clear();
    }
    let mut edit = serenity::EditMember::new().audit_log_reason("Rejoined while punished");
    let mut changed = false;
    for punishment in &active {
        if punishment.kind == super::members::NICKNAME {
            edit = edit.nickname(&punishment.data);
            changed = true;
        } else if let Some(role) = Restriction::from_kind(&punishment.kind)
            .and_then(|restriction| settings.role(restriction.role_key()))
        {
            roles.push(role);
            changed = true;
        }
    }
    if changed {
        let edit = edit.roles(roles);
        data.guild_id.edit_member(ctx, member.user.id, edit).await?;
    }
    if let Some(cell) = active.iter().find(|p| p.kind == CELL)
        && let Some(thread) = parse_ids::<serenity::ChannelId>(&cell.data).first()
    {
        ctx.http
            .add_thread_channel_member(*thread, member.user.id)
            .await?;
    }
    Ok(())
}

/// The role for a restriction, if it's set up and still exists.
async fn restriction_role(
    ctx: &serenity::Context,
    data: &Data,
    restriction: Restriction,
) -> Result<RoleId, Error> {
    let settings = data.db.settings().await?;
    settings
        .role(restriction.role_key())
        .filter(|id| {
            let guild = ctx.cache.guild(data.guild_id);
            guild.is_some_and(|guild| guild.roles.contains_key(id))
        })
        .ok_or_else(|| {
            notice("Jail and mutes aren't set up. An administrator can do that in `/setup server`.")
        })
}

/// The roles the bot is allowed to give and take.
pub async fn manageable_roles(ctx: &serenity::Context, data: &Data) -> Result<Vec<RoleId>, Error> {
    let top = bot_height(ctx, data).await?;
    let guild = ctx
        .cache
        .guild(data.guild_id)
        .ok_or_else(|| notice("I'm still starting up. Try again in a moment."))?;
    Ok(guild
        .roles
        .values()
        .filter(|role| !role.managed && role_height(role) < top)
        .map(|role| role.id)
        .collect())
}

/// A punishment that's ready to start.
pub struct Plan {
    restriction: Restriction,
    user: UserId,
    /// The member's roles with the punishment.
    roles: Vec<RoleId>,
    /// What they get back when it ends.
    taken: Vec<RoleId>,
}

impl Plan {
    /// Works out which roles change. The caller must hold the `punishing` lock until the
    /// punishment has started.
    pub async fn new(
        ctx: &serenity::Context,
        data: &Data,
        restriction: Restriction,
        member: &serenity::Member,
    ) -> Result<Self, Error> {
        let role = restriction_role(ctx, data, restriction).await?;
        if member.roles.contains(&role) {
            return Err(notice("That member already has this punishment."));
        }
        let (mut taken, mut roles): (Vec<RoleId>, Vec<RoleId>) = if restriction == Restriction::Jail
        {
            let manageable = manageable_roles(ctx, data).await?;
            member
                .roles
                .iter()
                .copied()
                .partition(|role| manageable.contains(role))
        } else {
            (Vec::new(), member.roles.clone())
        };
        roles.push(role);
        // Left over if someone took the role off by hand. Don't lose the saved roles.
        let user = member.user.id;
        if let Some(earlier) = data.db.active(user, restriction.kind()).await? {
            taken.extend(parse_ids::<RoleId>(&earlier.data));
        }
        Ok(Self {
            restriction,
            user,
            roles,
            taken,
        })
    }

    pub async fn start(
        self,
        ctx: &serenity::Context,
        data: &Data,
        secs: Option<u64>,
        audit: &str,
    ) -> Result<(), Error> {
        // Saved before the roles are taken, so a crash can't lose them.
        let ends_at = secs.map(|secs| duration::now() + secs as i64);
        let kind = self.restriction.kind();
        data.db
            .start(self.user, kind, ends_at, &join_ids(&self.taken))
            .await?;
        let edit = serenity::EditMember::new()
            .roles(self.roles)
            .audit_log_reason(audit);
        if let Err(err) = data.guild_id.edit_member(ctx, self.user, edit).await {
            data.db.end(self.user, kind).await?;
            return Err(err.into());
        }
        Ok(())
    }
}

async fn restrict(
    ctx: Context<'_>,
    restriction: Restriction,
    user: &serenity::User,
    length: Option<String>,
    reason: Option<String>,
    silent: Option<bool>,
) -> Result<(), Error> {
    let secs = duration::parse_option(length.as_deref())?;
    ctx.defer_ephemeral().await?;
    let data = ctx.data();
    let guard = data.punishing.lock().await;
    let member = authorize_member(ctx, user, true).await?;
    let plan = Plan::new(ctx.serenity_context(), data, restriction, &member).await?;

    let reason = reason.as_deref().unwrap_or(NO_REASON);
    let audit = audit_reason(ctx, reason);
    let order = Order {
        action: restriction.start(),
        user,
        reason,
        secs,
        silent: silent.unwrap_or(false),
    };
    let start = plan.start(ctx.serenity_context(), data, secs, &audit);
    order.carry_out(ctx, start).await?;

    if restriction == Restriction::Jail
        && let Err(err) = open_cell(ctx.serenity_context(), data, user).await
    {
        warn!(?err, "failed to open a jail cell");
        ctx.say("They're jailed, but I couldn't open a private cell for them.")
            .await?;
    }
    drop(guard);
    Ok(())
}

/// Gives a jailed member a private thread, if cells are turned on.
pub async fn open_cell(
    ctx: &serenity::Context,
    data: &Data,
    user: &serenity::User,
) -> Result<(), Error> {
    let settings = data.db.settings().await?;
    let Some(jail) = settings
        .channel(JAIL_CHANNEL)
        .filter(|_| settings.is_on(JAIL_CELLS))
    else {
        return Ok(());
    };
    let thread = serenity::CreateThread::new(format!("Cell for {}", user.name))
        .kind(serenity::ChannelType::PrivateThread)
        .invitable(false);
    let thread = jail.create_thread(ctx, thread).await?.id;
    data.db
        .start(user.id, CELL, None, &thread.get().to_string())
        .await?;
    ctx.http.add_thread_channel_member(thread, user.id).await?;
    Ok(())
}

/// Takes the punishment's role away and gives a jailed member their roles back.
/// The caller must hold the `punishing` lock.
pub async fn release(
    ctx: &serenity::Context,
    data: &Data,
    user: UserId,
    restriction: Restriction,
    audit: &str,
) -> Result<(), Error> {
    let settings = data.db.settings().await?;
    let role = settings.role(restriction.role_key());
    if let Some(member) = fetch_member(ctx, data, user).await? {
        let saved = data.db.active(user, restriction.kind()).await?;
        let manageable = manageable_roles(ctx, data).await?;
        let mut roles: Vec<RoleId> = saved.map(|p| parse_ids(&p.data)).unwrap_or_default();
        roles.retain(|role| manageable.contains(role));
        // A mute that ended while they were jailed must not come back with their roles.
        for other in Restriction::ALL {
            let Some(id) = settings.role(other.role_key()) else {
                continue;
            };
            if data.db.active(user, other.kind()).await?.is_none() {
                roles.retain(|role| *role != id);
            }
        }
        roles.extend(member.roles);
        roles.retain(|id| Some(*id) != role);
        roles.sort_unstable();
        roles.dedup();
        let edit = serenity::EditMember::new()
            .roles(roles)
            .audit_log_reason(audit);
        data.guild_id.edit_member(ctx, user, edit).await?;
    }
    data.db.end(user, restriction.kind()).await?;

    if restriction == Restriction::Jail
        && let Some(cell) = data.db.active(user, CELL).await?
    {
        if let Some(thread) = parse_ids::<serenity::ChannelId>(&cell.data).first()
            && let Err(err) = thread.delete(ctx).await
        {
            warn!(?err, "failed to delete a jail cell");
        }
        data.db.end(user, CELL).await?;
    }
    Ok(())
}

async fn lift(
    ctx: Context<'_>,
    restriction: Restriction,
    user: &serenity::User,
    reason: Option<String>,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let data = ctx.data();
    let _guard = data.punishing.lock().await;
    let member = authorize_member(ctx, user, true).await?;
    let role = restriction_role(ctx.serenity_context(), data, restriction).await?;
    let active = data.db.active(user.id, restriction.kind()).await?;
    if active.is_none() && !member.roles.contains(&role) {
        return Err(notice("That member doesn't have this punishment."));
    }
    let reason = reason.as_deref().unwrap_or(NO_REASON);
    let audit = audit_reason(ctx, reason);
    let order = Order {
        action: restriction.end(),
        user,
        reason,
        secs: None,
        silent: false,
    };
    let release = release(ctx.serenity_context(), data, user.id, restriction, &audit);
    order.carry_out(ctx, release).await
}

/// Take a member's roles and limit them to the jail channel
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
pub async fn jail(
    ctx: Context<'_>,
    #[description = "Who to jail"] member: serenity::User,
    #[description = "How long, such as 2h or 1d12h (until lifted by default)"]
    #[rename = "duration"]
    length: Option<String>,
    #[description = "Why"]
    #[max_length = 400]
    reason: Option<String>,
    #[description = "Don't message them about it"] silent: Option<bool>,
) -> Result<(), Error> {
    restrict(ctx, Restriction::Jail, &member, length, reason, silent).await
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
    lift(ctx, Restriction::Jail, &member, reason).await
}

/// Stop a member from talking, sending images or reacting
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
pub async fn mute(
    ctx: Context<'_>,
    #[description = "Who to mute"] member: serenity::User,
    #[description = "What to stop (text by default)"]
    #[rename = "type"]
    kind: Option<MuteType>,
    #[description = "How long, such as 2h or 1d12h (until lifted by default)"]
    #[rename = "duration"]
    length: Option<String>,
    #[description = "Why"]
    #[max_length = 400]
    reason: Option<String>,
    #[description = "Don't message them about it"] silent: Option<bool>,
) -> Result<(), Error> {
    let restriction = kind.unwrap_or(MuteType::Text).into();
    restrict(ctx, restriction, &member, length, reason, silent).await
}

/// Lift a member's mute
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
pub async fn unmute(
    ctx: Context<'_>,
    #[description = "Who to unmute"] member: serenity::User,
    #[description = "Which mute to lift (text by default)"]
    #[rename = "type"]
    kind: Option<MuteType>,
    #[description = "Why"]
    #[max_length = 400]
    reason: Option<String>,
) -> Result<(), Error> {
    lift(ctx, kind.unwrap_or(MuteType::Text).into(), &member, reason).await
}
