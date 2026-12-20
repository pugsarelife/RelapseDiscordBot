use poise::serenity_prelude as serenity;
use serenity::{CreateEmbed, GuildChannel, Member, Role, RoleId, User, UserId};

use super::access::Part;
use super::actions::{Act, is_section};
use super::desk::Desk;
use super::press::View;
use super::schema::Kind;
use super::store::{Config, Ticket, mark, marked};
use super::{hours, menu, stats, transcript};
use crate::modlog::BLUE;
use crate::notice::notice;
use crate::ranks::{Rank, admin};
use crate::{Context, Error, duration};

/// Support tickets
#[poise::command(
    slash_command,
    guild_only,
    subcommands(
        "menu",
        "forms",
        "settings",
        "resend",
        "blacklist",
        "profiles",
        "profile",
        "stats",
        "list",
        "claim",
        "unclaim",
        "close",
        "closerequest",
        "delete",
        "reopen",
        "move_to",
        "transcript",
        "allow",
        "deny",
        "access",
        "rename",
        "notes",
        "reason"
    ),
    subcommand_required
)]
pub async fn tickets(_: Context<'_>) -> Result<(), Error> {
    Ok(())
}

async fn desk(ctx: Context<'_>) -> Result<Desk<'_>, Error> {
    Desk::new(ctx.serenity_context(), ctx.data()).await
}

async fn me(ctx: Context<'_>) -> Result<Member, Error> {
    let member = ctx.author_member().await;
    let member = member.ok_or_else(|| notice("This only works in the server."))?;
    Ok(member.into_owned())
}

async fn show(ctx: Context<'_>, (embed, rows): View) -> Result<(), Error> {
    let reply = poise::CreateReply::default().embed(embed).components(rows);
    ctx.send(reply).await?;
    Ok(())
}

async fn show_list(ctx: Context<'_>, title: &str, lines: &[String]) -> Result<(), Error> {
    let mut text = String::new();
    for line in lines {
        // An embed holds 4096 characters.
        if text.len() + line.len() > 4000 {
            text.push('…');
            break;
        }
        text.push_str(line);
        text.push('\n');
    }
    let embed = CreateEmbed::new()
        .title(title)
        .color(BLUE)
        .description(text);
    show(ctx, (embed, Vec::new())).await
}

/// The ticket with a number, or the one the command was used in.
async fn pick(ctx: Context<'_>, desk: &Desk<'_>, case: Option<i64>) -> Result<Ticket, Error> {
    if let Some(case) = case {
        return desk.ticket(case).await;
    }
    let ticket = desk.data.db.ticket_in(ctx.channel_id()).await?;
    ticket.ok_or_else(|| notice("Use this in a ticket."))
}

/// The ticket the command was used in, if the author may manage it.
async fn managed(ctx: Context<'_>, desk: &Desk<'_>) -> Result<Ticket, Error> {
    let ticket = pick(ctx, desk, None).await?;
    let viewer = desk.viewer(&me(ctx).await?, desk.option(&ticket))?;
    if viewer.may_manage(&ticket) {
        Ok(ticket)
    } else {
        Err(notice("You can't change this ticket."))
    }
}

/// Whether someone works on any kind of ticket.
fn is_staff(desk: &Desk<'_>, member: &Member) -> Result<bool, Error> {
    if desk.standing(member)?.rank >= Rank::Moderator {
        return Ok(true);
    }
    let staff = desk.config.global.roles("staff");
    let options = desk.config.all(Kind::Option);
    let others = options.flat_map(|option| [option.roles("support"), option.roles("trainees")]);
    let mut all = staff.into_iter().chain(others.flatten());
    Ok(all.any(|role| member.roles.contains(&role)))
}

pub fn check_staff(desk: &Desk<'_>, member: &Member) -> Result<(), Error> {
    if is_staff(desk, member)? {
        Ok(())
    } else {
        Err(notice("Only ticket staff can use this."))
    }
}

/// Set up ticket panels and their options
#[poise::command(slash_command, guild_only, ephemeral, check = "admin")]
async fn menu(ctx: Context<'_>) -> Result<(), Error> {
    show(ctx, menu::list(&desk(ctx).await?, Kind::Panel)).await
}

/// Set up the questions members answer before opening a ticket
#[poise::command(slash_command, guild_only, ephemeral, check = "admin")]
async fn forms(ctx: Context<'_>) -> Result<(), Error> {
    show(ctx, menu::list(&desk(ctx).await?, Kind::Form)).await
}

/// Change ticket settings for the whole server
#[poise::command(slash_command, guild_only, ephemeral, check = "admin")]
async fn settings(ctx: Context<'_>) -> Result<(), Error> {
    let desk = desk(ctx).await?;
    show(ctx, menu::card(&desk, &desk.config.global, 0, None)).await
}

/// Items whose name contains what was typed, as choices with their ID.
async fn suggest(
    ctx: Context<'_>,
    typed: &str,
    kind: Kind,
    label: fn(&Config, &super::store::Item) -> String,
) -> serenity::CreateAutocompleteResponse {
    let Ok(config) = ctx.data().db.ticket_config().await else {
        return Default::default();
    };
    let typed = typed.to_lowercase();
    let labels = config.all(kind).map(|item| (label(&config, item), item.id));
    let choices = labels
        .filter(|(label, _)| label.to_lowercase().contains(&typed))
        .take(25)
        .map(|(label, id)| {
            let label: String = label.chars().take(100).collect();
            serenity::AutocompleteChoice::new(label, id.to_string())
        })
        .collect();
    serenity::CreateAutocompleteResponse::new().set_choices(choices)
}

async fn suggest_panel(ctx: Context<'_>, typed: &str) -> serenity::CreateAutocompleteResponse {
    suggest(ctx, typed, Kind::Panel, |_, panel| panel.name.clone()).await
}

async fn suggest_option(ctx: Context<'_>, typed: &str) -> serenity::CreateAutocompleteResponse {
    suggest(ctx, typed, Kind::Option, |config, option| {
        let panel = config.panel(option.parent_id.unwrap_or_default());
        format!("{} ({})", option.name, panel.name)
    })
    .await
}

/// Finds an item by the ID from a suggestion, or by the name if that was typed instead.
fn find<'a>(config: &'a Config, kind: Kind, text: &str) -> Result<&'a super::store::Item, Error> {
    let id = text.parse().unwrap_or(0);
    let mut all = config.all(kind);
    all.find(|item| item.id == id || item.name.eq_ignore_ascii_case(text))
        .ok_or_else(|| notice("Choose one from the list."))
}

/// Post a panel, or update it if it's already posted
#[poise::command(slash_command, guild_only, ephemeral, check = "admin")]
async fn resend(
    ctx: Context<'_>,
    #[description = "Which panel"]
    #[autocomplete = "suggest_panel"]
    panel: String,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let desk = desk(ctx).await?;
    let panel = find(&desk.config, Kind::Panel, &panel)?;
    let channel = desk.post_panel(panel).await?;
    ctx.say(format!("The panel is up to date in <#{channel}>."))
        .await?;
    Ok(())
}

/// Adds a mark to a list, or removes it. Returns whether it was added.
fn toggle(list: &mut Vec<String>, entry: String) -> bool {
    let before = list.len();
    list.retain(|other| *other != entry);
    let is_new = list.len() == before;
    if is_new {
        list.push(entry);
    }
    is_new
}

fn mentions(list: &str) -> String {
    let users = marked::<UserId>(list, 'u').into_iter();
    let roles = marked::<RoleId>(list, 'r').into_iter();
    let all = users
        .map(|id| format!("<@{id}>"))
        .chain(roles.map(|id| format!("<@&{id}>")));
    all.collect::<Vec<_>>().join(" ")
}

/// Stop a member or role from opening tickets, or allow them again
#[poise::command(slash_command, guild_only, ephemeral, check = "admin")]
async fn blacklist(
    ctx: Context<'_>,
    #[description = "Member to add or remove"] member: Option<User>,
    #[description = "Role to add or remove"] role: Option<Role>,
) -> Result<(), Error> {
    let desk = desk(ctx).await?;
    if role
        .as_ref()
        .is_some_and(|role| role.id == desk.data.guild_id.everyone_role())
    {
        return Err(notice("Turn the options off in `/tickets menu` instead."));
    }
    let list = desk.config.global.get("blacklist").split_whitespace();
    let mut list: Vec<_> = list.map(str::to_owned).collect();
    let mut reply = String::new();
    let member = member.map(|user| (mark(user.id, false), format!("<@{}>", user.id)));
    let role = role.map(|role| (mark(role.id, true), format!("<@&{}>", role.id)));
    for (entry, mention) in [member, role].into_iter().flatten() {
        let verb = if toggle(&mut list, entry) {
            "can't"
        } else {
            "can"
        };
        reply.push_str(&format!("{mention} {verb} open tickets now.\n"));
    }
    let list = list.join(" ");
    if !reply.is_empty() {
        desk.data.db.set_ticket(0, "blacklist", Some(&list)).await?;
    }
    reply.push_str(&match mentions(&list) {
        none if none.is_empty() => "Nobody is blocked from opening tickets.".to_owned(),
        all => format!("Blocked: {all}"),
    });
    ctx.say(reply.chars().take(2000).collect::<String>())
        .await?;
    Ok(())
}

/// Opens a staff member's profile, making it first if needed.
async fn show_profile(ctx: Context<'_>, user: UserId) -> Result<(), Error> {
    let mut desk = desk(ctx).await?;
    if desk.config.profile(user).is_none() {
        let name = user.get().to_string();
        let db = &desk.data.db;
        db.add_ticket_item(Kind::Profile, None, &name).await?;
        desk = self::desk(ctx).await?;
    }
    let profile = desk.config.profile(user);
    let profile = profile.ok_or_else(|| notice("That profile was just removed. Try again."))?;
    show(ctx, menu::card(&desk, profile, 0, None)).await
}

/// See or change the claim profiles of your staff
#[poise::command(slash_command, guild_only, ephemeral, check = "admin")]
async fn profiles(
    ctx: Context<'_>,
    #[description = "Staff member whose profile to change"] member: Option<Member>,
) -> Result<(), Error> {
    let desk = desk(ctx).await?;
    if let Some(member) = member {
        check_staff(&desk, &member).map_err(|_| notice("They aren't ticket staff."))?;
        return show_profile(ctx, member.user.id).await;
    }
    let profiles = desk.config.all(Kind::Profile);
    let mut lines: Vec<_> = profiles.map(|item| format!("<@{}>", item.name)).collect();
    if lines.is_empty() {
        lines.push("Nobody has a profile yet.".to_owned());
    }
    if !desk.config.global.is_on("profiles") {
        lines.push("-# Profiles are turned off in `/tickets settings`.".to_owned());
    }
    show_list(ctx, "Staff profiles", &lines).await
}

/// Choose your own claim message, ticket name and category
#[poise::command(slash_command, guild_only, ephemeral)]
async fn profile(ctx: Context<'_>) -> Result<(), Error> {
    let desk = desk(ctx).await?;
    check_staff(&desk, &me(ctx).await?)?;
    if !desk.config.global.is_on("profiles") {
        return Err(notice("Staff profiles are turned off in this server."));
    }
    show_profile(ctx, ctx.author().id).await
}

async fn report<T>(
    desk: &Desk<'_>,
    name: &str,
    show: impl FnOnce(stats::Report<'_>) -> T,
) -> Result<T, Error> {
    let zone = hours::zone(desk.config.global.get("timezone")).unwrap_or(jiff::tz::TimeZone::UTC);
    let window = stats::window(name, duration::now(), &zone)
        .ok_or_else(|| notice("Use a time like `7d`, `today`, `2026`, `03/2026` or `all`."))?;
    let db = &desk.data.db;
    Ok(show(stats::Report {
        tickets: &db.tickets().await?,
        events: &db.all_ticket_events().await?,
        window,
        name,
        bot: desk.ctx.cache.current_user().id,
    }))
}

pub async fn stats_view(desk: &Desk<'_>, section: &str, window: &str) -> Result<View, Error> {
    let section = if is_section(section) {
        section
    } else {
        "overview"
    };
    report(desk, window, |report| report.server(section)).await
}

/// See how many tickets there were and how staff did
#[poise::command(slash_command, guild_only, ephemeral)]
async fn stats(
    ctx: Context<'_>,
    #[description = "7d, today, 2026, 03/2026 or all (30d by default)"]
    #[max_length = 20]
    time: Option<String>,
    #[description = "Only this staff member"] member: Option<User>,
) -> Result<(), Error> {
    let desk = desk(ctx).await?;
    check_staff(&desk, &me(ctx).await?)?;
    let time = time.as_deref().unwrap_or("30d").trim();
    let view = match member {
        Some(user) => (
            report(&desk, time, |report| report.member(user.id)).await?,
            Vec::new(),
        ),
        None => stats_view(&desk, "overview", time).await?,
    };
    show(ctx, view).await
}

#[derive(Clone, Copy, PartialEq, poise::ChoiceParameter)]
enum State {
    Open,
    Closed,
    Deleted,
}

/// See the tickets you can work on
#[poise::command(slash_command, guild_only, ephemeral)]
async fn list(
    ctx: Context<'_>,
    #[description = "Only tickets this member opened"] member: Option<User>,
    #[description = "Open tickets by default"] state: Option<State>,
) -> Result<(), Error> {
    let desk = desk(ctx).await?;
    let me = me(ctx).await?;
    check_staff(&desk, &me)?;
    let state = state.unwrap_or(State::Open);
    let mut lines = Vec::new();
    for ticket in desk.data.db.tickets().await? {
        let matches = match state {
            State::Open => ticket.is_open(),
            State::Closed => ticket.is_closed(),
            State::Deleted => ticket.state == "deleted",
        };
        let is_theirs = member
            .as_ref()
            .is_none_or(|user| user.id == ticket.author());
        if !matches || !is_theirs || !desk.viewer(&me, desk.option(&ticket))?.is_team() {
            continue;
        }
        let place = match ticket.channel().filter(|_| state != State::Deleted) {
            Some(channel) => format!("<#{channel}>"),
            None => format!("Ticket {}", ticket.id),
        };
        let claimer = ticket
            .claimer()
            .map_or(String::new(), |id| format!(", claimed by <@{id}>"));
        lines.push(format!(
            "`{}` {place}: {}, <@{}> <t:{}:R>{claimer}",
            ticket.id,
            ticket.label,
            ticket.author(),
            ticket.opened_at
        ));
    }
    if lines.is_empty() {
        return Err(notice("No tickets found."));
    }
    show_list(ctx, "Tickets", &lines).await
}

async fn act(ctx: Context<'_>, act: Act, reason: Option<String>) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let desk = desk(ctx).await?;
    let ticket = pick(ctx, &desk, None).await?;
    let reason = reason.unwrap_or_default();
    let reply = act.run(&desk, &ticket, &me(ctx).await?, &reason).await?;
    ctx.say(reply).await?;
    Ok(())
}

/// Take over this ticket
#[poise::command(slash_command, guild_only, ephemeral)]
async fn claim(
    ctx: Context<'_>,
    #[description = "Why"]
    #[max_length = 400]
    reason: Option<String>,
) -> Result<(), Error> {
    act(ctx, Act::Claim, reason).await
}

/// Let someone else claim this ticket
#[poise::command(slash_command, guild_only, ephemeral)]
async fn unclaim(ctx: Context<'_>) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let desk = desk(ctx).await?;
    let ticket = pick(ctx, &desk, None).await?;
    let reply = desk.unclaim(&ticket, &me(ctx).await?).await?;
    ctx.say(reply).await?;
    Ok(())
}

/// Close this ticket
#[poise::command(slash_command, guild_only, ephemeral)]
async fn close(
    ctx: Context<'_>,
    #[description = "Why"]
    #[max_length = 400]
    reason: Option<String>,
) -> Result<(), Error> {
    act(ctx, Act::Close, reason).await
}

/// Ask the creator whether this ticket can be closed
#[poise::command(slash_command, guild_only, ephemeral)]
async fn closerequest(
    ctx: Context<'_>,
    #[description = "Close anyway after this long without an answer, such as 12h"] time: Option<
        String,
    >,
    #[description = "Why"]
    #[max_length = 400]
    reason: Option<String>,
) -> Result<(), Error> {
    let secs = duration::parse_option(time.as_deref())?;
    ctx.defer_ephemeral().await?;
    let desk = desk(ctx).await?;
    let ticket = pick(ctx, &desk, None).await?;
    let id = ctx.author().id;
    let viewer = desk.viewer(&me(ctx).await?, desk.option(&ticket))?;
    if id == ticket.author() || !viewer.may_close(&ticket, desk.option(&ticket)) {
        return Err(notice("You can't ask to close this ticket."));
    }
    let reason = reason.unwrap_or_default();
    let reply = desk.request_close(&ticket, id, secs, &reason).await?;
    ctx.say(reply).await?;
    Ok(())
}

/// Delete this ticket and keep its transcript
#[poise::command(slash_command, guild_only, ephemeral)]
async fn delete(
    ctx: Context<'_>,
    #[description = "Why"]
    #[max_length = 400]
    reason: Option<String>,
) -> Result<(), Error> {
    act(ctx, Act::Delete, reason).await
}

/// Open this ticket again
#[poise::command(slash_command, guild_only, ephemeral)]
async fn reopen(
    ctx: Context<'_>,
    #[description = "Why"]
    #[max_length = 400]
    reason: Option<String>,
) -> Result<(), Error> {
    act(ctx, Act::Reopen, reason).await
}

/// Move this ticket to another option or category
#[poise::command(slash_command, guild_only, ephemeral, rename = "move")]
async fn move_to(
    ctx: Context<'_>,
    #[description = "Option to move to, with its staff and settings"]
    #[autocomplete = "suggest_option"]
    option: Option<String>,
    #[description = "Only move the channel to this category"]
    #[channel_types("Category")]
    category: Option<GuildChannel>,
    #[description = "Why"]
    #[max_length = 400]
    reason: Option<String>,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let desk = desk(ctx).await?;
    let reply = match (option, category) {
        (Some(option), None) => {
            let ticket = managed(ctx, &desk).await?;
            let option = find(&desk.config, Kind::Option, &option)?;
            let reason = reason.unwrap_or_default();
            let who = Some(ctx.author().id);
            desk.move_to(&ticket, option, who, &reason, false).await?
        }
        (None, Some(category)) => {
            // Administrators can use this in any channel.
            if desk.standing(&me(ctx).await?)?.rank < Rank::Admin {
                managed(ctx, &desk).await?;
            }
            let edit = serenity::EditChannel::new().category(Some(category.id));
            ctx.channel_id().edit(ctx, edit).await?;
            format!("Moved to {}.", category.name)
        }
        _ => return Err(notice("Choose an option or a category.")),
    };
    ctx.say(reply).await?;
    Ok(())
}

/// Get a ticket's messages as a file
#[poise::command(slash_command, guild_only, ephemeral)]
async fn transcript(
    ctx: Context<'_>,
    #[description = "Ticket number (this one by default)"] ticket: Option<i64>,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let desk = desk(ctx).await?;
    let ticket = pick(ctx, &desk, ticket).await?;
    let viewer = desk.viewer(&me(ctx).await?, desk.option(&ticket))?;
    if !viewer.may_read_transcript(&ticket) {
        return Err(notice("You can't read this ticket."));
    }
    let html = if ticket.state == "deleted" {
        desk.data.db.transcript(ticket.id).await?
    } else {
        transcript::save(desk.ctx, desk.data, &ticket).await?
    };
    let html = html.ok_or_else(|| notice("There's no transcript of that ticket."))?;
    let reply = poise::CreateReply::default()
        .content("Open the file in your browser.")
        .attachment(transcript::file(ticket.id, html));
    ctx.send(reply).await?;
    Ok(())
}

/// Adds or removes a member and role from the ticket's extra access.
async fn change_access(
    ctx: Context<'_>,
    member: Option<User>,
    role: Option<Role>,
    allow: bool,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let desk = desk(ctx).await?;
    let ticket = managed(ctx, &desk).await?;
    let member = member.map(|user| mark(user.id, false));
    let changed: Vec<_> = member
        .into_iter()
        .chain(role.map(|role| mark(role.id, true)))
        .collect();
    if changed.is_empty() {
        return Err(notice("Choose a member or a role."));
    }
    let current = ticket.allowed.split_whitespace().map(str::to_owned);
    let mut allowed: Vec<_> = current.filter(|entry| !changed.contains(entry)).collect();
    let text = mentions(&changed.join(" "));
    if allow {
        allowed.extend(changed);
    }
    desk.set_allowed(&ticket, &allowed).await?;
    let verb = if allow { "can use" } else { "was removed from" };
    ctx.say(format!("{text} {verb} this ticket.")).await?;
    Ok(())
}

/// Let a member or role into this ticket
#[poise::command(slash_command, guild_only, ephemeral)]
async fn allow(
    ctx: Context<'_>,
    #[description = "Who to let in"] member: Option<User>,
    #[description = "Role to let in"] role: Option<Role>,
) -> Result<(), Error> {
    change_access(ctx, member, role, true).await
}

/// Take back what `/tickets allow` gave
#[poise::command(slash_command, guild_only, ephemeral)]
async fn deny(
    ctx: Context<'_>,
    #[description = "Who to remove"] member: Option<User>,
    #[description = "Role to remove"] role: Option<Role>,
) -> Result<(), Error> {
    change_access(ctx, member, role, false).await
}

/// Choose what a trainee can do in this ticket
#[poise::command(slash_command, guild_only, ephemeral)]
async fn access(
    ctx: Context<'_>,
    #[description = "Which trainee"] trainee: Member,
    #[description = "Let them write"] speak: bool,
    #[description = "Let them claim it"] claim: bool,
    #[description = "Let them close it"] close: bool,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let desk = desk(ctx).await?;
    let ticket = managed(ctx, &desk).await?;
    if desk.viewer(&trainee, desk.option(&ticket))?.part != Part::Trainee {
        return Err(notice("They aren't a trainee for this kind of ticket."));
    }
    let rights = [("speak", speak), ("claim", claim), ("close", close)];
    let rights: Vec<_> = rights.iter().filter(|r| r.1).map(|r| r.0).collect();
    let id = trainee.user.id;
    let mut all: Vec<_> = ticket
        .trainee_list()
        .into_iter()
        .filter(|(other, _)| *other != id)
        .map(|(other, rights)| format!("{other}:{rights}"))
        .collect();
    if !rights.is_empty() {
        all.push(format!("{id}:{}", rights.join(",")));
    }
    let db = &desk.data.db;
    db.set_ticket_trainees(ticket.id, &all.join(" ")).await?;
    desk.sync(ticket.id, None).await?;
    let text = if rights.is_empty() {
        "nothing extra".to_owned()
    } else {
        rights.join(", ")
    };
    ctx.say(format!("<@{id}> can do this here: {text}."))
        .await?;
    Ok(())
}

/// Rename this ticket
#[poise::command(slash_command, guild_only, ephemeral)]
async fn rename(
    ctx: Context<'_>,
    #[description = "New name, which can use variables"]
    #[max_length = 100]
    name: String,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let desk = desk(ctx).await?;
    let ticket = managed(ctx, &desk).await?;
    let vars = desk.vars(&ticket).await?;
    if !desk.rename(&ticket, &name, &vars).await? {
        return Err(notice(
            "Discord only allows 2 name changes every 10 minutes. Try again later.",
        ));
    }
    ctx.say("Renamed this ticket.").await?;
    Ok(())
}

/// Private staff notes on tickets
#[poise::command(
    slash_command,
    guild_only,
    subcommands("note_add", "note_list", "note_remove"),
    subcommand_required
)]
async fn notes(_: Context<'_>) -> Result<(), Error> {
    Ok(())
}

/// The ticket, if the author may read its notes.
async fn noted(ctx: Context<'_>, desk: &Desk<'_>, case: Option<i64>) -> Result<Ticket, Error> {
    let ticket = pick(ctx, desk, case).await?;
    let viewer = desk.viewer(&me(ctx).await?, desk.option(&ticket))?;
    if viewer.may_read_notes(&ticket) {
        Ok(ticket)
    } else {
        Err(notice("Only the staff of this ticket can use notes."))
    }
}

/// Add a note that only staff can see
#[poise::command(slash_command, guild_only, ephemeral, rename = "add")]
async fn note_add(
    ctx: Context<'_>,
    #[description = "The note"]
    #[max_length = 400]
    text: String,
    #[description = "Ticket number (this one by default)"] ticket: Option<i64>,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let desk = desk(ctx).await?;
    let ticket = noted(ctx, &desk, ticket).await?;
    let (db, now) = (&desk.data.db, duration::now());
    if !db
        .add_ticket_note(ticket.id, ctx.author().id, &text, now)
        .await?
    {
        return Err(notice("A ticket can have at most 50 notes."));
    }
    if ticket.log().is_some() {
        desk.log(&ticket, None).await;
    }
    ctx.say("Note added.").await?;
    Ok(())
}

/// See the notes on a ticket, or on everything a member opened
#[poise::command(slash_command, guild_only, ephemeral, rename = "list")]
async fn note_list(
    ctx: Context<'_>,
    #[description = "Ticket number (this one by default)"] ticket: Option<i64>,
    #[description = "Notes on all of this member's tickets"] member: Option<User>,
) -> Result<(), Error> {
    let desk = desk(ctx).await?;
    let db = &desk.data.db;
    let notes = if let Some(member) = member {
        let me = me(ctx).await?;
        let mut visible = Vec::new();
        for note in db.ticket_notes_about(member.id).await? {
            let ticket = desk.ticket(note.ticket_id).await?;
            let viewer = desk.viewer(&me, desk.option(&ticket))?;
            if viewer.may_read_notes(&ticket) {
                visible.push(note);
            }
        }
        visible
    } else {
        let ticket = noted(ctx, &desk, ticket).await?;
        db.ticket_notes(ticket.id).await?
    };
    if notes.is_empty() {
        return Err(notice("No notes found."));
    }
    let lines = notes.iter().map(|note| {
        format!(
            "`{}` Ticket {}, <@{}> <t:{}:R>: {}",
            note.id,
            note.ticket_id,
            note.author(),
            note.at,
            note.text
        )
    });
    show_list(ctx, "Ticket notes", &lines.collect::<Vec<_>>()).await
}

/// Remove a note
#[poise::command(slash_command, guild_only, ephemeral, rename = "remove")]
async fn note_remove(
    ctx: Context<'_>,
    #[description = "The number in front of the note"] note: i64,
    #[description = "Ticket number (this one by default)"] ticket: Option<i64>,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let desk = desk(ctx).await?;
    let ticket = noted(ctx, &desk, ticket).await?;
    let db = &desk.data.db;
    let notes = db.ticket_notes(ticket.id).await?;
    let found = notes.iter().find(|other| other.id == note);
    let found = found.ok_or_else(|| notice("This ticket has no note with that number."))?;
    let is_admin = desk.standing(&me(ctx).await?)?.rank >= Rank::Admin;
    if found.author() != ctx.author().id && !is_admin {
        return Err(notice("You can only remove your own notes."));
    }
    db.remove_ticket_note(note).await?;
    if ticket.log().is_some() {
        desk.log(&ticket, None).await;
    }
    ctx.say("Note removed.").await?;
    Ok(())
}

#[derive(Clone, Copy, poise::ChoiceParameter)]
enum Step {
    #[name = "Claimed"]
    Claim,
    #[name = "Moved"]
    Move,
    #[name = "Closed"]
    Close,
    #[name = "Reopened"]
    Reopen,
    #[name = "Deleted"]
    Delete,
}

/// Change the reason for something that happened to a ticket
#[poise::command(slash_command, guild_only, ephemeral)]
async fn reason(
    ctx: Context<'_>,
    #[description = "What the reason is for"] step: Step,
    #[description = "The new reason"]
    #[max_length = 400]
    text: String,
    #[description = "Ticket number (this one by default)"] ticket: Option<i64>,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let desk = desk(ctx).await?;
    let ticket = pick(ctx, &desk, ticket).await?;
    let viewer = desk.viewer(&me(ctx).await?, desk.option(&ticket))?;
    if !viewer.may_edit_reasons(&ticket) {
        return Err(notice("You can't change reasons on this ticket."));
    }
    let kind = match step {
        Step::Claim => "claim",
        Step::Move => "move",
        Step::Close => "close",
        Step::Reopen => "reopen",
        Step::Delete => "delete",
    };
    let db = &desk.data.db;
    if !db.set_ticket_reason(ticket.id, kind, &text).await? {
        return Err(notice("That hasn't happened to this ticket."));
    }
    if ticket.log().is_some() {
        desk.log(&ticket, None).await;
    }
    ctx.say("Reason changed.").await?;
    Ok(())
}
