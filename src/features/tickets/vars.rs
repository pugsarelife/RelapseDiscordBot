//! The values of the variables used in ticket messages.

use poise::serenity_prelude as serenity;
use serde::{Deserialize, Serialize};
use serenity::{ChannelId, UserId};

use super::access::Team;
use super::schema::Kind;
use super::store::{Config, Item, Ticket};
use super::template::Vars;
use crate::{Data, Error, duration};

/// An answer to a form question, saved as it was when the ticket was opened.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct Answer {
    pub key: String,
    pub label: String,
    pub kind: String,
    pub required: bool,
    /// What was typed, or the IDs or names that were picked.
    pub values: Vec<String>,
}

impl Answer {
    /// The answer as shown in Discord.
    pub fn shown(&self) -> String {
        let shown = self.values.iter().map(|value| match self.kind.as_str() {
            "role" => format!("<@&{value}>"),
            "user" => format!("<@{value}>"),
            "channel" => format!("<#{value}>"),
            _ => value.clone(),
        });
        shown.collect::<Vec<_>>().join(", ")
    }
}

pub fn answers(ticket: &Ticket) -> Vec<Answer> {
    serde_json::from_str(&ticket.answers).unwrap_or_default()
}

struct Builder(Vars);

impl Builder {
    fn add(&mut self, key: &str, value: impl ToString) {
        self.0.insert(key.to_owned(), value.to_string());
    }

    /// A time as `key`, `key.short` and `key.raw`, all empty if it hasn't happened.
    fn time(&mut self, key: &str, at: Option<i64>) {
        let show = |format: &str| at.map_or(String::new(), |at| format!("<t:{at}:{format}>"));
        self.add(key, show("R"));
        self.add(&format!("{key}.short"), show("f"));
        self.add(
            &format!("{key}.raw"),
            at.map_or(String::new(), |at| at.to_string()),
        );
    }

    /// Seconds as `key`, and in words as `key.human`.
    fn length(&mut self, key: &str, secs: Option<u64>) {
        self.add(key, secs.map_or(String::new(), |secs| secs.to_string()));
        self.add(
            &format!("{key}.human"),
            secs.map_or(String::new(), duration::format),
        );
    }

    fn channel(&mut self, ctx: &serenity::Context, data: &Data, key: &str, id: Option<ChannelId>) {
        let name = id.and_then(|id| {
            let guild = ctx.cache.guild(data.guild_id)?;
            let thread = guild.threads.iter().find(|thread| thread.id == id);
            Some(guild.channels.get(&id).or(thread)?.name.clone())
        });
        let show = |text: String| if id.is_some() { text } else { String::new() };
        let raw = id.map_or(0, ChannelId::get);
        self.add(&format!("{key}.id"), show(raw.to_string()));
        self.add(&format!("{key}.name"), name.unwrap_or_default());
        self.add(&format!("{key}.mention"), show(format!("<#{raw}>")));
    }

    async fn user(&mut self, ctx: &serenity::Context, data: &Data, key: &str, id: Option<UserId>) {
        // Filled in even when there's nobody, so the message doesn't show the variable.
        for part in USER {
            self.add(&format!("{key}.{part}"), "");
        }
        let Some(id) = id else { return };
        self.add(&format!("{key}.id"), id);
        self.add(&format!("{key}.mention"), format!("<@{id}>"));
        let member = data.guild_id.member(ctx, id).await.ok();
        let user = match &member {
            Some(member) => member.user.clone(),
            // They left the server.
            None => match id.to_user(ctx).await {
                Ok(user) => user,
                Err(_) => return,
            },
        };
        let mut add = |part: &str, value: String| self.add(&format!("{key}.{part}"), value);
        let created = user.created_at().unix_timestamp();
        add("name", user.name.clone());
        add("tag", user.tag());
        add("full", format!("{} ({id})", user.name));
        add("bot", yes_no(user.bot));
        add("avatar", user.avatar_url().unwrap_or_default());
        add("display_avatar", user.face());
        add("display_name", user.display_name().to_owned());
        add("created_at", format!("<t:{created}:R>"));
        add("created_at_timestamp", created.to_string());
        let Some(member) = member else { return };
        add("display_name", member.display_name().to_owned());
        add("display_avatar", member.face());
        add("guild_avatar", member.avatar_url().unwrap_or_default());
        if let Some(joined) = member.joined_at.map(|at| at.unix_timestamp()) {
            add("joined_at", format!("<t:{joined}:R>"));
            add("joined_at_timestamp", joined.to_string());
        }
        add("boost", yes_no(member.premium_since.is_some()));
        if let Some(since) = member.premium_since.map(|at| at.unix_timestamp()) {
            add("boost_since", format!("<t:{since}:R>"));
            add("boost_since_timestamp", since.to_string());
        }
        let Some(guild) = ctx.cache.guild(data.guild_id) else {
            return;
        };
        let mut roles: Vec<_> = member
            .roles
            .iter()
            .filter_map(|id| guild.roles.get(id))
            .collect();
        roles.sort_by_key(|role| std::cmp::Reverse(role.position));
        let list = |show: fn(&serenity::Role) -> String| {
            let shown: Vec<_> = roles.iter().take(20).map(|role| show(role)).collect();
            shown.join(", ")
        };
        add("role_list", list(|role| format!("<@&{}>", role.id)));
        add("role_text_list", list(|role| role.name.clone()));
        add("role_count", roles.len().to_string());
        if let Some(top) = roles.first() {
            add("top_role", format!("<@&{}>", top.id));
        }
        if let Some(role) = roles.iter().find(|role| role.colour.0 != 0) {
            add("color", format!("#{:06x}", role.colour.0));
        }
        let position = guild
            .members
            .values()
            .filter(|other| other.joined_at.is_some() && other.joined_at <= member.joined_at)
            .count();
        add("join_position", position.to_string());
        add("join_position_suffix", ordinal(position));
    }
}

const USER: &[&str] = &[
    "id",
    "name",
    "display_name",
    "tag",
    "full",
    "mention",
    "bot",
    "display_avatar",
    "avatar",
    "guild_avatar",
    "created_at",
    "created_at_timestamp",
    "joined_at",
    "joined_at_timestamp",
    "color",
    "role_list",
    "role_text_list",
    "top_role",
    "role_count",
    "join_position",
    "join_position_suffix",
    "boost",
    "boost_since",
    "boost_since_timestamp",
];

fn yes_no(yes: bool) -> String {
    if yes { "yes" } else { "no" }.to_owned()
}

fn ordinal(number: usize) -> String {
    let suffix = match (number % 10, number % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{number}{suffix}")
}

fn joined(items: impl Iterator<Item = String>) -> String {
    items.collect::<Vec<_>>().join(", ")
}

/// Values that don't need a ticket: the server, panel and option.
pub async fn for_option(
    ctx: &serenity::Context,
    data: &Data,
    config: &Config,
    option: Option<&Item>,
    author: UserId,
) -> Result<Vars, Error> {
    let mut b = Builder(Vars::new());
    let settings = data.db.settings().await?;
    let team = Team::of(config, &settings, option);
    let name = data.guild_id.name(ctx).unwrap_or_default();
    b.add("server.name", name);
    b.add("server.id", data.guild_id);
    b.user(ctx, data, "ticket.author", Some(author)).await;
    b.user(ctx, data, "ticket.creator", Some(author)).await;
    b.add(
        "ticket.staff.mentions",
        joined(team.handlers().iter().map(|role| format!("<@&{role}>"))),
    );

    if let Some(option) = option {
        let key = |name: &str| format!("ticket.option.{name}");
        b.add(&key("label"), &option.name);
        b.add(&key("emoji"), option.get("emoji"));
        b.add(&key("description"), option.get("description"));
        b.add(&key("style"), option.get("color"));
        b.add(&key("disabled"), yes_no(!option.is_on("enabled")));
        for (name, setting) in [
            ("auto_close_after", "auto_close"),
            ("auto_delete_after_close", "auto_delete"),
            ("inactivity_time", "inactivity"),
            ("staff_reply_time", "staff_reply"),
        ] {
            b.length(&key(name), secs(option, setting));
        }
        b.channel(ctx, data, &key("category"), option.channel("category"));
        let roles = option.roles("required");
        let names = {
            let guild = ctx.cache.guild(data.guild_id);
            let name = |id| Some(guild.as_ref()?.roles.get(id)?.name.clone());
            joined(roles.iter().filter_map(name))
        };
        let all = option.is_on("require_all");
        b.add(&key("required_roles"), roles.len());
        b.add(&key("required_roles.count"), roles.len());
        b.add(&key("required_roles.names"), names);
        b.add(
            &key("required_roles.mentions"),
            joined(roles.iter().map(|role| format!("<@&{role}>"))),
        );
        b.add(&key("required_roles.mode"), if all { "All" } else { "Any" });
        b.add(&key("required_roles.match_all"), yes_no(all));

        let zone = config.global.get("timezone");
        let hours = super::hours::Hours::parse(option.get("hours"));
        let shown = match &hours {
            Some(_) => {
                let lines: Vec<_> = option.get("hours").lines().map(str::trim).collect();
                format!("{} ({zone})", lines.join("; "))
            }
            None => "Always open".to_owned(),
        };
        b.add("ticket.hours", shown);
        let opens = hours.zip(super::hours::zone(zone));
        let opens = opens.and_then(|(hours, zone)| hours.next_open(duration::now(), &zone));
        b.time("ticket.hours.opens", opens);
    }

    let panel = option
        .and_then(|option| option.parent_id)
        .and_then(|id| config.get(id));
    if let Some(panel) = panel {
        let next = data.db.last_ticket().await? + 1;
        for prefix in ["ticket.panel", "ticket.controller"] {
            let key = |name: &str| format!("{prefix}.{name}");
            b.add(&key("name"), &panel.name);
            b.add(&key("mode"), panel.get("mode"));
            b.add(&key("message.id"), panel.get("message_id"));
            b.add(&key("next_case_id"), next);
            b.add(&key("dropdown_placeholder"), panel.get("placeholder"));
            b.add(&key("maximum"), panel.get("limit"));
            let delete = option.and_then(|option| secs(option, "auto_delete"));
            b.length(&key("auto_delete_after_close"), delete);
            b.channel(ctx, data, &key("channel"), panel.channel("channel"));
            let (category, overflow) = (panel.channel("category"), panel.channel("overflow"));
            b.channel(ctx, data, &key("category.default"), category);
            b.channel(ctx, data, &key("category.overflow"), overflow);
        }
    }
    Ok(b.0)
}

/// Seconds saved in a time setting, or `None` if it's off.
pub fn secs(item: &Item, key: &str) -> Option<u64> {
    item.get(key).parse().ok()
}

/// A ticket's number, with zeros in front if the panel wants them.
fn case(ticket: &Ticket, panel: Option<&Item>) -> String {
    let width = panel.map_or(0, |panel| panel.number("padding")) as usize;
    format!("{:0width$}", ticket.id)
}

/// Every value for a ticket.
pub async fn for_ticket(
    ctx: &serenity::Context,
    data: &Data,
    config: &Config,
    ticket: &Ticket,
) -> Result<Vars, Error> {
    let option = config.get(ticket.option_id);
    let panel = config.get(ticket.panel_id);
    let events = data.db.ticket_events(ticket.id).await?;
    let last = |kind: &str| events.iter().rev().find(|event| event.kind == kind);

    let mut b = Builder(for_option(ctx, data, config, option, ticket.author()).await?);
    if option.is_none() {
        // The option was removed while the ticket was open.
        b.add("ticket.option.label", &ticket.label);
    }
    b.add("ticket.case", case(ticket, panel));
    b.add("ticket.id", ticket.id);
    b.add("ticket.open", yes_no(ticket.is_open()));
    let is_deleted = matches!(ticket.state.as_str(), "deleted" | "deleting");
    b.add("ticket.deleted", yes_no(is_deleted));
    b.add("ticket.opened_label", &ticket.label);
    let automatic = yes_no(ticket.closed_automatically);
    b.add("ticket.closed_automatically", automatic);
    b.time("ticket.opened_at", Some(ticket.opened_at));

    let bot = ctx.cache.current_user().id;
    for (kind, time, person, reason) in [
        ("claim", "claimed_at", "", "claimed"),
        ("move", "migrated_at", "mover", "migrated"),
        ("close", "closed_at", "closer", "closed"),
        ("reopen", "reopened_at", "reopener", "reopened"),
        ("delete", "deleted_at", "deleter", "deleted"),
    ] {
        let event = last(kind);
        b.time(&format!("ticket.{time}"), event.map(|event| event.at));
        b.add(
            &format!("ticket.reason.{reason}"),
            event.map_or("", |event| &event.reason),
        );
        if !person.is_empty() {
            let who = event.map(|event| event.user().unwrap_or(bot));
            b.user(ctx, data, &format!("ticket.{person}"), who).await;
        }
    }
    b.user(ctx, data, "ticket.claimer", ticket.claimer()).await;
    b.user(ctx, data, "ticket.requester", ticket.requester())
        .await;
    b.add(
        "ticket.reason.requested",
        ticket.request_reason.as_deref().unwrap_or_default(),
    );
    b.time("ticket.closes_at", ticket.request_ends_at);

    let ended = if ticket.is_open() {
        None
    } else {
        last("close").or(last("delete")).map(|event| event.at)
    };
    let length = (ended.unwrap_or_else(duration::now) - ticket.opened_at).max(0) as u64;
    b.add("ticket.duration", duration::format(length));
    b.add("ticket.duration.raw", length);
    b.time("ticket.active_at", Some(ticket.active_at));
    b.time("ticket.last_author_message_at", Some(ticket.active_at));
    b.time("ticket.awaiting_staff_since", ticket.waiting_since);
    b.time("ticket.auto_delete_at", ticket.delete_at);
    let delete = option.and_then(|option| secs(option, "auto_delete"));
    b.length("ticket.auto_delete_after_close", delete);

    let alert = match ticket.claimer() {
        Some(claimer) => format!("<@{claimer}>"),
        None => b.0["ticket.staff.mentions"].clone(),
    };
    b.add("ticket.staff_alert.mentions", alert);
    b.channel(ctx, data, "ticket.channel", ticket.channel());

    form(ctx, data, config, ticket, &mut b).await;

    let transcript = ticket.log().map_or(String::new(), |(channel, message)| {
        message.link(channel, Some(data.guild_id))
    });
    b.add("ticket.transcript.url", transcript);
    Ok(b.0)
}

async fn form(
    ctx: &serenity::Context,
    data: &Data,
    config: &Config,
    ticket: &Ticket,
    b: &mut Builder,
) {
    let answers = answers(ticket);
    let form = config
        .get(ticket.option_id)
        .and_then(|option| config.get(option.number("form")))
        .filter(|form| form.kind == Kind::Form);
    let submitted = (!answers.is_empty()).then_some(ticket.opened_at);
    b.add(
        "ticket.form.id",
        form.map_or(String::new(), |f| f.id.to_string()),
    );
    b.add("ticket.form.name", form.map_or("", |form| &form.name));
    b.add(
        "ticket.form.title",
        form.map_or("", |form| form.get("title")),
    );
    b.time("ticket.form.submitted_at", submitted);

    let shown = answers.iter().map(|answer| {
        let value = answer.shown();
        let value = if value.is_empty() { "-" } else { &value };
        format!("**{}**\n{value}", answer.label)
    });
    b.add("ticket.form.answers", shown.collect::<Vec<_>>().join("\n"));

    for answer in &answers {
        let key = format!("ticket.form.field.{}", answer.key);
        b.add(&key, answer.shown());
        b.add(&format!("{key}.raw"), answer.values.join(", "));
        b.add(&format!("{key}.label"), &answer.label);
        b.add(&format!("{key}.required"), yes_no(answer.required));
        b.add(&format!("{key}.type"), &answer.kind);
        b.add(&format!("{key}.count"), answer.values.len());
        for (index, value) in answer.values.iter().enumerate() {
            let one = Answer {
                values: vec![value.clone()],
                ..answer.clone()
            };
            b.add(&format!("{key}.{}", index + 1), one.shown());
            let id = value.parse::<std::num::NonZeroU64>().ok();
            let names = [
                Some(format!("{key}.{}", index + 1)),
                (index == 0).then(|| key.clone()),
            ];
            for name in names.into_iter().flatten() {
                match answer.kind.as_str() {
                    "user" => b.user(ctx, data, &name, id.map(UserId::from)).await,
                    "channel" => b.channel(ctx, data, &name, id.map(ChannelId::from)),
                    "role" => {
                        let role = id.map(serenity::RoleId::from);
                        let found = role.and_then(|role| {
                            let guild = ctx.cache.guild(data.guild_id)?;
                            Some(guild.roles.get(&role)?.name.clone())
                        });
                        b.add(&format!("{name}.id"), value);
                        b.add(&format!("{name}.name"), found.unwrap_or_default());
                        b.add(&format!("{name}.mention"), format!("<@&{value}>"));
                    }
                    _ => {}
                }
            }
        }
    }
}

/// Fills in what hasn't happened to an example ticket, so a preview shows every part.
pub fn fill_example(vars: &mut Vars) {
    let copies = [
        ("ticket.closer.", "ticket.author."),
        ("ticket.reopener.", "ticket.author."),
        ("ticket.deleter.", "ticket.author."),
        ("ticket.mover.", "ticket.author."),
        ("ticket.requester.", "ticket.author."),
        ("ticket.claimed_at", "ticket.opened_at"),
        ("ticket.migrated_at", "ticket.opened_at"),
        ("ticket.closed_at", "ticket.opened_at"),
        ("ticket.reopened_at", "ticket.opened_at"),
        ("ticket.deleted_at", "ticket.opened_at"),
        ("ticket.closes_at", "ticket.opened_at"),
        ("ticket.auto_delete_at", "ticket.opened_at"),
        ("ticket.awaiting_staff_since", "ticket.opened_at"),
    ];
    let mut filled = Vec::new();
    for key in vars.keys() {
        for (to, from) in copies {
            let source = key.strip_prefix(to).map(|rest| format!("{from}{rest}"));
            if let Some(value) = source.and_then(|source| vars.get(&source)) {
                filled.push((key.clone(), value.clone()));
            }
        }
        if key.starts_with("ticket.reason.") {
            filled.push((key.clone(), "Example reason".to_owned()));
        }
    }
    vars.extend(filled);
}

/// Values that only the log message may have, since the creator must not see notes.
pub async fn for_log(
    data: &Data,
    config: &Config,
    ticket: &Ticket,
    vars: &mut Vars,
) -> Result<(), Error> {
    let notes = data.db.ticket_notes(ticket.id).await?;
    let list: Vec<_> = notes
        .iter()
        .map(|note| format!("<@{}>: {}", note.author(), note.text))
        .collect();
    let text: String = list.join("\n").chars().take(1000).collect();
    let emoji = config
        .get(ticket.option_id)
        .map_or("⭐", |option| option.get("rating_emoji"));
    let stars = ticket.rating.unwrap_or(0);
    let rating = match ticket.rating {
        Some(stars) => emoji.repeat(stars as usize),
        None => "Not rated".to_owned(),
    };
    let staff = ticket.rating_staff();
    let comment = ticket.rating_comment.clone().unwrap_or_default();
    for (key, value) in [
        ("ticket.notes", text),
        ("ticket.notes.count", notes.len().to_string()),
        (
            "ticket.notes.latest",
            notes
                .first()
                .map_or(String::new(), |note| note.text.clone()),
        ),
        ("ticket.rating", rating),
        ("ticket.rating.stars", stars.to_string()),
        ("ticket.rating.comment", comment),
        (
            "ticket.rating.staff",
            staff.map_or(String::new(), |staff| format!("<@{staff}>")),
        ),
    ] {
        vars.insert(key.to_owned(), value);
    }
    Ok(())
}
