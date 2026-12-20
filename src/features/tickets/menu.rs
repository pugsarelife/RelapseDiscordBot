//! The editor for panels, options, forms and profiles. Every page is built from
//! `schema.rs`, and every change is saved right away.

use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, ChannelType, CreateActionRow, CreateButton, CreateEmbed, CreateInputText,
    CreateSelectMenu, CreateSelectMenuKind as Menu, CreateSelectMenuOption, InputTextStyle,
    PermissionOverwrite, PermissionOverwriteType as Who, Permissions, RoleId,
};

use super::desk::{Desk, build, button_style, emoji, make_button};
use super::open::choices;
use super::press::{Press, View};
use super::schema::{COLORS, Input, Kind, PICKERS, Setting};
use super::store::{Item, Ticket};
use super::{hours, vars};
use crate::modlog::BLUE;
use crate::notice::notice;
use crate::ranks::Rank;
use crate::{Error, duration};

const MAX_PANELS: usize = 15;
const MAX_FORMS: usize = 25;
/// Menus and shown text sit in a message with room for this many menus.
const MAX_PICKERS: usize = 4;

fn button(id: impl Into<String>, label: &str) -> CreateButton {
    CreateButton::new(id)
        .label(label)
        .style(ButtonStyle::Secondary)
}

fn menu(id: String, placeholder: &str, options: Vec<CreateSelectMenuOption>) -> CreateActionRow {
    let menu = CreateSelectMenu::new(id, Menu::String { options });
    CreateActionRow::SelectMenu(menu.placeholder(placeholder))
}

fn short(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let start: String = text.chars().take(max - 1).collect();
    format!("{start}…")
}

/// The list of panels or forms.
pub fn list(desk: &Desk<'_>, kind: Kind) -> View {
    let items: Vec<_> = desk.config.all(kind).collect();
    let (title, empty, new) = match kind {
        Kind::Form => (
            "Ticket forms",
            "There are no forms yet. A form asks members questions before their ticket opens.",
            "New form",
        ),
        _ => (
            "Ticket panels",
            "There are no panels yet. A panel is the message members open tickets from.",
            "New panel",
        ),
    };
    let lines = items.iter().map(|item| {
        let count = desk.config.children(item.id).count();
        match kind {
            Kind::Form => {
                let id = item.id.to_string();
                let all = desk.config.all(Kind::Option);
                let used = all.filter(|option| option.get("form") == id).count();
                format!(
                    "**{}**: {count} question(s), used by {used} option(s)",
                    item.name
                )
            }
            _ => {
                let place = item
                    .channel("channel")
                    .map_or("no channel yet".to_owned(), |id| format!("<#{id}>"));
                format!("**{}**: {place}, {count} option(s)", item.name)
            }
        }
    });
    let text = match items.is_empty() {
        true => empty.to_owned(),
        false => lines.collect::<Vec<_>>().join("\n"),
    };
    let embed = CreateEmbed::new()
        .title(title)
        .color(BLUE)
        .description(text);

    let mut rows = Vec::new();
    if !items.is_empty() {
        let options = items
            .iter()
            .map(|item| CreateSelectMenuOption::new(short(&item.name, 100), item.id.to_string()));
        let id = format!("t:child:{}", kind.name());
        rows.push(menu(id, "Open", options.collect()));
    }
    let mut buttons =
        vec![button(format!("t:new:{}:0", kind.name()), new).style(ButtonStyle::Primary)];
    if kind == Kind::Form {
        buttons.push(button("t:list:panel", "Panels"));
    } else {
        buttons.push(button("t:list:form", "Forms"));
        buttons.push(button("t:card:0:0", "Server-wide settings"));
    }
    rows.push(CreateActionRow::Buttons(buttons));
    (embed, rows)
}

/// What a setting is set to, in words.
fn shown(desk: &Desk<'_>, item: &Item, setting: &Setting) -> String {
    let value = item.get(setting.key);
    let label = |all: &[(&str, &str)], value: &str| {
        let found = all.iter().find(|(key, _)| *key == value);
        found.map_or(value, |(_, label)| label).to_owned()
    };
    match setting.input {
        Input::Toggle => if value == "on" { "On" } else { "Off" }.to_owned(),
        Input::Roles => {
            let roles = item.roles(setting.key);
            let list: Vec<_> = roles.iter().map(|role| format!("<@&{role}>")).collect();
            if list.is_empty() {
                "None".to_owned()
            } else {
                list.join(" ")
            }
        }
        Input::Category | Input::TextChannel | Input::Log => item
            .channel(setting.key)
            .map_or("Not set".to_owned(), |id| format!("<#{id}>")),
        Input::Time(..) => match value.parse() {
            Ok(0) => "Right away".to_owned(),
            Ok(secs) => duration::format(secs),
            Err(_) => "Off".to_owned(),
        },
        Input::One(all) => label(all, value),
        Input::Many(all) => {
            let list: Vec<_> = value.split_whitespace().map(|v| label(all, v)).collect();
            if list.is_empty() {
                "None".to_owned()
            } else {
                list.join(", ")
            }
        }
        Input::Message => match item.saved(setting) {
            Some(text) => short(&text.replace('\n', " "), 60),
            None if setting.default.is_empty() => "Not set".to_owned(),
            None => "Default".to_owned(),
        },
        Input::Button => {
            let style = button_style(item, setting.key);
            let mut text = format!("{} {}", style.emoji, style.label);
            text.push_str(&format!(", {}", style.color));
            if style.asks_reason {
                text.push_str(", asks for a reason");
            }
            if !style.is_shown {
                text.push_str(", hidden");
            }
            text.trim().to_owned()
        }
        Input::Form => desk
            .config
            .get(item.number(setting.key))
            .filter(|form| form.kind == Kind::Form)
            .map_or("None".to_owned(), |form| form.name.clone()),
        Input::Hours if value.is_empty() => "Always open".to_owned(),
        Input::Choices => format!("{} choice(s)", choices(value).len()),
        _ if value.is_empty() => "Not set".to_owned(),
        _ => short(&value.replace('\n', "; "), 100),
    }
}

/// One item's page: the settings of a group, and the one being changed.
pub fn card(desk: &Desk<'_>, item: &Item, group: usize, editing: Option<usize>) -> View {
    let groups = item.kind.groups();
    let group = group.min(groups.len() - 1);
    let settings = groups[group].settings;

    let lines = settings
        .iter()
        .map(|setting| format!("**{}:** {}", setting.name, shown(desk, item, setting)));
    let mut text = lines.collect::<Vec<_>>().join("\n");
    let children: Vec<_> = desk.config.children(item.id).collect();
    if let Some((kind, _)) = item.kind.child()
        && group == 0
        && item.id != 0
    {
        let names = children.iter().map(|child| child.name.as_str());
        let names = names.collect::<Vec<_>>().join(", ");
        let what = match kind {
            Kind::Field => "Questions",
            _ => "Options",
        };
        let names = if names.is_empty() { "None yet" } else { &names };
        text.push_str(&format!("\n**{what}:** {names}"));
    }
    let title = match item.kind {
        Kind::Global => "Ticket settings".to_owned(),
        Kind::Profile => "Staff profile".to_owned(),
        kind => {
            let word = match kind {
                Kind::Panel => "Panel",
                Kind::Option => "Option",
                Kind::Form => "Form",
                _ => "Question",
            };
            format!("{word}: {}", item.name)
        }
    };
    let mut embed = CreateEmbed::new()
        .title(short(&title, 256))
        .color(BLUE)
        .description(short(&text, 4000))
        .footer(serenity::CreateEmbedFooter::new(match item.kind {
            Kind::Panel | Kind::Option => {
                "Changes save right away. Press Update panel on the panel's page to refresh how it looks."
            }
            _ => "Changes save right away.",
        }));
    if item.kind == Kind::Profile {
        embed = embed.field("Staff member", format!("<@{}>", item.name), false);
    }
    if let Some(setting) = editing.and_then(|index| settings.get(index)) {
        let hint = match setting.hint {
            "" => "Choose below.",
            hint => hint,
        };
        embed = embed.field(setting.name, hint, false);
    }

    let mut rows = Vec::new();
    if groups.len() > 1 {
        let pages = groups.iter().enumerate().map(|(index, page)| {
            CreateSelectMenuOption::new(page.name, index.to_string())
                .default_selection(index == group)
        });
        rows.push(menu(
            format!("t:group:{}", item.id),
            "Page",
            pages.collect(),
        ));
    } else if !children.is_empty() {
        rows.push(child_menu(item, &children));
    }
    let options = settings.iter().enumerate().map(|(index, setting)| {
        let option = CreateSelectMenuOption::new(setting.name, index.to_string())
            .default_selection(editing == Some(index));
        if setting.hint.is_empty() || setting.hint.chars().count() > 100 {
            option
        } else {
            option.description(setting.hint.replace('`', ""))
        }
    });
    rows.push(menu(
        format!("t:edit:{}:{group}", item.id),
        "Change a setting",
        options.collect(),
    ));

    let control = editing.and_then(|index| {
        let setting = settings.get(index)?;
        let id = format!("t:save:{}:{group}:{index}", item.id);
        control(desk, item, setting, id)
    });
    if let Some(control) = control {
        rows.push(control);
    } else if groups.len() > 1 && !children.is_empty() && group == 0 {
        rows.push(child_menu(item, &children));
    } else {
        let messages = settings.iter().enumerate();
        let messages = messages.filter(|(_, setting)| {
            setting.input == Input::Message && !message_for(item, setting).is_empty()
        });
        let messages: Vec<_> = messages
            .map(|(index, setting)| CreateSelectMenuOption::new(setting.name, index.to_string()))
            .collect();
        if !messages.is_empty() {
            let id = format!("t:preview:{}:{group}", item.id);
            rows.push(menu(id, "Preview a message", messages));
        }
    }

    rows.push(CreateActionRow::Buttons(buttons(desk, item, &children)));
    let problems = thread_problems(desk, item);
    if !problems.is_empty() {
        let list = problems.iter().map(|problem| problem.describe());
        let list = list.collect::<Vec<_>>().join("\n");
        embed = embed.field(
            "The thread channel needs changes",
            short(&list, 1024),
            false,
        );
        let fix = button(format!("t:fix:{}", item.id), "Fix permissions");
        rows.push(CreateActionRow::Buttons(vec![
            fix.style(ButtonStyle::Primary),
        ]));
    }
    (embed, rows)
}

/// The text a message setting would send, if any.
fn message_for<'a>(item: &'a Item, setting: &Setting) -> &'a str {
    super::desk::message_text(item, setting.key)
}

fn child_menu(item: &Item, children: &[&Item]) -> CreateActionRow {
    let options = children
        .iter()
        .map(|child| CreateSelectMenuOption::new(short(&child.name, 100), child.id.to_string()));
    let text = match item.kind {
        Kind::Form => "Open a question",
        _ => "Open an option",
    };
    menu(format!("t:child:{}", item.id), text, options.collect())
}

fn buttons(desk: &Desk<'_>, item: &Item, children: &[&Item]) -> Vec<CreateButton> {
    let id = item.id;
    let back = match item.kind {
        Kind::Profile => None,
        Kind::Form => Some("t:list:form".to_owned()),
        Kind::Option | Kind::Field => Some(format!("t:card:{}:0", item.parent_id.unwrap_or(0))),
        _ => Some("t:list:panel".to_owned()),
    };
    let mut all: Vec<_> = back.map(|id| button(id, "Back")).into_iter().collect();
    let rename = button(format!("t:name:{id}"), "Rename");
    let remove = button(format!("t:drop:{id}"), "Remove").style(ButtonStyle::Danger);
    match item.kind {
        Kind::Panel => {
            let posted = item.channel("message_id").is_some();
            let post = if posted { "Update panel" } else { "Post panel" };
            all.push(button(format!("t:new:option:{id}"), "Add option"));
            all.push(
                button(format!("t:post:{id}"), post)
                    .style(ButtonStyle::Primary)
                    .disabled(children.is_empty()),
            );
            all.extend([rename, remove]);
        }
        Kind::Form => {
            all.push(button(format!("t:new:field:{id}"), "Add question"));
            all.extend([rename, remove]);
        }
        Kind::Option | Kind::Field => {
            let siblings = desk.config.children(item.parent_id.unwrap_or(0));
            let siblings: Vec<_> = siblings.map(|sibling| sibling.id).collect();
            let is_first = siblings.first() == Some(&id);
            let is_last = siblings.last() == Some(&id);
            all.push(button(format!("t:up:{id}"), "Move up").disabled(is_first));
            all.push(button(format!("t:down:{id}"), "Move down").disabled(is_last));
            all.extend([rename, remove]);
        }
        _ => {}
    }
    if all.is_empty() {
        all.push(button(format!("t:drop:{id}"), "Reset profile").style(ButtonStyle::Danger));
    }
    all
}

/// The menu for settings that are picked rather than typed.
fn control(desk: &Desk<'_>, item: &Item, setting: &Setting, id: String) -> Option<CreateActionRow> {
    let value = item.get(setting.key);
    let channel = |types: Vec<ChannelType>| Menu::Channel {
        channel_types: Some(types),
        default_channels: Some(item.channel(setting.key).into_iter().collect()),
    };
    let choice = |(key, label): &(&str, &str), on: bool| {
        CreateSelectMenuOption::new(*label, *key).default_selection(on)
    };
    let (kind, min, max) = match setting.input {
        Input::Roles => {
            let roles = item.roles(setting.key);
            let default_roles = Some(roles);
            (Menu::Role { default_roles }, 0, 25)
        }
        Input::Category => (channel(vec![ChannelType::Category]), 0, 1),
        Input::TextChannel => (channel(vec![ChannelType::Text]), 0, 1),
        Input::Log => {
            let types = vec![
                ChannelType::Text,
                ChannelType::PublicThread,
                ChannelType::PrivateThread,
            ];
            (channel(types), 0, 1)
        }
        Input::One(all) => {
            let options = all.iter().map(|one| choice(one, one.0 == value)).collect();
            (Menu::String { options }, 1, 1)
        }
        Input::Many(all) => {
            let options = all
                .iter()
                .map(|one| choice(one, item.has(setting.key, one.0)));
            let options = options.collect();
            (Menu::String { options }, 0, all.len() as u8)
        }
        Input::Form => {
            let mut options = vec![choice(&("0", "No form"), value.is_empty())];
            // Room for every form but the last next to "No form".
            options.extend(desk.config.all(Kind::Form).take(24).map(|form| {
                let id = form.id.to_string();
                let on = id == value;
                CreateSelectMenuOption::new(short(&form.name, 100), id).default_selection(on)
            }));
            (Menu::String { options }, 1, 1)
        }
        _ => return None,
    };
    let menu = CreateSelectMenu::new(id, kind)
        .placeholder(setting.name)
        .min_values(min)
        .max_values(max);
    Some(CreateActionRow::SelectMenu(menu))
}

/// Seconds in the form people type them, like `1d12h`.
fn compact(secs: u64) -> String {
    let mut left = secs;
    let mut out = String::new();
    for (size, unit) in [(86400, "d"), (3600, "h"), (60, "m"), (1, "s")] {
        if left >= size {
            out.push_str(&format!("{}{unit}", left / size));
            left %= size;
        }
    }
    if out.is_empty() { "0s".to_owned() } else { out }
}

/// The pop-up for settings that are typed.
fn inputs(item: &Item, setting: &Setting) -> Option<Vec<CreateInputText>> {
    let value = item.get(setting.key);
    let hint = short(&setting.hint.replace('`', ""), 100);
    let input = |style, value: &str, max: u16| {
        let mut input = CreateInputText::new(style, short(setting.name, 45), "value")
            .required(false)
            .max_length(max)
            .value(value.chars().take(max.into()).collect::<String>());
        if !hint.is_empty() {
            input = input.placeholder(&hint);
        }
        input
    };
    use InputTextStyle::{Paragraph, Short};
    let one = match setting.input {
        Input::Line(max) => input(Short, value, max),
        Input::Message | Input::Choices => input(Paragraph, value, 4000),
        Input::Hours => input(Paragraph, value, 500),
        Input::Time(..) => input(Short, &value.parse().map_or(String::new(), compact), 20),
        Input::Number(..) => input(Short, value, 5),
        Input::Emoji | Input::Timezone => input(Short, value, 60),
        Input::Button => {
            let style = button_style(item, setting.key);
            let yes_no = |yes: bool| if yes { "yes" } else { "no" };
            let field = |id: &str, name: &str, value: &str, max: u16| {
                CreateInputText::new(Short, name, id)
                    .value(value)
                    .max_length(max)
                    .required(id != "emoji")
            };
            let mut all = vec![
                field("label", "Text", style.label, 80),
                field("emoji", "Emoji", style.emoji, 60),
                field("color", "Color: blue, gray, green or red", style.color, 5),
            ];
            match setting.key {
                "button_keep" => {}
                "button_move" | "button_access" => {
                    all.push(field(
                        "shown",
                        "Show it: yes or no",
                        yes_no(style.is_shown),
                        3,
                    ));
                }
                _ => {
                    let asks = yes_no(style.asks_reason);
                    all.push(field("asks", "Ask for a reason: yes or no", asks, 3));
                }
            }
            return Some(all);
        }
        _ => return None,
    };
    Some(vec![one])
}

/// Checks a typed value. `None` means the default.
fn parse(setting: &Setting, text: &str) -> Result<Option<String>, Error> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let value = match setting.input {
        Input::Time(min, max) => {
            let secs = match text {
                "0" | "0s" => Some(0),
                text => duration::parse(text),
            };
            let range = format!(
                "Use a time like `10m` or `1d12h`, from {} to {}.",
                if min == 0 {
                    "0s".into()
                } else {
                    duration::format(min)
                },
                duration::format(max)
            );
            let secs = secs.filter(|secs| (min..=max).contains(secs));
            secs.ok_or_else(|| notice(range))?.to_string()
        }
        Input::Number(min, max) => {
            let number = text.parse::<i64>().ok();
            let number = number.filter(|number| (min..=max).contains(number));
            number
                .ok_or_else(|| notice(format!("Use a number from {min} to {max}.")))?
                .to_string()
        }
        Input::Emoji => check_emoji(text)?.to_owned(),
        Input::Hours => {
            hours::Hours::parse(text).ok_or_else(|| {
                notice("Write a line for each set of days, like `Mon-Fri 9:00-17:00`.")
            })?;
            text.to_owned()
        }
        Input::Timezone => {
            hours::zone(text).ok_or_else(|| {
                notice("I don't know that time zone. Use one like `America/New_York` or `Europe/Berlin`.")
            })?;
            text.to_owned()
        }
        // Variable names can't hold spaces or brackets.
        Input::Line(_) if setting.key == "key" => {
            let key = text.to_lowercase();
            key.replace(|c: char| !c.is_ascii_alphanumeric(), "_")
        }
        _ => text.to_owned(),
    };
    Ok(Some(value))
}

fn check_emoji(text: &str) -> Result<&str, Error> {
    let is_custom = text.starts_with('<') && emoji(text).is_some();
    let is_plain = text.chars().count() <= 10 && !text.chars().any(|c| c.is_ascii_alphabetic());
    if is_custom || (is_plain && !text.is_ascii()) {
        Ok(text)
    } else {
        Err(notice(
            "That isn't an emoji I can use. Paste the emoji itself, or type `\\` before a custom emoji in a channel and paste what it shows.",
        ))
    }
}

/// Reads the pop-up for a ticket button.
fn parse_button(press: &Press<'_>, item: &Item, setting: &Setting) -> Result<String, Error> {
    let old = button_style(item, setting.key);
    let typed = |id: &str| press.typed(id).unwrap_or_default().trim().to_lowercase();
    let label = press.typed("label").unwrap_or_default().replace('|', "");
    let label = label.trim();
    if label.is_empty() {
        return Err(notice("The button needs a text."));
    }
    let icon = press.typed("emoji").unwrap_or_default().trim();
    if !icon.is_empty() {
        check_emoji(icon)?;
    }
    let color = typed("color");
    if !COLORS.iter().any(|(name, _)| *name == color) {
        return Err(notice("The color can be `blue`, `gray`, `green` or `red`."));
    }
    let flag = |id: &str, old: bool| match typed(id).as_str() {
        "yes" => Ok("yes"),
        "no" => Ok("no"),
        "" => Ok(if old { "yes" } else { "no" }),
        _ => Err(notice("Answer with `yes` or `no`.")),
    };
    let (asks, shown) = (flag("asks", old.asks_reason)?, flag("shown", old.is_shown)?);
    Ok(format!("{label}|{icon}|{color}|{asks}|{shown}"))
}

/// Something a role can't do in an option's thread channel but needs to.
struct Problem {
    role: RoleId,
    missing: Permissions,
}

impl Problem {
    fn describe(&self) -> String {
        let names = self.missing.get_permission_names().join(", ");
        format!("<@&{}> is missing: {names}", self.role)
    }
}

fn thread_problems(desk: &Desk<'_>, option: &Item) -> Vec<Problem> {
    let Some(channel) = option
        .channel("thread_channel")
        .filter(|_| option.kind == Kind::Option && option.is_on("threads"))
    else {
        return Vec::new();
    };
    let Some(guild) = desk.ctx.cache.guild(desk.data.guild_id) else {
        return Vec::new();
    };
    let Some(channel) = guild.channels.get(&channel) else {
        return Vec::new();
    };
    let everyone = desk.data.guild_id.everyone_role();
    let allowed = |role: RoleId| {
        let base = |id| {
            guild
                .roles
                .get(&id)
                .map_or(Permissions::empty(), |r| r.permissions)
        };
        let mut can = base(everyone) | base(role);
        if can.administrator() {
            return Permissions::all();
        }
        for kind in [Who::Role(everyone), Who::Role(role)] {
            let found = channel
                .permission_overwrites
                .iter()
                .find(|o| o.kind == kind);
            if let Some(overwrite) = found {
                can = (can - overwrite.deny) | overwrite.allow;
            }
        }
        can
    };
    let team = desk.team(option);
    let talk = Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES_IN_THREADS;
    let manage = talk | Permissions::MANAGE_THREADS;
    let mut members = option.roles("required");
    if members.is_empty() {
        members.push(everyone);
    }
    let staff = team.handlers().iter().map(|role| (*role, manage));
    let rest = members
        .iter()
        .chain(&team.trainees)
        .map(|role| (*role, talk));
    let needed = staff.chain(rest).map(|(role, needed)| Problem {
        role,
        missing: needed - allowed(role),
    });
    needed
        .filter(|problem| !problem.missing.is_empty())
        .collect()
}

async fn fix_thread_channel(desk: &Desk<'_>, option: &Item) -> Result<(), Error> {
    let problems = thread_problems(desk, option);
    let Some(id) = option.channel("thread_channel") else {
        return Ok(());
    };
    let channels = desk.data.guild_id.channels(desk.ctx).await?;
    let channel = channels
        .get(&id)
        .ok_or_else(|| notice("That channel doesn't exist anymore."))?;
    for problem in problems {
        let kind = Who::Role(problem.role);
        let current = channel
            .permission_overwrites
            .iter()
            .find(|o| o.kind == kind);
        let (allow, deny) = current.map_or((Permissions::empty(), Permissions::empty()), |o| {
            (o.allow, o.deny)
        });
        let fixed = PermissionOverwrite {
            allow: allow | problem.missing,
            deny: deny - problem.missing,
            kind,
        };
        channel.create_permission(desk.ctx, fixed).await?;
    }
    Ok(())
}

/// Whether someone may change an item: administrators, and staff their own profile.
fn check_access(press: &Press<'_>, desk: &Desk<'_>, item: Option<&Item>) -> Result<(), Error> {
    let member = press
        .member()
        .ok_or_else(|| notice("This only works in the server."))?;
    let is_own = item.is_some_and(|item| {
        item.kind == Kind::Profile
            && item.name == member.user.id.get().to_string()
            && desk.config.global.is_on("profiles")
    });
    if is_own || desk.standing(member)?.rank >= Rank::Admin {
        Ok(())
    } else {
        Err(notice("Only administrators can change this."))
    }
}

/// Handles the editor's buttons, menus and pop-ups. Returns false if it isn't one.
pub async fn handle(press: &Press<'_>, action: &str, args: &[&str]) -> Result<bool, Error> {
    const ACTIONS: &[&str] = &[
        "list", "child", "card", "group", "edit", "save", "text", "preview", "new", "name", "up",
        "down", "drop", "dropped", "post", "fix",
    ];
    if !ACTIONS.contains(&action) {
        return Ok(false);
    }
    let desk = Desk::new(press.ctx, press.data).await?;
    let db = &press.data.db;
    let arg = |index: usize| args.get(index).copied().unwrap_or_default();
    let number = |index: usize| arg(index).parse::<usize>().unwrap_or(0);
    let picked = press.picked();
    let first = picked.first().map_or("", String::as_str);

    match action {
        "list" => {
            check_access(press, &desk, None)?;
            press.update(list(&desk, Kind::parse(arg(0)))).await?;
            return Ok(true);
        }
        "child" => {
            check_access(press, &desk, None)?;
            let item = find(&desk, first)?;
            press.update(card(&desk, item, 0, None)).await?;
            return Ok(true);
        }
        "new" => {
            check_access(press, &desk, None)?;
            add(press, &desk, Kind::parse(arg(0)), arg(1)).await?;
            return Ok(true);
        }
        _ => {}
    }

    let item = find(&desk, arg(0))?;
    check_access(press, &desk, Some(item))?;
    let group = number(1).min(item.kind.groups().len() - 1);
    let settings = item.kind.groups()[group].settings;
    match action {
        "card" => press.update(card(&desk, item, group, None)).await?,
        "group" => {
            let group = first.parse().unwrap_or(0);
            press.update(card(&desk, item, group, None)).await?;
        }
        "edit" => {
            let index = first.parse().unwrap_or(0);
            let setting: &Setting = settings
                .get(index)
                .ok_or_else(|| notice("That setting doesn't exist anymore."))?;
            if setting.input == Input::Toggle {
                let value = if item.is_on(setting.key) { "off" } else { "on" };
                db.set_ticket(item.id, setting.key, Some(value)).await?;
                let desk = Desk::new(press.ctx, press.data).await?;
                let item = find(&desk, arg(0))?;
                press.update(card(&desk, item, group, None)).await?;
            } else if let Some(inputs) = inputs(item, setting) {
                let id = format!("t:text:{}:{group}:{index}", item.id);
                press.ask(id, setting.name, inputs).await?;
            } else {
                press.update(card(&desk, item, group, Some(index))).await?;
            }
        }
        "save" | "text" => {
            let index = number(2);
            let setting = settings
                .get(index)
                .ok_or_else(|| notice("That setting doesn't exist anymore."))?;
            save(press, &desk, item, group, setting, &picked).await?;
        }
        "preview" => {
            let index = first.parse().unwrap_or(0);
            let setting: &Setting = settings
                .get(index)
                .ok_or_else(|| notice("That setting doesn't exist anymore."))?;
            preview(press, &desk, item, setting).await?;
        }
        "name" => match press.typed("value").map(str::trim) {
            Some("") => return Err(notice("It needs a name.")),
            Some(name) => {
                db.rename_ticket_item(item.id, name).await?;
                let desk = Desk::new(press.ctx, press.data).await?;
                let item = find(&desk, arg(0))?;
                press.update(card(&desk, item, 0, None)).await?;
            }
            None => {
                let input = name_input(item.kind).value(&item.name);
                press
                    .ask(format!("t:name:{}", item.id), "Rename", vec![input])
                    .await?;
            }
        },
        "up" | "down" => {
            let siblings = desk.config.children(item.parent_id.unwrap_or(0));
            let siblings: Vec<_> = siblings.map(|sibling| sibling.id).collect();
            let at = siblings.iter().position(|id| *id == item.id).unwrap_or(0);
            let other = if action == "up" {
                at.checked_sub(1)
            } else {
                Some(at + 1)
            };
            if let Some(other) = other.and_then(|index| siblings.get(index)) {
                db.swap_ticket_items(item.id, *other).await?;
            }
            let desk = Desk::new(press.ctx, press.data).await?;
            let item = find(&desk, arg(0))?;
            press.update(card(&desk, item, 0, None)).await?;
        }
        "drop" => press.update(confirm_drop(item)).await?,
        "dropped" => drop_item(press, &desk, item).await?,
        "post" => {
            press.defer().await?;
            let channel = desk.post_panel(item).await?;
            press
                .finish(format!("The panel is up to date in <#{channel}>."))
                .await?;
        }
        _ => {
            press.defer().await?;
            fix_thread_channel(&desk, item).await?;
            press
                .finish("Done. Open the page again to check for anything left.")
                .await?;
        }
    }
    Ok(true)
}

fn find<'a>(desk: &'a Desk<'_>, id: &str) -> Result<&'a Item, Error> {
    let item = id.parse().ok().and_then(|id| desk.config.get(id));
    item.ok_or_else(|| notice("That was removed. Open the menu again."))
}

fn name_input(kind: Kind) -> CreateInputText {
    let (label, max) = match kind {
        Kind::Option => ("Text on the button or dropdown", 80),
        Kind::Field => ("Question", 45),
        _ => ("Name", 80),
    };
    CreateInputText::new(InputTextStyle::Short, label, "value").max_length(max)
}

async fn add(press: &Press<'_>, desk: &Desk<'_>, kind: Kind, parent: &str) -> Result<(), Error> {
    let parent = match kind {
        Kind::Option | Kind::Field => Some(find(desk, parent)?),
        _ => None,
    };
    let (count, max) = match parent {
        Some(parent) => {
            let max = parent.kind.child().map_or(0, |(_, max)| max);
            (desk.config.children(parent.id).count(), max)
        }
        None if kind == Kind::Form => (desk.config.all(kind).count(), MAX_FORMS),
        None => (desk.config.all(kind).count(), MAX_PANELS),
    };
    if count >= max {
        return Err(notice(format!("There can be at most {max}.")));
    }
    let Some(name) = press.typed("value").map(str::trim) else {
        let title = match kind {
            Kind::Option => "New option",
            Kind::Field => "New question",
            Kind::Form => "New form",
            _ => "New panel",
        };
        let id = format!("t:new:{}:{}", kind.name(), parent.map_or(0, |p| p.id));
        return press.ask(id, title, vec![name_input(kind)]).await;
    };
    if name.is_empty() {
        return Err(notice("It needs a name."));
    }
    let db = &press.data.db;
    let id = db
        .add_ticket_item(kind, parent.map(|parent| parent.id), name)
        .await?;
    let desk = Desk::new(press.ctx, press.data).await?;
    let item = find(&desk, &id.to_string())?;
    press.update(card(&desk, item, 0, None)).await
}

async fn save(
    press: &Press<'_>,
    desk: &Desk<'_>,
    item: &Item,
    group: usize,
    setting: &Setting,
    picked: &[String],
) -> Result<(), Error> {
    let db = &press.data.db;
    let value = match setting.input {
        Input::Button => Some(parse_button(press, item, setting)?),
        Input::Roles => {
            // @everyone has the server's ID. It must never count as staff.
            let everyone = desk.data.guild_id.to_string();
            let roles = picked.iter().filter(|role| **role != everyone);
            Some(roles.cloned().collect::<Vec<_>>().join(" "))
        }
        Input::Form => Some(picked.concat()).filter(|id| id != "0"),
        _ if press.is_modal() => parse(setting, press.typed("value").unwrap_or_default())?,
        _ => Some(picked.join(" ")),
    };
    if setting.key == "type"
        && let Some(kind) = &value
        && PICKERS.contains(&kind.as_str())
    {
        let others = desk.config.children(item.parent_id.unwrap_or(0));
        let others = others.filter(|f| f.id != item.id && PICKERS.contains(&f.get("type")));
        if others.count() >= MAX_PICKERS {
            return Err(notice(format!(
                "A form can have at most {MAX_PICKERS} questions answered from a menu."
            )));
        }
    }
    let old = item.saved(setting).map(str::to_owned);
    db.set_ticket(item.id, setting.key, value.as_deref())
        .await?;
    let new_desk = Desk::new(press.ctx, press.data).await?;
    let id = item.id.to_string();
    let new_item = find(&new_desk, &id)?;
    press.update(card(&new_desk, new_item, group, None)).await?;

    // Discord refuses a whole message over one unknown emoji, so try it out now rather
    // than when a member opens a ticket.
    let sample = match setting.input {
        Input::Button => make_button(new_item, setting.key, "t:none".into()),
        Input::Emoji if value.is_some() => {
            let icon = emoji(new_item.get(setting.key));
            let button = button("t:none", "Example");
            icon.map_or(button.clone(), |icon| button.emoji(icon))
        }
        _ => return Ok(()),
    };
    let rows = vec![CreateActionRow::Buttons(vec![sample.disabled(true)])];
    if press.follow_up("It looks like this:", rows).await.is_err() {
        db.set_ticket(item.id, setting.key, old.as_deref()).await?;
        press.edit(card(desk, item, group, None)).await?;
        return Err(notice(
            "Discord didn't accept that emoji, so nothing was changed.",
        ));
    }
    Ok(())
}

async fn preview(
    press: &Press<'_>,
    desk: &Desk<'_>,
    item: &Item,
    setting: &Setting,
) -> Result<(), Error> {
    // Panels and profiles have no option of their own, so use any that fits.
    let option = match item.kind {
        Kind::Option => Some(item),
        Kind::Panel => desk.config.children(item.id).next(),
        _ => desk.config.all(Kind::Option).next(),
    };
    let example = Ticket::example(option, press.user().id, duration::now());
    let mut vars = desk.vars(&example).await?;
    vars::for_log(desk.data, &desk.config, &example, &mut vars).await?;
    vars::fill_example(&mut vars);
    let out = super::template::render(message_for(item, setting), &vars);
    if build(item, setting.key, &vars, false).is_none() {
        return Err(notice("This message is empty, so nothing would be sent."));
    }
    press.show_message(&out.text(), out.embed()).await
}

fn confirm_drop(item: &Item) -> View {
    let text = match item.kind {
        Kind::Panel => {
            "Its options and settings are removed too. Open tickets stay, but lose their settings."
        }
        Kind::Option => "Its settings are removed too. Open tickets stay, but lose their settings.",
        Kind::Form => "Its questions are removed too. Options that use it open without a form.",
        Kind::Profile => "The options' own settings are used again.",
        _ => "Answers in existing tickets stay.",
    };
    let name = match item.kind {
        Kind::Profile => "this profile",
        _ => &item.name,
    };
    let embed = CreateEmbed::new()
        .title(short(&format!("Remove {name}?"), 256))
        .color(BLUE)
        .description(format!("{text} This can't be undone."));
    let yes = button(format!("t:dropped:{}", item.id), "Remove").style(ButtonStyle::Danger);
    let no = button(format!("t:card:{}:0", item.id), "Cancel");
    (embed, vec![CreateActionRow::Buttons(vec![yes, no])])
}

async fn drop_item(press: &Press<'_>, desk: &Desk<'_>, item: &Item) -> Result<(), Error> {
    if let Some((channel, message)) = item
        .channel("posted_in")
        .zip(item.channel("message_id"))
        .filter(|_| item.kind == Kind::Panel)
    {
        let message = serenity::MessageId::new(message.get());
        // It may be gone already, and the panel is removed either way.
        let _ = channel.delete_message(press.ctx, message).await;
    }
    press.data.db.remove_ticket_item(item.id).await?;
    let new_desk = Desk::new(press.ctx, press.data).await?;
    let view = match item.parent_id.and_then(|id| new_desk.config.get(id)) {
        Some(parent) => card(&new_desk, parent, 0, None),
        None if item.kind == Kind::Form => list(&new_desk, Kind::Form),
        None if item.kind == Kind::Profile => {
            let embed = CreateEmbed::new()
                .title("Profile reset")
                .color(BLUE)
                .description("Run `/tickets profile` to make a new one.");
            (embed, Vec::new())
        }
        None => list(&new_desk, Kind::Panel),
    };
    let _ = desk;
    press.update(view).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::tickets::schema::find as setting;

    fn check(kind: Kind, key: &str, text: &str) -> Option<String> {
        parse(setting(kind, key).unwrap(), text).unwrap_or(Some("refused".into()))
    }

    #[test]
    fn typed_settings_are_checked() {
        let time = |text| check(Kind::Option, "auto_delete", text);
        assert_eq!(time("0s").as_deref(), Some("0"));
        assert_eq!(time("1d").as_deref(), Some("86400"));
        assert_eq!(time("").as_deref(), None);
        assert_eq!(time("90d").as_deref(), Some("refused"));
        assert_eq!(time("soon").as_deref(), Some("refused"));
        let limit = |text| check(Kind::Panel, "limit", text);
        assert_eq!(limit("3").as_deref(), Some("3"));
        assert_eq!(limit("11").as_deref(), Some("refused"));
        let emoji = |text| check(Kind::Option, "emoji", text);
        assert_eq!(emoji("🎫").as_deref(), Some("🎫"));
        assert_eq!(emoji("<:a:123>").as_deref(), Some("<:a:123>"));
        assert_eq!(emoji(":ticket:").as_deref(), Some("refused"));
        let key = check(Kind::Field, "key", "My {name}");
        assert_eq!(key.as_deref(), Some("my__name_"));
    }

    #[test]
    fn a_time_can_be_typed_the_way_it_is_shown() {
        for secs in [1, 90, 3600, 129_600, 2_592_000] {
            assert_eq!(duration::parse(&compact(secs)), Some(secs));
        }
        assert_eq!(compact(0), "0s");
    }
}
