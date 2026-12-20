//! Panels, forms and opening tickets.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use poise::serenity_prelude as serenity;
use serenity::{
    ChannelId, CreateActionRow, CreateButton, CreateInputText, CreateSelectMenu,
    CreateSelectMenuKind as Menu, CreateSelectMenuOption, InputTextStyle, UserId,
};
use tracing::warn;

use super::access::{Team, overwrites};
use super::desk::{Desk, Outgoing, build, channel_name, color, emoji};
use super::hours::{Hours, zone};
use super::press::{Press, Source, View};
use super::schema::{DROPDOWN, Kind, PICKERS};
use super::store::{Item, NewTicket};
use super::vars::{self, Answer};
use crate::features::moderation::is_not_found;
use crate::modlog::BLUE;
use crate::notice::notice;
use crate::ranks::Rank;
use crate::{Error, duration};

/// Discord ends an unanswered form after 15 minutes.
const DRAFT_LIFETIME: Duration = Duration::from_secs(15 * 60);

/// When each answer was given, and what it was.
type DraftMap = HashMap<(UserId, i64), (Instant, Vec<String>)>;

/// Menu answers given so far, by member and field. They're sent one at a time.
#[derive(Default)]
pub struct Drafts(Mutex<DraftMap>);

impl Drafts {
    fn with<T>(&self, run: impl FnOnce(&mut DraftMap) -> T) -> T {
        let mut all = self.0.lock().unwrap_or_else(|err| err.into_inner());
        all.retain(|_, (at, _)| at.elapsed() < DRAFT_LIFETIME);
        run(&mut all)
    }

    pub fn save(&self, user: UserId, field: i64, values: Vec<String>) {
        self.with(|all| all.insert((user, field), (Instant::now(), values)));
    }

    fn get(&self, user: UserId, field: i64) -> Vec<String> {
        self.with(|all| all.get(&(user, field)).map(|draft| draft.1.clone()))
            .unwrap_or_default()
    }

    fn clear(&self, user: UserId) {
        self.with(|all| all.retain(|(owner, _), _| *owner != user));
    }
}

impl Desk<'_> {
    /// Posts a panel, or updates it if it's still where it was.
    pub async fn post_panel(&self, panel: &Item) -> Result<ChannelId, Error> {
        let channel = panel
            .channel("channel")
            .ok_or_else(|| notice("Choose a channel for the panel first."))?;
        let options: Vec<_> = self.config.children(panel.id).collect();
        if options.is_empty() {
            return Err(notice("Add an option to the panel first."));
        }
        let rows = panel_rows(panel, &options);
        // The panel isn't about anyone, so people variables use the bot.
        let bot = self.ctx.cache.current_user().id;
        let vars = vars::for_option(
            self.ctx,
            self.data,
            &self.config,
            options.first().copied(),
            bot,
        )
        .await?;
        let message = panel.channel("message_id").map(ChannelId::get);
        let old = panel.channel("posted_in").zip(message);
        if let Some((old_channel, message)) = old {
            let message = serenity::MessageId::new(message);
            if old_channel == channel {
                let out =
                    super::template::render(super::desk::message_text(panel, "message"), &vars);
                let edit = serenity::EditMessage::new()
                    .content(out.text())
                    .embeds(out.embed().into_iter().collect())
                    .components(rows.clone());
                match channel.edit_message(self.ctx, message, edit).await {
                    Ok(_) => return Ok(channel),
                    Err(err) if is_not_found(&err) => {}
                    Err(err) => return Err(explain(err, channel)),
                }
            } else if let Err(err) = old_channel.delete_message(self.ctx, message).await {
                warn!(?err, "failed to remove a panel from its old channel");
            }
        }
        let message = build(panel, "message", &vars, true).unwrap_or_default();
        let sent = channel
            .send_message(self.ctx, message.components(rows))
            .await
            .map_err(|err| explain(err, channel))?;
        let db = &self.data.db;
        db.set_ticket(panel.id, "posted_in", Some(&channel.get().to_string()))
            .await?;
        db.set_ticket(panel.id, "message_id", Some(&sent.id.get().to_string()))
            .await?;
        Ok(channel)
    }
}

/// Discord's own error is about fields and codes, so say what can be done about it.
fn explain(err: serenity::Error, channel: ChannelId) -> Error {
    let serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(response)) = &err else {
        return err.into();
    };
    match response.status_code.as_u16() {
        403 => notice(format!(
            "I can't post in <#{channel}>. Let me view it, send messages and embed links there."
        )),
        400 => notice(
            "Discord refused the panel. Check that every emoji on it is a real emoji, and that pictures are working links.",
        ),
        _ => err.into(),
    }
}

fn panel_rows(panel: &Item, options: &[&Item]) -> Vec<CreateActionRow> {
    if panel.get("mode") == DROPDOWN {
        let choices = options.iter().map(|option| {
            let mut choice = CreateSelectMenuOption::new(&option.name, option.id.to_string());
            let description = option.get("description");
            if !description.is_empty() {
                choice = choice.description(description);
            }
            match emoji(option.get("emoji")) {
                Some(emoji) => choice.emoji(emoji),
                None => choice,
            }
        });
        let kind = Menu::String {
            options: choices.collect(),
        };
        let mut menu = CreateSelectMenu::new(format!("t:pick:{}", panel.id), kind);
        let placeholder = panel.get("placeholder");
        if !placeholder.is_empty() {
            menu = menu.placeholder(placeholder);
        }
        return vec![CreateActionRow::SelectMenu(menu)];
    }
    let buttons: Vec<_> = options
        .iter()
        .map(|option| {
            let button = CreateButton::new(format!("t:open:{}", option.id))
                .label(&option.name)
                .style(color(option.get("color")))
                .disabled(!option.is_on("enabled"));
            match emoji(option.get("emoji")) {
                Some(emoji) => button.emoji(emoji),
                None => button,
            }
        })
        .collect();
    let rows = buttons.chunks(5);
    rows.map(|row| CreateActionRow::Buttons(row.to_vec()))
        .collect()
}

/// Clears a panel's dropdown. Discord keeps the choice, and picking the same one again
/// would do nothing.
pub async fn reset_menu(press: &Press<'_>, panel: i64) {
    let Source::Component(component) = &press.source else {
        return;
    };
    let reset = async {
        let config = press.data.db.ticket_config().await?;
        let options: Vec<_> = config.children(panel).collect();
        let rows = panel_rows(config.panel(panel), &options);
        let edit = serenity::EditMessage::new().components(rows);
        let message = component.message.id;
        component
            .channel_id
            .edit_message(press.ctx, message, edit)
            .await?;
        Ok::<_, Error>(())
    };
    if let Err(err) = reset.await {
        warn!(?err, "failed to clear a panel's dropdown");
    }
}

/// The form of an option, unless it was removed.
fn form_of<'a>(desk: &'a Desk<'_>, option: &Item) -> Option<&'a Item> {
    let form = desk.config.get(option.number("form"));
    form.filter(|form| form.kind == Kind::Form)
}

fn is_picker(field: &Item) -> bool {
    PICKERS.contains(&field.get("type"))
}

/// Checks everything that could stop someone from opening a ticket.
async fn check(press: &Press<'_>, desk: &Desk<'_>, option: &Item) -> Result<(), Error> {
    let member = press
        .member()
        .ok_or_else(|| notice("This only works in the server."))?;
    let blacklist = desk.config.global.get("blacklist");
    let users = super::store::marked::<UserId>(blacklist, 'u');
    let roles = super::store::marked::<serenity::RoleId>(blacklist, 'r');
    if users.contains(&member.user.id) || roles.iter().any(|role| member.roles.contains(role)) {
        return Err(notice("You can't open tickets in this server."));
    }
    if !option.is_on("enabled") || form_of(desk, option).is_some_and(|form| !form.is_on("enabled"))
    {
        return Err(notice("This isn't available right now."));
    }
    let required = option.roles("required");
    let has = |role: &serenity::RoleId| member.roles.contains(role);
    let passes = match option.is_on("require_all") {
        _ if required.is_empty() => true,
        true => required.iter().all(has),
        false => required.iter().any(has),
    };
    let closed = option.is_on("hours_strict") && !is_open_now(desk, option);
    let refusal = match (passes, closed) {
        (false, _) => "required_message",
        (_, true) => "hours_message",
        _ => return Ok(()),
    };
    let author = member.user.id;
    let vars = vars::for_option(desk.ctx, desk.data, &desk.config, Some(option), author).await?;
    let out = super::template::render(super::desk::message_text(option, refusal), &vars);
    // Shown as plain text, since it's a short private answer.
    let title = out
        .title()
        .map_or(String::new(), |title| format!("**{title}**\n"));
    let text = format!("{title}{}", out.body.trim());
    let text: String = text.chars().take(2000).collect();
    Err(notice(if text.trim().is_empty() {
        "You can't open this ticket right now.".to_owned()
    } else {
        text
    }))
}

pub fn is_open_now(desk: &Desk<'_>, option: &Item) -> bool {
    let hours = Hours::parse(option.get("hours"));
    let zone = zone(desk.config.global.get("timezone"));
    let both = hours.zip(zone);
    both.is_none_or(|(hours, zone)| hours.is_open(duration::now(), &zone))
}

/// Someone chose an option on a panel.
pub async fn start(press: &Press<'_>, option: i64) -> Result<(), Error> {
    let desk = Desk::new(press.ctx, press.data).await?;
    let option = desk
        .config
        .get(option)
        .filter(|item| item.kind == Kind::Option)
        .ok_or_else(|| notice("This option doesn't exist anymore."))?;
    check(press, &desk, option).await?;

    let fields: Vec<_> = form_of(&desk, option)
        .map(|form| desk.config.children(form.id).collect())
        .unwrap_or_default();
    if fields.is_empty() {
        return create(press, &desk, option, &[]).await;
    }
    press.data.tickets.drafts.clear(press.user().id);
    if fields
        .iter()
        .any(|field| is_picker(field) || field.get("type") == "display")
    {
        let form = form_of(&desk, option).unwrap_or(option);
        press.show(picker_view(form, option, &fields)).await
    } else {
        ask_text(press, &desk, option, &fields).await
    }
}

/// The first step of a form with menus. Discord's pop-up forms only take text here, so
/// menus and shown text come before it.
pub fn picker_view(form: &Item, option: &Item, fields: &[&Item]) -> View {
    let title = match form.get("title") {
        "" => form.name.as_str(),
        title => title,
    };
    let mut embed = serenity::CreateEmbed::new().title(title).color(BLUE);
    let mut rows = Vec::new();
    for field in fields {
        if field.get("type") == "display" {
            let text: String = match field.get("text") {
                "" => "\u{200b}".to_owned(),
                text => text.chars().take(1024).collect(),
            };
            embed = embed.field(&field.name, text, false);
            continue;
        }
        if !is_picker(field) {
            continue;
        }
        let needed = if field.is_on("required") {
            "Required"
        } else {
            "Optional"
        };
        embed = embed.field(&field.name, needed, false);
        rows.push(CreateActionRow::SelectMenu(picker(field)));
    }
    let next = CreateButton::new(format!("t:next:{}", option.id)).label("Continue");
    rows.push(CreateActionRow::Buttons(vec![next]));
    (embed, rows)
}

fn picker(field: &Item) -> CreateSelectMenu {
    let choice = |text: &str| CreateSelectMenuOption::new(text, text);
    let kind = match field.get("type") {
        "role" => Menu::Role {
            default_roles: None,
        },
        "user" => Menu::User {
            default_users: None,
        },
        "channel" => Menu::Channel {
            channel_types: None,
            default_channels: None,
        },
        "checkbox" => Menu::String {
            options: vec![choice("Yes"), choice("No")],
        },
        _ => Menu::String {
            options: choices(field.get("choices"))
                .into_iter()
                .map(|(label, description)| match description {
                    Some(text) => choice(label).description(text),
                    None => choice(label),
                })
                .collect(),
        },
    };
    let placeholder = match field.get("placeholder") {
        "" => field.name.as_str(),
        text => text,
    };
    let (min, max) = picks(field);
    CreateSelectMenu::new(format!("t:draft:{}", field.id), kind)
        .placeholder(placeholder.chars().take(150).collect::<String>())
        .min_values(if field.is_on("required") { min } else { 0 })
        .max_values(max)
}

/// The fewest and most picks for a field, within what Discord allows.
fn picks(field: &Item) -> (u8, u8) {
    let available = match field.get("type") {
        "checkbox" => 1,
        "select" => choices(field.get("choices")).len().clamp(1, 25) as i64,
        _ => 25,
    };
    let max = field.number("max").clamp(1, available);
    (field.number("min").clamp(1, max) as u8, max as u8)
}

/// Reads a list field's choices: a label, and maybe a description after `|`.
pub fn choices(text: &str) -> Vec<(&str, Option<&str>)> {
    let lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let mut found: Vec<(&str, Option<&str>)> = Vec::new();
    for line in lines {
        let (label, description) = match line.split_once('|') {
            Some((label, text)) => (label.trim(), Some(text.trim()).filter(|t| !t.is_empty())),
            None => (line, None),
        };
        // Discord refuses menus with the same choice twice.
        if !label.is_empty() && !found.iter().any(|(other, _)| *other == label) {
            found.push((label, description));
        }
    }
    found.truncate(25);
    found
}

/// Opens the pop-up with the text questions.
async fn ask_text(
    press: &Press<'_>,
    desk: &Desk<'_>,
    option: &Item,
    fields: &[&Item],
) -> Result<(), Error> {
    let form = form_of(desk, option).unwrap_or(option);
    let title = match form.get("title") {
        "" => form.name.as_str(),
        title => title,
    };
    let inputs = fields.iter().filter(|field| is_text(field)).map(|field| {
        let style = match field.get("type") {
            "long" => InputTextStyle::Paragraph,
            _ => InputTextStyle::Short,
        };
        let max = match field.number("max") {
            0 => 1000,
            max => max.clamp(1, 4000),
        };
        let min = field.number("min").clamp(0, max);
        let label: String = field.name.chars().take(45).collect();
        let mut input = CreateInputText::new(style, label, field.id.to_string())
            .required(field.is_on("required"))
            .max_length(max as u16);
        if min > 0 {
            input = input.min_length(min as u16);
        }
        let placeholder = field.get("placeholder");
        if !placeholder.is_empty() {
            input = input.placeholder(placeholder);
        }
        input
    });
    let inputs = inputs.collect();
    press
        .ask(format!("t:form:{}", option.id), title, inputs)
        .await
}

fn is_text(field: &Item) -> bool {
    matches!(field.get("type"), "short" | "long")
}

/// Someone finished the menus, or sent the pop-up.
pub async fn proceed(press: &Press<'_>, option: i64) -> Result<(), Error> {
    let desk = Desk::new(press.ctx, press.data).await?;
    let option = desk
        .config
        .get(option)
        .filter(|item| item.kind == Kind::Option)
        .ok_or_else(|| notice("This option doesn't exist anymore."))?;
    check(press, &desk, option).await?;
    let fields: Vec<_> = form_of(&desk, option)
        .map(|form| desk.config.children(form.id).collect())
        .unwrap_or_default();

    let user = press.user().id;
    let mut answers = Vec::new();
    for (index, field) in fields.iter().enumerate() {
        let values = if is_picker(field) {
            press.data.tickets.drafts.get(user, field.id)
        } else if is_text(field) {
            let text = press.typed(&field.id.to_string()).unwrap_or_default();
            let text = text.trim();
            (!text.is_empty())
                .then(|| text.to_owned())
                .into_iter()
                .collect()
        } else {
            continue;
        };
        if is_picker(field) && field.is_on("required") && values.is_empty() {
            return Err(notice(format!("Answer **{}** first.", field.name)));
        }
        let key = match field.get("key") {
            "" => (index + 1).to_string(),
            key => key.to_owned(),
        };
        answers.push(Answer {
            key,
            label: field.name.clone(),
            kind: field.get("type").to_owned(),
            required: field.is_on("required"),
            values,
        });
    }
    if !press.is_modal() && fields.iter().any(|field| is_text(field)) {
        return ask_text(press, &desk, option, &fields).await;
    }
    create(press, &desk, option, &answers).await?;
    press.data.tickets.drafts.clear(user);
    Ok(())
}

/// Opens the ticket. Everything was checked just before.
async fn create(
    press: &Press<'_>,
    desk: &Desk<'_>,
    option: &Item,
    answers: &[Answer],
) -> Result<(), Error> {
    press.defer().await?;
    let channel = open(press, desk, option, answers).await?;
    press
        .finish(format!("Your ticket is open: <#{channel}>"))
        .await
}

async fn open(
    press: &Press<'_>,
    desk: &Desk<'_>,
    option: &Item,
    answers: &[Answer],
) -> Result<ChannelId, Error> {
    let member = press
        .member()
        .ok_or_else(|| notice("This only works in the server."))?;
    let panel = desk.config.panel(option.parent_id.unwrap_or_default());
    let viewer = desk.viewer(member, option)?;
    let is_staff = viewer.is_team() || desk.standing(member)?.rank >= Rank::Moderator;
    let limit = if panel.is_on("staff_bypass") && is_staff {
        i64::MAX
    } else {
        panel.number("limit").max(1)
    };
    open_for(desk, option, member.user.id, answers, limit).await
}

pub async fn open_for(
    desk: &Desk<'_>,
    option: &Item,
    author: UserId,
    answers: &[Answer],
    limit: i64,
) -> Result<ChannelId, Error> {
    let db = &desk.data.db;
    let panel = desk.config.panel(option.parent_id.unwrap_or_default());
    let new = NewTicket {
        panel_id: panel.id,
        option_id: option.id,
        label: &option.name,
        author,
        answers: &serde_json::to_string(answers)?,
        limit,
        now: duration::now(),
    };
    let Some(id) = db.open_ticket(new).await? else {
        return Err(notice(match limit {
            1 => "You already have an open ticket.".to_owned(),
            limit => format!("You already have {limit} open tickets."),
        }));
    };
    let (channel, is_thread) = match make_channel(desk, id).await {
        Ok(made) => made,
        Err(err) => {
            db.discard_ticket(id).await?;
            return Err(err);
        }
    };
    db.set_ticket_channel(id, channel, is_thread).await?;
    let ticket = desk.ticket(id).await?;
    if is_thread {
        desk.add_to_thread(channel, &desk.thread_people(&ticket))
            .await;
    }
    let vars = desk.vars(&ticket).await?;
    let out = Outgoing {
        item: option,
        key: "greeting",
        rows: desk.controls(&ticket),
    };
    if let Some(message) = desk.send(&ticket, out, &vars).await? {
        db.set_ticket_control(id, Some(message.id)).await?;
        if panel.is_on("pin")
            && let Err(err) = channel.pin(desk.ctx, message.id).await
        {
            warn!(?err, ticket = id, "failed to pin a ticket's first message");
        }
    }
    if !is_open_now(desk, option) {
        let out = Outgoing {
            item: option,
            key: "hours_message",
            rows: Vec::new(),
        };
        desk.send(&ticket, out, &vars).await?;
    }
    if let Some(message) = build(option, "greeting_dm", &vars, false)
        && let Ok(user) = author.to_user(desk.ctx).await
    {
        // Many people have DMs turned off, which is fine.
        let _ = user.direct_message(desk.ctx, message).await;
    }
    Ok(channel)
}

async fn make_channel(desk: &Desk<'_>, id: i64) -> Result<(ChannelId, bool), Error> {
    let ticket = desk.ticket(id).await?;
    let option = desk.option(&ticket);
    let vars = desk.vars(&ticket).await?;
    let mut name = channel_name(desk.name_template(&ticket), &vars);
    if name.is_empty() {
        name = format!("ticket-{id}");
    }
    if option.is_on("threads") {
        let parent = option.channel("thread_channel").ok_or_else(|| {
            notice(
                "This option isn't set up yet. Ask an administrator to choose its thread channel.",
            )
        })?;
        let thread = serenity::CreateThread::new(name)
            .kind(serenity::ChannelType::PrivateThread)
            .auto_archive_duration(serenity::AutoArchiveDuration::OneWeek)
            .invitable(false);
        let thread = parent.create_thread(desk.ctx, thread).await?;
        return Ok((thread.id, true));
    }
    let everyone = desk.data.guild_id.everyone_role();
    let bot = desk.ctx.cache.current_user().id;
    let team: Team = desk.team(option);
    let mut channel = serenity::CreateChannel::new(name)
        .permissions(overwrites(&ticket, option, &team, everyone, bot));
    if let Some(category) = desk.open_category(&ticket) {
        channel = channel.category(category);
    }
    let channel = desk.data.guild_id.create_channel(desk.ctx, channel).await?;
    Ok((channel.id, false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_are_read_once_each() {
        let text = "Billing | Payments\n\nOther\nBilling\n | no label\nLast |";
        assert_eq!(
            choices(text),
            [
                ("Billing", Some("Payments")),
                ("Other", None),
                ("Last", None)
            ]
        );
        let many: String = (0..40).map(|i| format!("{i}\n")).collect();
        assert_eq!(choices(&many).len(), 25);
    }

    #[test]
    fn drafts_belong_to_one_member() {
        let drafts = Drafts::default();
        let (one, two) = (UserId::new(1), UserId::new(2));
        drafts.save(one, 5, vec!["a".into()]);
        drafts.save(two, 5, vec!["b".into()]);
        drafts.clear(one);
        assert!(drafts.get(one, 5).is_empty());
        assert_eq!(drafts.get(two, 5), ["b"]);
    }
}
