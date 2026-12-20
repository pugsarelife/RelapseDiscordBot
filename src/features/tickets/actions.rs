//! The buttons in a ticket, and the rating in direct messages.

use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, CreateActionRow, CreateButton, CreateEmbed, CreateInputText, CreateSelectMenu,
    CreateSelectMenuKind as Menu, CreateSelectMenuOption, InputTextStyle, UserId,
};
use tracing::warn;

use super::desk::{Desk, button_style};
use super::press::{Press, View};
use super::schema::Kind;
use super::store::{Ticket, mark};
use super::{commands, stats};
use crate::modlog::BLUE;
use crate::notice::notice;
use crate::{Error, duration};

const RATE_WITHIN_SECS: i64 = 7 * 24 * 60 * 60;

/// Something done to a ticket with a button or a command.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Act {
    Claim,
    Close,
    Reopen,
    Delete,
}

impl Act {
    const ALL: [Self; 4] = [Self::Claim, Self::Close, Self::Reopen, Self::Delete];

    fn name(self) -> &'static str {
        match self {
            Self::Claim => "claim",
            Self::Close => "close",
            Self::Reopen => "reopen",
            Self::Delete => "delete",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|act| act.name() == name)
    }

    /// Checks that someone may do this now.
    pub fn check(
        self,
        desk: &Desk<'_>,
        ticket: &Ticket,
        member: &serenity::Member,
    ) -> Result<(), Error> {
        let option = desk.option(ticket);
        let viewer = desk.viewer(member, option)?;
        let allowed = match self {
            // `Desk::claim` explains why someone can't.
            Self::Claim => true,
            Self::Close => viewer.may_close(ticket, option),
            Self::Reopen | Self::Delete => viewer.may_manage(ticket),
        };
        if allowed {
            Ok(())
        } else {
            Err(notice(format!("You can't {} this ticket.", self.name())))
        }
    }

    pub async fn run(
        self,
        desk: &Desk<'_>,
        ticket: &Ticket,
        member: &serenity::Member,
        reason: &str,
    ) -> Result<String, Error> {
        self.check(desk, ticket, member)?;
        let id = member.user.id;
        match self {
            Self::Claim => desk.claim(ticket, member, reason).await,
            Self::Close => desk.close(ticket, Some(id), reason).await,
            Self::Reopen => desk.reopen(ticket, id, reason).await,
            Self::Delete => desk.delete(ticket, id, reason).await,
        }
    }
}

pub async fn handle(
    press: &Press<'_>,
    action: &str,
    number: i64,
    args: &[&str],
) -> Result<(), Error> {
    let arg = |index: usize| args.get(index).copied().unwrap_or_default();
    match action {
        "rate" | "comment" => {
            let stars = arg(1).parse().unwrap_or(0);
            return rate(press, number, stars).await;
        }
        "credit" => return credit(press, number).await,
        _ => {}
    }

    let member = press
        .member()
        .ok_or_else(|| notice("This only works in the server."))?;
    let desk = Desk::new(press.ctx, press.data).await?;
    if action == "stats" {
        commands::check_staff(&desk, member)?;
        let view = commands::stats_view(&desk, arg(0), arg(1)).await?;
        return press.update(view).await;
    }
    if let Some(act) = Act::parse(action) {
        let ticket = desk.ticket(number).await?;
        act.check(&desk, &ticket, member)?;
        return first_step(press, &desk, &ticket, act).await;
    }
    if action == "do" {
        let act = Act::parse(arg(0)).ok_or_else(|| notice("That button is outdated."))?;
        let ticket = desk.ticket(arg(1).parse().unwrap_or(0)).await?;
        return finish(press, &desk, &ticket, act).await;
    }

    let ticket = desk.ticket(number).await?;
    let viewer = desk.viewer(member, desk.option(&ticket))?;
    let is_author = member.user.id == ticket.author();
    match action {
        "agree" => {
            if !is_author {
                return Err(notice("Only the creator of the ticket can agree to this."));
            }
            press.defer().await?;
            let reason = ticket.request_reason.clone().unwrap_or_default();
            let text = desk.close(&ticket, Some(member.user.id), &reason).await?;
            answer(press, text).await;
        }
        "keep" => {
            if !is_author && !viewer.may_close(&ticket, desk.option(&ticket)) {
                return Err(notice("Only the creator or staff can do this."));
            }
            press.defer().await?;
            desk.end_request(&ticket).await?;
            answer(press, "The ticket stays open.".to_owned()).await;
        }
        "move" | "to" | "access" | "users" | "roles" => {
            if !viewer.may_manage(&ticket) {
                return Err(notice("You can't change this ticket."));
            }
            manage(press, &desk, &ticket, action).await?;
        }
        _ => return Err(notice("That button is outdated.")),
    }
    Ok(())
}

/// Asks for a reason or a confirmation if needed, and otherwise goes ahead.
async fn first_step(
    press: &Press<'_>,
    desk: &Desk<'_>,
    ticket: &Ticket,
    act: Act,
) -> Result<(), Error> {
    let name = act.name();
    let option = desk.option(ticket);
    let id = format!("t:do:{name}:{}", ticket.id);
    if button_style(option, &format!("button_{name}")).asks_reason {
        let input = CreateInputText::new(InputTextStyle::Paragraph, "Reason", "reason")
            .required(false)
            .max_length(400);
        let title = format!("{}{} ticket", name[..1].to_uppercase(), &name[1..]);
        return press.ask(id, &title, vec![input]).await;
    }
    if act == Act::Delete {
        let button = CreateButton::new(id)
            .label("Delete")
            .style(ButtonStyle::Danger);
        let embed = CreateEmbed::new()
            .title("Delete this ticket?")
            .color(BLUE)
            .description("The channel is removed. Its transcript is kept.");
        let rows = vec![CreateActionRow::Buttons(vec![button])];
        return press.show((embed, rows)).await;
    }
    finish(press, desk, ticket, act).await
}

async fn finish(
    press: &Press<'_>,
    desk: &Desk<'_>,
    ticket: &Ticket,
    act: Act,
) -> Result<(), Error> {
    let member = press
        .member()
        .ok_or_else(|| notice("This only works in the server."))?;
    act.check(desk, ticket, member)?;
    press.defer().await?;
    let reason = press.typed("reason").unwrap_or_default().trim();
    let text = act.run(desk, ticket, member, reason).await?;
    answer(press, text).await;
    Ok(())
}

/// The action is done by now, so a failed answer isn't worth an error message. It's
/// expected when the ticket's channel is already gone.
async fn answer(press: &Press<'_>, text: String) {
    if let Err(err) = press.finish(text).await {
        warn!(?err, "failed to answer a ticket button");
    }
}

async fn manage(
    press: &Press<'_>,
    desk: &Desk<'_>,
    ticket: &Ticket,
    action: &str,
) -> Result<(), Error> {
    match action {
        "move" => press.show(move_view(desk, ticket)?).await,
        "to" => {
            let picked = press.picked();
            let option = picked.first().and_then(|id| id.parse().ok());
            let option = option
                .and_then(|id| desk.config.get(id))
                .filter(|item| item.kind == Kind::Option)
                .ok_or_else(|| notice("That option doesn't exist anymore."))?;
            press.defer().await?;
            let who = Some(press.user().id);
            let text = desk.move_to(ticket, option, who, "", false).await?;
            answer(press, text).await;
            Ok(())
        }
        "access" => press.show(access_view(ticket)).await,
        _ => {
            let is_role = action == "roles";
            let other = if is_role { 'u' } else { 'r' };
            let kept = ticket.allowed.split_whitespace();
            let mut allowed: Vec<_> = kept
                .filter(|entry| entry.starts_with(other))
                .map(str::to_owned)
                .collect();
            let ids = press.picked().into_iter();
            let ids = ids.filter_map(|id| id.parse::<u64>().ok());
            allowed.extend(ids.map(|id| mark(id, is_role)));
            press.defer().await?;
            desk.set_allowed(ticket, &allowed).await?;
            answer(press, "Access updated.".to_owned()).await;
            Ok(())
        }
    }
}

/// Options this ticket can move to. Those on its own panel come first.
fn move_view(desk: &Desk<'_>, ticket: &Ticket) -> Result<View, Error> {
    let mut options: Vec<_> = desk
        .config
        .all(Kind::Option)
        .filter(|option| option.id != ticket.option_id)
        .collect();
    options.sort_by_key(|option| option.parent_id != Some(ticket.panel_id));
    if options.is_empty() {
        return Err(notice("There's no other option to move this ticket to."));
    }
    let choices = options.iter().take(25).map(|option| {
        let choice = CreateSelectMenuOption::new(&option.name, option.id.to_string());
        let panel = desk.config.panel(option.parent_id.unwrap_or_default());
        choice.description(&panel.name)
    });
    let kind = Menu::String {
        options: choices.collect(),
    };
    let menu = CreateSelectMenu::new(format!("t:to:{}", ticket.id), kind).placeholder("Move to");
    let mut embed = CreateEmbed::new().title("Move this ticket").color(BLUE);
    if options.len() > 25 {
        embed = embed.description("Use `/tickets move` to search through every option.");
    }
    Ok((embed, vec![CreateActionRow::SelectMenu(menu)]))
}

fn access_view(ticket: &Ticket) -> View {
    let users = Menu::User {
        default_users: Some(ticket.allowed_users()),
    };
    let menu = |action: &str, kind, text: &str| {
        let menu = CreateSelectMenu::new(format!("t:{action}:{}", ticket.id), kind);
        CreateActionRow::SelectMenu(menu.placeholder(text).min_values(0).max_values(25))
    };
    let mut rows = vec![menu("users", users, "Members")];
    if !ticket.is_thread {
        let roles = Menu::Role {
            default_roles: Some(ticket.allowed_roles()),
        };
        rows.push(menu("roles", roles, "Roles"));
    }
    let embed = CreateEmbed::new()
        .title("Who else can use this ticket")
        .color(BLUE)
        .description("Staff and the creator always can. Your choice saves when the menu closes.");
    (embed, rows)
}

/// The ticket being rated, if it's the presser's and it isn't too late.
async fn to_rate(press: &Press<'_>, ticket: i64) -> Result<Ticket, Error> {
    let ticket = press.data.db.ticket(ticket).await?;
    let ticket = ticket
        .filter(|ticket| ticket.author() == press.user().id)
        .ok_or_else(|| notice("That ticket isn't yours."))?;
    let asked_at = ticket.rating_asked_at.unwrap_or(0);
    if duration::now() - asked_at > RATE_WITHIN_SECS {
        return Err(notice("It's too late to rate this ticket."));
    }
    Ok(ticket)
}

async fn rate(press: &Press<'_>, ticket: i64, stars: i64) -> Result<(), Error> {
    let ticket = to_rate(press, ticket).await?;
    if ticket.rating.is_some() || !(1..=5).contains(&stars) {
        return Err(notice("You've already rated this ticket."));
    }
    if !press.is_modal() {
        let label = "Anything to add?";
        let input = CreateInputText::new(InputTextStyle::Paragraph, label, "comment")
            .required(false)
            .max_length(500);
        let id = format!("t:comment:{}:{stars}", ticket.id);
        let title = format!("Your rating: {stars} of 5");
        return press.ask(id, &title, vec![input]).await;
    }
    let comment = press.typed("comment").unwrap_or_default().trim();
    let db = &press.data.db;
    if !db.rate_ticket(ticket.id, stars, comment).await? {
        return Err(notice("You've already rated this ticket."));
    }

    let desk = Desk::new(press.ctx, press.data).await?;
    let helpers = helpers(&desk, &ticket).await?;
    let mut embed = CreateEmbed::new()
        .title("Thanks for your rating")
        .color(BLUE);
    let mut rows = Vec::new();
    if let [only] = helpers[..] {
        db.credit_ticket_staff(ticket.id, only).await?;
    } else if !helpers.is_empty() {
        embed = embed.description("Who helped you most?");
        let mut options = Vec::new();
        for helper in helpers.iter().take(25) {
            let name = match helper.to_user(press.ctx).await {
                Ok(user) => user.display_name().to_owned(),
                Err(_) => continue,
            };
            options.push(CreateSelectMenuOption::new(name, helper.to_string()));
        }
        if !options.is_empty() {
            let id = format!("t:credit:{}", ticket.id);
            let menu = CreateSelectMenu::new(id, Menu::String { options });
            rows.push(CreateActionRow::SelectMenu(
                menu.placeholder("Staff member"),
            ));
        }
    }
    press.update((embed, rows)).await?;
    desk.log(&ticket, None).await;
    Ok(())
}

/// Who worked on a ticket. The claimer alone, if there is one.
async fn helpers(desk: &Desk<'_>, ticket: &Ticket) -> Result<Vec<UserId>, Error> {
    if let Some(claimer) = ticket.claimer() {
        return Ok(vec![claimer]);
    }
    let events = desk.data.db.ticket_events(ticket.id).await?;
    let mut all: Vec<_> = events.iter().filter_map(|event| event.user()).collect();
    all.extend(ticket.first_reply_by());
    all.retain(|user| *user != ticket.author());
    all.sort();
    all.dedup();
    Ok(all)
}

async fn credit(press: &Press<'_>, ticket: i64) -> Result<(), Error> {
    let ticket = to_rate(press, ticket).await?;
    let desk = Desk::new(press.ctx, press.data).await?;
    let picked = press.picked();
    let helpers = helpers(&desk, &ticket).await?;
    let staff = helpers
        .into_iter()
        .find(|helper| picked.contains(&helper.to_string()))
        .ok_or_else(|| notice("Choose someone from the list."))?;
    press.data.db.credit_ticket_staff(ticket.id, staff).await?;
    let embed = CreateEmbed::new()
        .title("Thanks for your rating")
        .color(BLUE);
    press.update((embed, Vec::new())).await?;
    desk.log(&ticket, None).await;
    Ok(())
}

/// The sections of the stats page, for checking a button's ID.
pub fn is_section(name: &str) -> bool {
    stats::SECTIONS.iter().any(|(key, _)| *key == name)
}
