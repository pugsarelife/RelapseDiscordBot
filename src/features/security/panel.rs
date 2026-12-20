//! The panels for every protection. Button IDs hold all that's needed to handle them, so
//! they keep working after a restart.

use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, ChannelType, CreateActionRow, CreateButton, CreateEmbed, CreateInputText,
    CreateSelectMenu, CreateSelectMenuKind as Menu, CreateSelectMenuOption, InputTextStyle, RoleId,
    UserId,
};

use super::antinuke::{ADMINS, TRUSTED, is_listed, mentions};
use super::antiraid::{self, INVITED};
use super::points;
use super::rules::{Group, Input, LIMIT, Module, Rule, SPECS, Setting, WINDOW, parse};
use crate::features::moderation::Sentence;
use crate::modlog::{self, BLUE};
use crate::notice::notice;
pub use crate::press::short;
use crate::press::{Press, View, button, menu};
use crate::ranks::{Rank, rank};
use crate::settings::{Settings, join_ids, parse_ids};
use crate::{Context, Data, Error, duration};

/// Checks that someone may change a panel's settings.
fn authorize(
    ctx: &serenity::Context,
    data: &Data,
    settings: &Settings,
    group: Group,
    user: UserId,
    roles: &[RoleId],
) -> Result<(), Error> {
    let guild = ctx.cache.guild(data.guild_id);
    let guild = guild.ok_or_else(|| notice("I'm still starting up. Try again in a moment."))?;
    let rank = rank(&guild, settings, user, roles);
    // A hacked or angry administrator must not be able to turn the antinuke off.
    if group == Group::Nuke {
        return match rank == Rank::Owner || is_listed(settings, ADMINS, user) {
            true => Ok(()),
            false => Err(notice(
                "Only the server owner, and who they chose with `/antinuke admin add`, can do this.",
            )),
        };
    }
    match rank >= Rank::Admin {
        true => Ok(()),
        false => Err(notice("Only administrators can use this command.")),
    }
}

pub async fn authorize_command(ctx: Context<'_>, group: Group) -> Result<Settings, Error> {
    let settings = ctx.data().db.settings().await?;
    let member = ctx
        .author_member()
        .await
        .ok_or_else(|| notice("This only works in the server."))?;
    let discord = ctx.serenity_context();
    let user = ctx.author().id;
    authorize(discord, ctx.data(), &settings, group, user, &member.roles)?;
    Ok(settings)
}

pub async fn open(ctx: Context<'_>, group: Group, module: Option<Module>) -> Result<(), Error> {
    let settings = authorize_command(ctx, group).await?;
    let (embed, rows) = match module {
        Some(module) => card(&Rule::load(&settings, module), None),
        None => overview(&settings, group),
    };
    ctx.send(poise::CreateReply::default().embed(embed).components(rows))
        .await?;
    Ok(())
}

pub fn calm_button() -> CreateButton {
    button("s:calm", "End raid mode").style(ButtonStyle::Danger)
}

/// What a protection does, in a few words.
pub fn summary(rule: &Rule) -> String {
    if rule.spec.has_switch && !rule.on {
        return "off".to_owned();
    }
    let mut parts = Vec::new();
    if rule.spec.has_switch {
        parts.push("on".to_owned());
    }
    if let Some(setting) = rule.spec.setting(LIMIT) {
        let mut limit = format!("{} {}", rule.get(LIMIT), setting.label.to_lowercase());
        if let Some(secs) = rule.secs(WINDOW) {
            limit.push_str(&format!(" within {}", duration::format(secs)));
        }
        parts.push(limit);
    }
    if rule.sentence() != Sentence::Nothing {
        parts.push(rule.sentence().title().to_lowercase());
    }
    match parts.is_empty() {
        true => "open to change".to_owned(),
        false => parts.join(", "),
    }
}

fn overview(settings: &Settings, group: Group) -> View {
    let all = SPECS.iter().filter(|spec| spec.group == group);
    let rules: Vec<_> = all.map(|spec| Rule::load(settings, spec.module)).collect();
    let lines = rules.iter().map(|rule| {
        let name = rule.spec.name;
        format!("**{name}:** {}", summary(rule))
    });
    let lines = lines.collect::<Vec<_>>().join("\n");
    let mut embed = CreateEmbed::new()
        .title(group.title())
        .color(BLUE)
        .description(format!("{}\n\n{lines}", group.about()));
    let options = rules
        .iter()
        .map(|rule| CreateSelectMenuOption::new(rule.spec.name, rule.spec.key));
    let mut rows = vec![menu("s:card".to_owned(), "Open", options.collect())];
    let people = |key| short(&mentions(&settings.users(key)), 1024);
    match group {
        Group::Nuke => {
            embed = embed
                .field("Whitelist", people(TRUSTED), false)
                .field("Can change this", people(ADMINS), false)
                .footer(serenity::CreateEmbedFooter::new(
                    "The server owner is always ignored, and can always change this.",
                ));
        }
        Group::Raid => {
            embed = embed.field(
                "Can join once without being checked",
                people(INVITED),
                false,
            );
            if let Some(raid) = antiraid::raid(settings) {
                let since = format!("Since <t:{}:R>", raid.since);
                embed = embed.field("The server is in raid mode", since, false);
                rows.push(CreateActionRow::Buttons(vec![calm_button()]));
            }
        }
        Group::Filter => {}
    }
    (embed, rows)
}

/// What a setting is set to, in words.
fn shown(rule: &Rule, setting: &Setting) -> String {
    let value = rule.get(setting.key);
    let list = |all: Vec<String>| match all.is_empty() {
        true => "None".to_owned(),
        false => all.join(" "),
    };
    match setting.input {
        Input::Toggle => if value == "on" { "On" } else { "Off" }.to_owned(),
        Input::Sentence(_) => rule.sentence().title().to_owned(),
        Input::Roles => {
            let roles: Vec<RoleId> = parse_ids(value);
            list(roles.iter().map(|role| format!("<@&{role}>")).collect())
        }
        Input::Channels(_) => {
            let channels: Vec<serenity::ChannelId> = parse_ids(value);
            list(channels.iter().map(|id| format!("<#{id}>")).collect())
        }
        Input::Time(_) => rule
            .secs(setting.key)
            .map_or("Not set".to_owned(), duration::format),
        Input::Many(all) => {
            let chosen = all.iter().filter(|(key, _)| rule.has(setting.key, key));
            let chosen: Vec<_> = chosen.map(|(_, label)| *label).collect();
            match chosen.is_empty() {
                true => "None".to_owned(),
                false => chosen.join(", "),
            }
        }
        Input::Lines(..) if value.is_empty() => "None".to_owned(),
        Input::Lines(..) => short(&value.replace('\n', ", "), 300),
        Input::Number(..) => value.to_owned(),
    }
}

/// One protection's page, and the setting that's being changed.
fn card(rule: &Rule, editing: Option<&Setting>) -> View {
    let spec = rule.spec;
    let mut lines = vec![spec.about.to_owned(), String::new()];
    if spec.has_switch {
        let state = if rule.on { "On" } else { "Off" };
        lines.push(format!("**This protection:** {state}"));
    }
    let settings = spec.settings.iter();
    lines.extend(settings.map(|s| format!("**{}:** {}", s.label, shown(rule, s))));
    let mut embed = CreateEmbed::new()
        .title(spec.name)
        .color(BLUE)
        .description(short(&lines.join("\n"), 4000))
        .footer(serenity::CreateEmbedFooter::new("Changes save right away."));
    if !rule.places.is_empty() {
        let places = rule.places.iter().map(|(channel, place)| {
            let state = if place.on { "on" } else { "off" };
            let own = place.values.iter().filter_map(|(key, value)| {
                let setting = spec.setting(key)?;
                let value = match setting.input {
                    Input::Time(_) => value.parse().map_or(String::new(), duration::format),
                    _ => value.clone(),
                };
                Some(format!(", {}: {value}", setting.label.to_lowercase()))
            });
            format!("<#{channel}>: {state}{}", own.collect::<String>())
        });
        let places = places.collect::<Vec<_>>().join("\n");
        embed = embed.field("Different in", short(&places, 1024), false);
    }
    if spec.module == Module::Points {
        let ladder = short(&points::ladder(rule), 1024);
        embed = embed.field("What happens", ladder, false);
    }

    let mut rows = Vec::new();
    if !spec.settings.is_empty() {
        let options = spec.settings.iter().map(|setting| {
            CreateSelectMenuOption::new(setting.label, setting.key)
                .description(setting.hint)
                .default_selection(editing.is_some_and(|editing| editing.key == setting.key))
        });
        let id = format!("s:edit:{}", spec.key);
        rows.push(menu(id, "Change a setting", options.collect()));
    }
    rows.extend(editing.and_then(|setting| control(rule, setting)));
    let mut buttons = vec![button(format!("s:list:{}", spec.group.key()), "Back")];
    if spec.has_switch {
        let (label, style) = match rule.on {
            true => ("Turn off", ButtonStyle::Danger),
            false => ("Turn on", ButtonStyle::Success),
        };
        // The wanted state is in the ID, so two quick presses don't undo each other.
        let wanted = if rule.on { "off" } else { "on" };
        buttons.push(button(format!("s:turn:{}:{wanted}", spec.key), label).style(style));
    }
    rows.push(CreateActionRow::Buttons(buttons));
    (embed, rows)
}

/// The menu for settings that are picked rather than typed.
fn control(rule: &Rule, setting: &Setting) -> Option<CreateActionRow> {
    let (kind, min, max) = match setting.input {
        Input::Sentence(choices) => {
            let options = choices.iter().map(|choice| {
                CreateSelectMenuOption::new(choice.title(), choice.key())
                    .default_selection(rule.sentence() == *choice)
            });
            let options = options.collect();
            (Menu::String { options }, 1, 1)
        }
        Input::Roles => {
            let default_roles = Some(parse_ids(rule.get(setting.key)));
            (Menu::Role { default_roles }, 0, 25)
        }
        Input::Channels(most) => {
            let mut types = vec![
                ChannelType::Text,
                ChannelType::News,
                ChannelType::Voice,
                ChannelType::Stage,
                ChannelType::Forum,
            ];
            // A category full of bait would be a mistake.
            if rule.spec.module != Module::Honeypot {
                types.push(ChannelType::Category);
            }
            let kind = Menu::Channel {
                channel_types: Some(types),
                default_channels: Some(parse_ids(rule.get(setting.key))),
            };
            (kind, 0, most)
        }
        Input::Many(choices) => {
            let options = choices.iter().map(|(key, label)| {
                CreateSelectMenuOption::new(*label, *key)
                    .default_selection(rule.has(setting.key, key))
            });
            let options = options.collect();
            (Menu::String { options }, 0, choices.len() as u8)
        }
        _ => return None,
    };
    let id = format!("s:save:{}:{}", rule.spec.key, setting.key);
    let menu = CreateSelectMenu::new(id, kind)
        .placeholder(setting.label)
        .min_values(min)
        .max_values(max);
    Some(CreateActionRow::SelectMenu(menu))
}

/// The form for settings that are typed.
async fn ask(press: &Press<'_>, rule: &Rule, setting: &Setting) -> Result<(), Error> {
    let value = rule.get(setting.key);
    let (style, value, max) = match setting.input {
        Input::Lines(..) => (InputTextStyle::Paragraph, value.to_owned(), 4000),
        Input::Time(_) => {
            let secs = rule.secs(setting.key);
            let value = secs.map_or(String::new(), duration::compact);
            (InputTextStyle::Short, value, 20)
        }
        _ => (InputTextStyle::Short, value.to_owned(), 5),
    };
    let input = CreateInputText::new(style, setting.label, "value")
        .placeholder(setting.hint)
        .required(false)
        .max_length(max)
        .value(value);
    let id = format!("s:save:{}:{}", rule.spec.key, setting.key);
    press.ask(id, rule.spec.name, vec![input]).await
}

/// Handles anything pressed, picked or submitted on a panel.
pub async fn handle(press: &Press<'_>, id: &str) -> Result<(), Error> {
    let data = press.data;
    let settings = data.db.settings().await?;
    let user = press.user().id;
    let roles = press.member().map_or(&[][..], |member| &member.roles);
    let may = |group| authorize(press.ctx, data, &settings, group, user, roles);
    let parts: Vec<_> = id.split(':').collect();
    match parts[..] {
        ["calm"] => {
            let guild = press.ctx.cache.guild(data.guild_id);
            let rank = guild.map(|guild| rank(&guild, &settings, user, roles));
            if rank < Some(Rank::Senior) {
                return Err(notice("Only senior staff can end raid mode."));
            }
            // Unlocking every channel takes a while.
            press.defer().await?;
            press
                .finish(antiraid::end(press.ctx, data, user).await?)
                .await
        }
        ["list", key] => {
            let group = Group::ALL.into_iter().find(|group| group.key() == key);
            let group = group.ok_or_else(outdated)?;
            may(group)?;
            press.update(overview(&settings, group)).await
        }
        ["card"] => {
            let picked = press.picked();
            let module = picked.first().and_then(|key| Module::from_key(key));
            let module = module.ok_or_else(outdated)?;
            may(module.spec().group)?;
            press
                .update(card(&Rule::load(&settings, module), None))
                .await
        }
        [action @ ("turn" | "edit" | "save"), key, ref rest @ ..] => {
            let module = Module::from_key(key).ok_or_else(outdated)?;
            let spec = module.spec();
            may(spec.group)?;
            let picked = press.picked();
            let first = picked.first().map(String::as_str);
            match (action, rest) {
                ("turn", [wanted]) if spec.has_switch => {
                    let on = *wanted == "on";
                    let rule = Rule::change(data, module, |rule| {
                        rule.on = on;
                        Ok(())
                    })
                    .await?;
                    press.update(card(&rule, None)).await?;
                    log(press, &rule, if on { "Turned on" } else { "Turned off" }).await;
                    Ok(())
                }
                ("edit", []) => {
                    let setting = first.and_then(|key| spec.setting(key));
                    let setting = setting.ok_or_else(outdated)?;
                    let rule = Rule::load(&settings, module);
                    if setting.input.is_typed() {
                        return ask(press, &rule, setting).await;
                    }
                    if let Input::Toggle = setting.input {
                        let value = if rule.is_on(setting.key) { "off" } else { "on" };
                        return save(press, module, setting, value.to_owned(), false).await;
                    }
                    press.update(card(&rule, Some(setting))).await
                }
                ("save", [key]) => {
                    let setting = spec.setting(key).ok_or_else(outdated)?;
                    let is_form = setting.input.is_typed();
                    if is_form != press.is_modal() {
                        return Err(outdated());
                    }
                    let value = match setting.input {
                        Input::Roles => join_ids(&parse_ids::<RoleId>(&picked.join(" "))),
                        Input::Channels(_) => picked.join(" "),
                        Input::Sentence(choices) => {
                            let choice = first.and_then(Sentence::from_key);
                            let choice = choice.filter(|choice| choices.contains(choice));
                            choice.ok_or_else(outdated)?.key().to_owned()
                        }
                        Input::Many(_) => picked.join(" "),
                        _ => parse(setting, press.typed("value").unwrap_or_default())?,
                    };
                    save(press, module, setting, value, !is_form).await
                }
                _ => Err(outdated()),
            }
        }
        _ => Err(outdated()),
    }
}

fn outdated() -> Error {
    notice("This panel is out of date. Open it again.")
}

async fn save(
    press: &Press<'_>,
    module: Module,
    setting: &'static Setting,
    value: String,
    keep_open: bool,
) -> Result<(), Error> {
    let rule = Rule::change(press.data, module, |rule| {
        rule.set(setting.key, value);
        Ok(())
    })
    .await?;
    press
        .update(card(&rule, keep_open.then_some(setting)))
        .await?;
    let change = format!("{}: {}", setting.label, shown(&rule, setting));
    log(press, &rule, &change).await;
    Ok(())
}

/// Staff should notice when someone weakens a protection.
async fn log(press: &Press<'_>, rule: &Rule, change: &str) {
    let embed = modlog::entry(press.user().id, "Security settings changed", BLUE)
        .field("Protection", rule.spec.name, true)
        .field("Change", short(change, 1024), false);
    modlog::post(press.ctx, press.data, embed).await;
}
