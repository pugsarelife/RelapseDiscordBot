use poise::serenity_prelude as serenity;

use super::action::{Action, NO_REASON};
use super::enforce::{Order, audit_reason, authorize_member, fetch_member};
use super::restrict::{Restriction, manageable_roles};
use crate::db::Punishment;
use crate::modlog::{self, BLUE};
use crate::notice::notice;
use crate::ranks::{admin, moderator, senior};
use crate::settings::{MODERATORS, SENIORS, join_ids, parse_ids};
use crate::{Context, Data, Error, duration};

/// Discord's own limit on timeouts.
const MAX_TIMEOUT_SECS: u64 = 28 * 24 * 60 * 60;

/// The kind under which an active timeout is saved, for `/punished`.
pub const TIMEOUT: &str = "timeout";
/// The kind under which a forced nickname is saved.
pub const NICKNAME: &str = "nickname";

/// Warn a member
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
pub async fn warn(
    ctx: Context<'_>,
    #[description = "Who to warn"] member: serenity::User,
    #[description = "Why"]
    #[max_length = 400]
    reason: String,
    #[description = "Don't message them about it"] silent: Option<bool>,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    authorize_member(ctx, &member, false).await?;
    let order = Order {
        action: Action::Warn,
        user: &member,
        reason: &reason,
        secs: None,
        silent: silent.unwrap_or(false),
    };
    order.carry_out(ctx, async { Ok(()) }).await
}

/// Save a private note about a member. Only staff can see it, in /history
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
pub async fn note(
    ctx: Context<'_>,
    #[description = "Who it's about"] member: serenity::User,
    #[description = "What to remember"]
    #[max_length = 400]
    text: String,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let order = Order {
        action: Action::Note,
        user: &member,
        reason: &text,
        secs: None,
        silent: true,
    };
    order.carry_out(ctx, async { Ok(()) }).await
}

/// Stop a member from talking for a while, using Discord's own timeout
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
    #[description = "Don't message them about it"] silent: Option<bool>,
) -> Result<(), Error> {
    let secs = duration::parse(&length)
        .filter(|secs| *secs <= MAX_TIMEOUT_SECS)
        .ok_or_else(|| notice("Use a duration like `10m`, `2h` or `1d12h`, up to 28 days."))?;
    ctx.defer_ephemeral().await?;
    authorize_member(ctx, &member, true).await?;

    let reason = reason.as_deref().unwrap_or(NO_REASON);
    let audit = audit_reason(ctx, reason);
    let order = Order {
        action: Action::Timeout,
        user: &member,
        reason,
        secs: Some(secs),
        silent: silent.unwrap_or(false),
    };
    let data = ctx.data();
    order
        .carry_out(ctx, async {
            let until = duration::now() + secs as i64;
            let time = serenity::Timestamp::from_unix_timestamp(until)?;
            let edit = serenity::EditMember::new()
                .disable_communication_until_datetime(time)
                .audit_log_reason(&audit);
            data.guild_id.edit_member(ctx, member.id, edit).await?;
            data.db.start(member.id, TIMEOUT, Some(until), "").await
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
    let target = authorize_member(ctx, &member, true).await?;
    if target
        .communication_disabled_until
        .is_none_or(|until| until <= serenity::Timestamp::now())
    {
        return Err(notice("That member isn't timed out."));
    }

    let reason = reason.as_deref().unwrap_or(NO_REASON);
    let audit = audit_reason(ctx, reason);
    let order = Order {
        action: Action::Untimeout,
        user: &member,
        reason,
        secs: None,
        silent: false,
    };
    let data = ctx.data();
    order
        .carry_out(ctx, async {
            let edit = serenity::EditMember::new()
                .enable_communication()
                .audit_log_reason(&audit);
            data.guild_id.edit_member(ctx, member.id, edit).await?;
            data.db.end(member.id, TIMEOUT).await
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
    #[description = "Don't message them about it"] silent: Option<bool>,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    authorize_member(ctx, &member, true).await?;

    let reason = reason.as_deref().unwrap_or(NO_REASON);
    let audit = audit_reason(ctx, reason);
    let order = Order {
        action: Action::Kick,
        user: &member,
        reason,
        secs: None,
        silent: silent.unwrap_or(false),
    };
    order
        .carry_out(ctx, async {
            let guild = ctx.data().guild_id;
            guild.kick_with_reason(ctx, member.id, &audit).await?;
            Ok(())
        })
        .await
}

/// The staff roles from `/setup`, and every role with any of the given permissions.
pub async fn staff_roles(
    ctx: &serenity::Context,
    data: &Data,
    permissions: serenity::Permissions,
) -> Result<Vec<serenity::RoleId>, Error> {
    let settings = data.db.settings().await?;
    let mut staff = [settings.roles(MODERATORS), settings.roles(SENIORS)].concat();
    if let Some(guild) = ctx.cache.guild(data.guild_id) {
        let powerful = guild
            .roles
            .values()
            .filter(|role| role.permissions.intersects(permissions));
        staff.extend(powerful.map(|role| role.id));
    }
    Ok(staff)
}

/// Roles that are about to be taken from a member.
pub struct Strip {
    user: serenity::UserId,
    staff: Vec<serenity::RoleId>,
    kept: Vec<serenity::RoleId>,
    jail: Option<Punishment>,
}

impl Strip {
    /// The caller must hold the `punishing` lock until it's applied.
    pub async fn new(
        ctx: &serenity::Context,
        data: &Data,
        member: &serenity::Member,
        staff: Vec<serenity::RoleId>,
    ) -> Result<Self, Error> {
        let manageable = manageable_roles(ctx, data).await?;
        let (taken, kept): (Vec<_>, Vec<_>) = member
            .roles
            .iter()
            .copied()
            .partition(|role| staff.contains(role) && manageable.contains(role));
        // Roles saved by a jail count too, or they'd come back when it ends.
        let jail = data
            .db
            .active(member.user.id, Restriction::Jail.kind())
            .await?
            .filter(|jail| {
                parse_ids(&jail.data)
                    .iter()
                    .any(|role| staff.contains(role))
            });
        if taken.is_empty() && jail.is_none() {
            return Err(notice("That member has no staff roles I can remove."));
        }
        Ok(Self {
            user: member.user.id,
            staff,
            kept,
            jail,
        })
    }

    pub async fn apply(
        self,
        ctx: &serenity::Context,
        data: &Data,
        audit: &str,
    ) -> Result<(), Error> {
        let edit = serenity::EditMember::new()
            .roles(self.kept)
            .audit_log_reason(audit);
        data.guild_id.edit_member(ctx, self.user, edit).await?;
        if let Some(jail) = self.jail {
            let mut saved: Vec<serenity::RoleId> = parse_ids(&jail.data);
            saved.retain(|role| !self.staff.contains(role));
            data.db
                .start(self.user, &jail.kind, jail.ends_at, &join_ids(&saved))
                .await?;
        }
        Ok(())
    }
}

/// Take away a member's staff roles and any role with Administrator
#[poise::command(slash_command, guild_only, ephemeral, check = "admin")]
pub async fn stripstaff(
    ctx: Context<'_>,
    #[description = "Whose staff roles to remove"] member: serenity::User,
    #[description = "Why"]
    #[max_length = 400]
    reason: Option<String>,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let data = ctx.data();
    let _guard = data.punishing.lock().await;
    let target = authorize_member(ctx, &member, true).await?;
    let discord = ctx.serenity_context();
    let staff = staff_roles(discord, data, serenity::Permissions::ADMINISTRATOR).await?;
    let strip = Strip::new(discord, data, &target, staff).await?;

    let reason = reason.as_deref().unwrap_or(NO_REASON);
    let audit = audit_reason(ctx, reason);
    let order = Order {
        action: Action::StripStaff,
        user: &member,
        reason,
        secs: None,
        silent: false,
    };
    order
        .carry_out(ctx, strip.apply(discord, data, &audit))
        .await
}

/// Change or force a member's nickname
#[poise::command(
    slash_command,
    guild_only,
    subcommands("nick_set", "nick_force", "nick_release"),
    subcommand_required
)]
pub async fn nickname(_: Context<'_>) -> Result<(), Error> {
    Ok(())
}

async fn rename(
    ctx: Context<'_>,
    user: &serenity::User,
    name: &str,
) -> Result<serenity::Member, Error> {
    authorize_member(ctx, user, true).await?;
    let audit = audit_reason(ctx, "nickname");
    let edit = serenity::EditMember::new()
        .nickname(name)
        .audit_log_reason(&audit);
    Ok(ctx.data().guild_id.edit_member(ctx, user.id, edit).await?)
}

async fn report_nickname(
    ctx: Context<'_>,
    user: &serenity::User,
    title: &str,
    name: &str,
) -> Result<(), Error> {
    let shown = if name.is_empty() { "None" } else { name };
    let embed = modlog::entry(ctx.author().id, title, BLUE)
        .field("Member", format!("<@{}>", user.id), true)
        .field("Nickname", shown, true);
    modlog::post_and_reply(ctx, embed, format!("{title}: <@{}>.", user.id)).await
}

/// Change a member's nickname once
#[poise::command(
    slash_command,
    guild_only,
    ephemeral,
    rename = "set",
    check = "moderator"
)]
async fn nick_set(
    ctx: Context<'_>,
    #[description = "Who to rename"] member: serenity::User,
    #[description = "New nickname (leave out to clear it)"]
    #[max_length = 32]
    name: Option<String>,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let name = name.unwrap_or_default();
    if ctx.data().db.active(member.id, NICKNAME).await?.is_some() {
        return Err(notice(
            "That member's nickname is forced. Use `/nickname release` first.",
        ));
    }
    rename(ctx, &member, &name).await?;
    report_nickname(ctx, &member, "Nickname changed", &name).await
}

/// Set a nickname the member can't change
#[poise::command(
    slash_command,
    guild_only,
    ephemeral,
    rename = "force",
    check = "moderator"
)]
async fn nick_force(
    ctx: Context<'_>,
    #[description = "Who to rename"] member: serenity::User,
    #[description = "Nickname to force"]
    #[max_length = 32]
    name: String,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let db = &ctx.data().db;
    // Discord may tidy the name, so save what it was actually set to. Otherwise
    // the two would never match and the bot would keep renaming them.
    let renamed = rename(ctx, &member, &name).await?;
    let name = renamed.nick.unwrap_or_default();
    db.start(member.id, NICKNAME, None, &name).await?;
    report_nickname(ctx, &member, "Nickname forced", &name).await
}

/// Let a member change their nickname again
#[poise::command(
    slash_command,
    guild_only,
    ephemeral,
    rename = "release",
    check = "moderator"
)]
async fn nick_release(
    ctx: Context<'_>,
    #[description = "Whose nickname to release"] member: serenity::User,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let db = &ctx.data().db;
    let Some(forced) = db.active(member.id, NICKNAME).await? else {
        return Err(notice("That member's nickname isn't forced."));
    };
    authorize_member(ctx, &member, true).await?;
    db.end(member.id, NICKNAME).await?;
    report_nickname(ctx, &member, "Nickname released", &forced.data).await
}

/// Puts a forced nickname back when the member changes it.
pub async fn on_member_update(
    ctx: &serenity::Context,
    data: &Data,
    event: &serenity::GuildMemberUpdateEvent,
) -> Result<(), Error> {
    let user = event.user.id;
    let Some(forced) = data.db.active(user, NICKNAME).await? else {
        return Ok(());
    };
    // Checked again with Discord, because the event may be older than the last rename.
    if event.nick.as_deref() == Some(&forced.data)
        || fetch_member(ctx, data, user)
            .await?
            .is_none_or(|member| member.nick.as_deref() == Some(&forced.data))
    {
        return Ok(());
    }
    let edit = serenity::EditMember::new()
        .nickname(&forced.data)
        .audit_log_reason("Forced nickname");
    data.guild_id.edit_member(ctx, user, edit).await?;
    Ok(())
}

/// Move members into a voice channel
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
#[allow(clippy::too_many_arguments)]
pub async fn drag(
    ctx: Context<'_>,
    #[description = "Who to move"] member: serenity::User,
    #[description = "Where to (your own voice channel by default)"]
    #[channel_types("Voice", "Stage")]
    channel: Option<serenity::GuildChannel>,
    #[description = "Who else to move"] member2: Option<serenity::User>,
    #[description = "Who else to move"] member3: Option<serenity::User>,
    #[description = "Who else to move"] member4: Option<serenity::User>,
    #[description = "Who else to move"] member5: Option<serenity::User>,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let own = ctx.guild().and_then(|guild| {
        let state = guild.voice_states.get(&ctx.author().id)?;
        state.channel_id
    });
    let target = channel
        .map(|channel| channel.id)
        .or(own)
        .ok_or_else(|| notice("Join a voice channel first, or pick one."))?;

    let (mut moved, mut failed) = (Vec::new(), Vec::new());
    let users = [Some(member), member2, member3, member4, member5];
    for user in users.into_iter().flatten() {
        let guild = ctx.data().guild_id;
        match guild.move_member(ctx, user.id, target).await {
            Ok(_) => moved.push(format!("<@{}>", user.id)),
            Err(_) => failed.push(format!("<@{}>", user.id)),
        }
    }
    let mut reply = String::new();
    if !failed.is_empty() {
        reply = format!(
            "I couldn't move {}. They must be in a voice channel already.",
            failed.join(" ")
        );
    }
    if moved.is_empty() {
        return Err(notice(reply));
    }
    let moved = moved.join(" ");
    let embed = modlog::entry(ctx.author().id, "Members moved", BLUE)
        .field("Members", &moved, true)
        .field("To", format!("<#{target}>"), true);
    modlog::post_and_reply(
        ctx,
        embed,
        format!("Moved {moved} to <#{target}>.\n{reply}"),
    )
    .await
}
