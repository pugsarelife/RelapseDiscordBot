//! Everything that happens to a ticket after it's opened.

use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, ChannelId, CreateActionRow, CreateButton, Message, MessageId, RoleId, UserId,
};
use tracing::warn;

use super::access::{Team, Viewer, overwrites};
use super::store::{Config, Item, Ticket, mark};
use super::template::{self, Vars};
use super::vars;
use super::{schema, transcript};
use crate::features::moderation::{Restriction, is_not_found};
use crate::notice::notice;
use crate::ranks::Standing;
use crate::settings::{Settings, parse_ids};
use crate::{Data, Error, duration};

/// Discord's limit on channels in a category.
const CATEGORY_SIZE: usize = 50;
/// Staff added to a thread ticket when it opens. Others can still find it.
const THREAD_STAFF: usize = 100;

/// Why a ticket was closed without a person closing it.
pub const INACTIVE: &str = "Closed automatically after inactivity.";
pub const LEFT: &str = "The creator left the server.";

/// The bot and every ticket setting, loaded once for each thing that happens.
pub struct Desk<'a> {
    pub ctx: &'a serenity::Context,
    pub data: &'a Data,
    pub config: Config,
    pub settings: Settings,
}

/// How a ticket button looks and behaves.
pub struct ButtonStyleText<'a> {
    pub label: &'a str,
    pub emoji: &'a str,
    pub color: &'a str,
    pub asks_reason: bool,
    pub is_shown: bool,
}

pub fn button_style<'a>(option: &'a Item, key: &str) -> ButtonStyleText<'a> {
    let mut parts = option.get(key).split('|');
    let mut next = || parts.next().unwrap_or_default();
    ButtonStyleText {
        label: next(),
        emoji: next(),
        color: next(),
        asks_reason: next() == "yes",
        is_shown: next() == "yes",
    }
}

pub fn color(name: &str) -> ButtonStyle {
    match name {
        "green" => ButtonStyle::Success,
        "red" => ButtonStyle::Danger,
        "gray" => ButtonStyle::Secondary,
        _ => ButtonStyle::Primary,
    }
}

pub fn emoji(text: &str) -> Option<serenity::ReactionType> {
    text.trim().parse().ok()
}

pub fn make_button(option: &Item, key: &str, id: String) -> CreateButton {
    let style = button_style(option, key);
    let mut button = CreateButton::new(id)
        .label(style.label)
        .style(color(style.color));
    if let Some(emoji) = emoji(style.emoji) {
        button = button.emoji(emoji);
    }
    button
}

/// What to send and who it may ping.
pub struct Outgoing<'a> {
    pub item: &'a Item,
    pub key: &'a str,
    pub rows: Vec<CreateActionRow>,
}

impl<'a> Desk<'a> {
    pub async fn new(ctx: &'a serenity::Context, data: &'a Data) -> Result<Self, Error> {
        Ok(Self {
            ctx,
            data,
            config: data.db.ticket_config().await?,
            settings: data.db.settings().await?,
        })
    }

    pub fn option(&self, ticket: &Ticket) -> &Item {
        self.config.option(ticket.option_id)
    }

    pub fn panel(&self, ticket: &Ticket) -> &Item {
        self.config.panel(ticket.panel_id)
    }

    pub fn team(&self, option: &Item) -> Team {
        Team::of(&self.config, &self.settings, Some(option))
    }

    pub async fn ticket(&self, id: i64) -> Result<Ticket, Error> {
        let ticket = self.data.db.ticket(id).await?;
        ticket.ok_or_else(|| notice("That ticket doesn't exist."))
    }

    pub fn standing(&self, member: &serenity::Member) -> Result<Standing, Error> {
        let guild = self
            .ctx
            .cache
            .guild(self.data.guild_id)
            .ok_or_else(|| notice("I'm still starting up. Try again in a moment."))?;
        Ok(Standing::of(&guild, &self.settings, member))
    }

    pub fn viewer(&self, member: &serenity::Member, option: &Item) -> Result<Viewer, Error> {
        let standing = self.standing(member)?;
        Ok(Viewer::new(&self.team(option), standing, member))
    }

    pub async fn vars(&self, ticket: &Ticket) -> Result<Vars, Error> {
        vars::for_ticket(self.ctx, self.data, &self.config, ticket).await
    }

    async fn event(
        &self,
        ticket: &Ticket,
        kind: &str,
        who: Option<UserId>,
        reason: &str,
    ) -> Result<(), Error> {
        let now = duration::now();
        self.data
            .db
            .add_ticket_event(ticket.id, kind, who, reason, now)
            .await
    }

    /// The buttons a ticket should have now.
    pub fn controls(&self, ticket: &Ticket) -> Vec<CreateActionRow> {
        let option = self.option(ticket);
        let button =
            |key: &str, action: &str| make_button(option, key, format!("t:{action}:{}", ticket.id));
        let mut buttons = Vec::new();
        if ticket.is_open() {
            buttons.push(button("button_close", "close"));
            let is_free = ticket.claimer().is_none()
                || (option.is_on("takeover") && ticket.claimed_by_trainee);
            if is_free && self.panel(ticket).is_on("claims") {
                buttons.push(button("button_claim", "claim"));
            }
            for (key, action) in [("button_move", "move"), ("button_access", "access")] {
                if button_style(option, key).is_shown {
                    buttons.push(button(key, action));
                }
            }
        } else if ticket.is_closed() {
            buttons.push(button("button_reopen", "reopen"));
            buttons.push(button("button_delete", "delete"));
        }
        if buttons.is_empty() {
            Vec::new()
        } else {
            vec![CreateActionRow::Buttons(buttons)]
        }
    }

    /// Who a ticket message may ping. Form answers can contain mentions, so only people
    /// in the ticket and the roles the message is about are allowed.
    fn pings(&self, ticket: &Ticket, out: &Outgoing<'_>) -> serenity::CreateAllowedMentions {
        let mut users = vec![ticket.author()];
        users.extend(ticket.claimer());
        users.extend(ticket.requester());
        users.sort();
        users.dedup();
        let mut roles: Vec<RoleId> = Vec::new();
        if out.item.has("role_pings", out.key) {
            let team = self.team(self.option(ticket));
            roles.extend(team.handlers());
            roles.extend(&team.trainees);
            let template = out.item.get(out.key);
            let written = template.split("<@&").skip(1);
            roles.extend(written.filter_map(|text| {
                let id = text.split('>').next()?;
                parse_ids::<RoleId>(id).first().copied()
            }));
            roles.sort();
            roles.dedup();
        }
        roles.truncate(100);
        serenity::CreateAllowedMentions::new()
            .users(users)
            .roles(roles)
    }

    /// Sends one of the option's messages to the ticket. Returns `None` if it's turned off.
    pub async fn send(
        &self,
        ticket: &Ticket,
        out: Outgoing<'_>,
        vars: &Vars,
    ) -> Result<Option<Message>, Error> {
        let Some(channel) = ticket.channel() else {
            return Ok(None);
        };
        let pings = self.pings(ticket, &out);
        let Some(mut message) = build(out.item, out.key, vars, !out.rows.is_empty()) else {
            return Ok(None);
        };
        message = message.allowed_mentions(pings).components(out.rows);
        Ok(Some(channel.send_message(self.ctx, message).await?))
    }

    /// Sends a message that may fail without stopping what it's about.
    async fn tell(&self, ticket: &Ticket, key: &str, vars: &Vars) {
        let out = Outgoing {
            item: self.option(ticket),
            key,
            rows: Vec::new(),
        };
        if let Err(err) = self.send(ticket, out, vars).await {
            warn!(
                ?err,
                ticket = ticket.id,
                key,
                "failed to send a ticket message"
            );
        }
    }

    /// Direct messages the creator. Fails silently, since many people have DMs turned off.
    async fn dm(&self, ticket: &Ticket, message: serenity::CreateMessage) -> Option<Message> {
        let user = ticket.author().to_user(self.ctx).await.ok()?;
        user.direct_message(self.ctx, message).await.ok()
    }

    async fn dm_template(&self, ticket: &Ticket, key: &str, vars: &Vars) {
        if let Some(message) = build(self.option(ticket), key, vars, false) {
            self.dm(ticket, message).await;
        }
    }

    /// Puts the ticket's buttons on a new message and takes them off the old one.
    async fn set_control(&self, ticket: &Ticket, new: Option<MessageId>) -> Result<(), Error> {
        let Some(new) = new else { return Ok(()) };
        self.data
            .db
            .set_ticket_control(ticket.id, Some(new))
            .await?;
        if let Some(old) = ticket.control() {
            self.edit_rows(ticket, old, Vec::new()).await;
        }
        Ok(())
    }

    async fn edit_rows(&self, ticket: &Ticket, message: MessageId, rows: Vec<CreateActionRow>) {
        let Some(channel) = ticket.channel() else {
            return;
        };
        let edit = serenity::EditMessage::new().components(rows);
        if let Err(err) = channel.edit_message(self.ctx, message, edit).await
            && !is_not_found(&err)
        {
            warn!(
                ?err,
                ticket = ticket.id,
                "failed to update a ticket's buttons"
            );
        }
    }

    /// Updates the buttons on the current message.
    pub async fn refresh_controls(&self, ticket: &Ticket) {
        if let Some(control) = ticket.control() {
            self.edit_rows(ticket, control, self.controls(ticket)).await;
        }
    }

    /// The first category with room, or none.
    pub fn category(&self, wanted: &[Option<ChannelId>]) -> Option<ChannelId> {
        let guild = self.ctx.cache.guild(self.data.guild_id)?;
        let has_room = |id: &ChannelId| {
            let inside = guild.channels.values();
            let used = inside.filter(|channel| channel.parent_id == Some(*id));
            guild.channels.contains_key(id) && used.count() < CATEGORY_SIZE
        };
        wanted.iter().flatten().copied().find(has_room)
    }

    fn is_thread_staff(&self, team: &Team, member: &serenity::Member) -> bool {
        let mut roles = team.handlers().iter().chain(&team.trainees);
        roles.any(|role| member.roles.contains(role))
    }

    /// Everyone who is added to a thread ticket.
    pub fn thread_people(&self, ticket: &Ticket) -> Vec<UserId> {
        let team = self.team(self.option(ticket));
        let mut people = vec![ticket.author()];
        people.extend(ticket.allowed_users());
        if let Some(guild) = self.ctx.cache.guild(self.data.guild_id) {
            let staff = guild.members.values();
            let staff = staff.filter(|m| !m.user.bot && self.is_thread_staff(&team, m));
            people.extend(staff.take(THREAD_STAFF).map(|member| member.user.id));
        }
        people
    }

    pub async fn add_to_thread(&self, channel: ChannelId, people: &[UserId]) {
        for user in people {
            if let Err(err) = channel.add_thread_member(self.ctx, *user).await {
                warn!(?err, %user, "failed to add someone to a ticket thread");
            }
        }
    }

    /// Makes the channel's permissions match the ticket. It always works from the latest
    /// state, so two changes at once can't leave an old one in place.
    pub async fn sync(&self, id: i64, category: Option<ChannelId>) -> Result<(), Error> {
        let _guard = self.data.tickets.sync.lock().await;
        let ticket = self.ticket(id).await?;
        let Some(channel) = ticket.channel() else {
            return Ok(());
        };
        if ticket.is_thread {
            return Ok(());
        }
        let everyone = self.data.guild_id.everyone_role();
        let bot = self.ctx.cache.current_user().id;
        let option = self.option(&ticket);
        let mut wanted = overwrites(&ticket, option, &self.team(option), everyone, bot);
        wanted.extend(self.punishment_overwrites(channel).await?);
        let mut edit = serenity::EditChannel::new().permissions(wanted);
        if let Some(category) = category {
            edit = edit.category(Some(category));
        }
        channel.edit(self.ctx, edit).await?;
        Ok(())
    }

    /// The jail and mute roles have their own entries in every channel, which must stay.
    async fn punishment_overwrites(
        &self,
        channel: ChannelId,
    ) -> Result<Vec<serenity::PermissionOverwrite>, Error> {
        let roles: Vec<_> = Restriction::ALL
            .iter()
            .filter_map(|restriction| self.settings.role(restriction.role_key()))
            .collect();
        let channel = channel.to_channel(self.ctx).await?.guild();
        let current = channel.map(|channel| channel.permission_overwrites);
        let is_punishment = |overwrite: &serenity::PermissionOverwrite| {
            matches!(overwrite.kind, serenity::PermissionOverwriteType::Role(role)
                if roles.contains(&role))
        };
        let current = current.unwrap_or_default().into_iter();
        Ok(current.filter(is_punishment).collect())
    }

    /// Renames the ticket from a template. Returns false if Discord's limit is reached.
    pub async fn rename(
        &self,
        ticket: &Ticket,
        template: &str,
        vars: &Vars,
    ) -> Result<bool, Error> {
        let name = channel_name(template, vars);
        let Some(channel) = ticket.channel().filter(|_| !name.is_empty()) else {
            return Ok(true);
        };
        if !self.data.renames.allow(channel) {
            return Ok(false);
        }
        if ticket.is_thread {
            let edit = serenity::EditThread::new().name(name);
            channel.edit_thread(self.ctx, edit).await?;
        } else {
            let edit = serenity::EditChannel::new().name(name);
            channel.edit(self.ctx, edit).await?;
        }
        Ok(true)
    }

    async fn rename_or_warn(&self, ticket: &Ticket, template: &str, vars: &Vars) {
        if let Err(err) = self.rename(ticket, template, vars).await {
            warn!(?err, ticket = ticket.id, "failed to rename a ticket");
        }
    }

    /// The category a ticket belongs in while it's open.
    pub fn open_category(&self, ticket: &Ticket) -> Option<ChannelId> {
        let (option, panel) = (self.option(ticket), self.panel(ticket));
        let wanted = option.channel("category").or(panel.channel("category"));
        self.category(&[wanted, panel.channel("overflow")])
    }

    pub async fn claim(
        &self,
        ticket: &Ticket,
        member: &serenity::Member,
        reason: &str,
    ) -> Result<String, Error> {
        let option = self.option(ticket);
        let viewer = self.viewer(member, option)?;
        if !ticket.is_open() {
            return Err(notice("Only open tickets can be claimed."));
        }
        if !self.panel(ticket).is_on("claims") {
            return Err(notice("Claiming is turned off for this panel."));
        }
        if !viewer.may_claim(ticket, option) {
            return Err(notice(match ticket.claimer() {
                Some(claimer) => format!("<@{claimer}> has already claimed this ticket."),
                None => "You can't claim this ticket.".to_owned(),
            }));
        }
        let is_trainee = !viewer.is_admin && viewer.part == super::access::Part::Trainee;
        let id = member.user.id;
        let claimed = self.data.db.claim_ticket(ticket, Some(id), is_trainee);
        if !claimed.await? {
            return Err(notice("Someone else was just faster."));
        }
        self.event(ticket, "claim", Some(id), reason).await?;

        let profile = self.config.profile(id);
        let profile = profile.filter(|_| self.config.global.is_on("profiles"));
        let mine = |key: &str| {
            let value = profile.map_or("", |profile| profile.get(key));
            profile.filter(|_| !value.is_empty()).unwrap_or(option)
        };
        let ticket = self.ticket(ticket.id).await?;
        let category = mine("claim_category").channel("claim_category");
        self.sync(ticket.id, self.category(&[category])).await?;
        self.refresh_controls(&ticket).await;
        let vars = self.vars(&ticket).await?;
        let out = Outgoing {
            item: mine("claim"),
            key: "claim",
            rows: Vec::new(),
        };
        self.send(&ticket, out, &vars).await?;
        self.rename_or_warn(&ticket, mine("claim_name").get("claim_name"), &vars)
            .await;
        Ok("You've claimed this ticket.".to_owned())
    }

    pub async fn unclaim(
        &self,
        ticket: &Ticket,
        member: &serenity::Member,
    ) -> Result<String, Error> {
        let viewer = self.viewer(member, self.option(ticket))?;
        let Some(claimer) = ticket.claimer() else {
            return Err(notice("Nobody has claimed this ticket."));
        };
        if !viewer.is_admin && claimer != viewer.id {
            return Err(notice("Only the claimer or an administrator can do that."));
        }
        if !self.data.db.claim_ticket(ticket, None, false).await? {
            return Err(notice("This ticket just changed. Try again."));
        }
        self.event(ticket, "unclaim", Some(viewer.id), "").await?;
        let ticket = self.ticket(ticket.id).await?;
        self.sync(ticket.id, self.open_category(&ticket)).await?;
        self.refresh_controls(&ticket).await;
        Ok("This ticket can be claimed again.".to_owned())
    }

    /// Closes a ticket. `who` is `None` when it happens by itself.
    pub async fn close(
        &self,
        ticket: &Ticket,
        who: Option<UserId>,
        reason: &str,
    ) -> Result<String, Error> {
        let option = self.option(ticket);
        let is_automatic = who.is_none();
        let deletes = !is_automatic || option.is_on("auto_delete_auto");
        let delete_at = vars::secs(option, "auto_delete")
            .filter(|_| deletes)
            .map(|secs| duration::now() + secs as i64);
        let db = &self.data.db;
        if !db.close_ticket(ticket.id, is_automatic, delete_at).await? {
            return Err(notice("This ticket isn't open."));
        }
        self.event(ticket, "close", who, reason).await?;
        if let Some(request) = ticket.request() {
            self.remove_message(ticket, request).await;
        }

        let before = ticket.channel().and_then(|channel| {
            let guild = self.ctx.cache.guild(self.data.guild_id)?;
            guild.channels.get(&channel)?.parent_id
        });
        db.set_ticket_home(ticket.id, before).await?;
        let old = ticket;
        let ticket = self.ticket(ticket.id).await?;
        let vars = self.vars(&ticket).await?;
        let key = if is_automatic {
            "auto_close_message"
        } else {
            "close"
        };
        let out = Outgoing {
            item: option,
            key,
            rows: self.controls(&ticket),
        };
        // The ticket is closed whatever happens next, so later steps only log problems.
        match self.send(&ticket, out, &vars).await {
            Ok(message) => {
                self.set_control(old, message.map(|message| message.id))
                    .await?;
                if let Some(greeting) = old.control().filter(|_| !option.is_on("keep_greeting")) {
                    self.remove_message(old, greeting).await;
                }
            }
            Err(err) => warn!(?err, ticket = ticket.id, "failed to send the close message"),
        }
        if delete_at.is_some() {
            self.tell(&ticket, "auto_delete_message", &vars).await;
        }
        let category = self.category(&[option.channel("close_category")]);
        if let Err(err) = self.sync(ticket.id, category).await {
            warn!(?err, ticket = ticket.id, "failed to hide a closed ticket");
        }
        self.rename_or_warn(&ticket, option.get("close_name"), &vars)
            .await;

        let html = self.save_transcript(&ticket).await;
        self.log(&ticket, html.clone()).await;
        self.dm_template(&ticket, "close_dm", &vars).await;
        if let Some(html) = html.filter(|_| option.is_on("dm_transcript")) {
            let message = serenity::CreateMessage::new()
                .content(format!("Transcript of ticket {}", ticket.id))
                .add_file(transcript::file(ticket.id, html));
            self.dm(&ticket, message).await;
        }
        self.ask_rating(&ticket, &vars).await?;
        if ticket.is_thread {
            self.close_thread(&ticket).await;
        }
        Ok("Ticket closed.".to_owned())
    }

    async fn close_thread(&self, ticket: &Ticket) {
        let Some(channel) = ticket.channel() else {
            return;
        };
        let mut leaving = ticket.allowed_users();
        if !self.option(ticket).is_on("creator_visible") {
            leaving.push(ticket.author());
        }
        for user in leaving {
            if let Err(err) = channel.remove_thread_member(self.ctx, user).await
                && !is_not_found(&err)
            {
                warn!(?err, %user, "failed to remove someone from a ticket thread");
            }
        }
        // Locked threads stay closed when someone writes in them.
        let edit = serenity::EditThread::new().locked(true).archived(true);
        if let Err(err) = channel.edit_thread(self.ctx, edit).await {
            warn!(
                ?err,
                ticket = ticket.id,
                "failed to archive a ticket thread"
            );
        }
    }

    pub async fn reopen(
        &self,
        ticket: &Ticket,
        who: UserId,
        reason: &str,
    ) -> Result<String, Error> {
        if !self
            .data
            .db
            .reopen_ticket(ticket.id, duration::now())
            .await?
        {
            return Err(notice("Only closed tickets can be reopened."));
        }
        self.event(ticket, "reopen", Some(who), reason).await?;
        let old = ticket;
        let ticket = self.ticket(ticket.id).await?;
        if let Some(channel) = ticket.channel().filter(|_| ticket.is_thread) {
            let edit = serenity::EditThread::new().locked(false).archived(false);
            channel.edit_thread(self.ctx, edit).await?;
            let mut back = ticket.allowed_users();
            back.push(ticket.author());
            self.add_to_thread(channel, &back).await;
        }
        let home = self.category(&[ticket.home()]);
        self.sync(ticket.id, home).await?;
        let vars = self.vars(&ticket).await?;
        let out = Outgoing {
            item: self.option(&ticket),
            key: "reopen",
            rows: self.controls(&ticket),
        };
        let message = self.send(&ticket, out, &vars).await?;
        self.set_control(old, message.map(|message| message.id))
            .await?;
        self.dm_template(&ticket, "reopen_dm", &vars).await;
        Ok("Ticket reopened.".to_owned())
    }

    /// Starts the countdown to deleting a ticket.
    pub async fn delete(
        &self,
        ticket: &Ticket,
        who: UserId,
        reason: &str,
    ) -> Result<String, Error> {
        let delay = vars::secs(self.panel(ticket), "delete_delay").unwrap_or(0);
        let delete_at = duration::now() + delay as i64;
        let db = &self.data.db;
        if !db.start_deleting_ticket(ticket.id, delete_at).await? {
            return Err(notice("This ticket is already being deleted."));
        }
        self.event(ticket, "delete", Some(who), reason).await?;
        if let Some(control) = ticket.control() {
            self.edit_rows(ticket, control, Vec::new()).await;
        }
        // The timers in `automation.rs` do the rest, so it can't happen twice at once.
        if let Some(channel) = ticket.channel().filter(|_| delay > 0) {
            let text = format!("This ticket will be deleted <t:{delete_at}:R>.");
            if let Err(err) = channel.say(self.ctx, text).await {
                warn!(?err, ticket = ticket.id, "failed to announce a deletion");
            }
        }
        Ok(format!("Ticket {} is being deleted.", ticket.id))
    }

    /// Saves the transcript and removes the channel.
    pub async fn finish_delete(&self, ticket: &Ticket) -> Result<(), Error> {
        let db = &self.data.db;
        if ticket.is_closed() {
            // The timer after closing ran out, so nobody asked for this.
            if !db.start_deleting_ticket(ticket.id, duration::now()).await? {
                return Ok(());
            }
            self.event(ticket, "delete", None, "Deleted automatically.")
                .await?;
        }
        let ticket = self.ticket(ticket.id).await?;
        let html = match transcript::save(self.ctx, self.data, &ticket).await {
            Ok(html) => html,
            Err(err) if is_gone(&err) => None,
            // Deleting now would lose the messages, so this is tried again later.
            Err(err) => return Err(err),
        };
        if let Some(channel) = ticket.channel()
            && let Err(err) = channel.delete(self.ctx).await
            && !is_not_found(&err)
        {
            return Err(err.into());
        }
        db.finish_deleting_ticket(ticket.id).await?;
        let ticket = self.ticket(ticket.id).await?;
        self.log(&ticket, html).await;
        Ok(())
    }

    /// Saves the transcript. A failure is logged, and the ticket keeps its channel anyway.
    async fn save_transcript(&self, ticket: &Ticket) -> Option<String> {
        match transcript::save(self.ctx, self.data, ticket).await {
            Ok(html) => html,
            Err(err) => {
                warn!(?err, ticket = ticket.id, "failed to save a transcript");
                None
            }
        }
    }

    /// Posts the ticket in the log channel, or updates it if it's already there.
    pub async fn log(&self, ticket: &Ticket, html: Option<String>) {
        if let Err(err) = self.try_log(ticket, html).await {
            warn!(?err, ticket = ticket.id, "failed to log a ticket");
        }
    }

    async fn try_log(&self, ticket: &Ticket, html: Option<String>) -> Result<(), Error> {
        let _guard = self.data.tickets.log.lock().await;
        let ticket = &self.ticket(ticket.id).await?;
        let panel = self.panel(ticket);
        let Some(channel) = panel.channel("log") else {
            return Ok(());
        };
        let mut vars = self.vars(ticket).await?;
        vars::for_log(self.data, &self.config, ticket, &mut vars).await?;
        let file = html.map(|html| transcript::file(ticket.id, html));
        let out = template::render(panel.get("log_message"), &vars);

        if let Some((old_channel, message)) = ticket.log() {
            let mut edit = serenity::EditMessage::new()
                .content(out.text())
                .embeds(out.embed().into_iter().collect())
                .allowed_mentions(serenity::CreateAllowedMentions::new());
            if let Some(file) = file.clone() {
                let files = serenity::EditAttachments::new().add(file);
                edit = edit.attachments(files);
            }
            match old_channel.edit_message(self.ctx, message, edit).await {
                Ok(_) => return Ok(()),
                // Someone deleted it, so post a new one.
                Err(err) if is_not_found(&err) => {}
                Err(err) => return Err(err.into()),
            }
        }
        let pings = serenity::CreateAllowedMentions::new().all_roles(panel.is_on("log_pings"));
        let mut message = serenity::CreateMessage::new()
            .content(out.text())
            .allowed_mentions(pings);
        if let Some(embed) = out.embed() {
            message = message.embed(embed);
        }
        if let Some(file) = file {
            message = message.add_file(file);
        }
        let sent = channel.send_message(self.ctx, message).await?;
        let db = &self.data.db;
        db.set_ticket_log(ticket.id, channel, sent.id).await
    }

    async fn ask_rating(&self, ticket: &Ticket, vars: &Vars) -> Result<(), Error> {
        let option = self.option(ticket);
        let now = duration::now();
        if !option.is_on("rating") || !self.data.db.ask_ticket_rating(ticket.id, now).await? {
            return Ok(());
        }
        let buttons = (1..=5).map(|stars| {
            let button = CreateButton::new(format!("t:rate:{}:{stars}", ticket.id))
                .label(stars.to_string())
                .style(color(option.get("rating_color")));
            match emoji(option.get("rating_emoji")) {
                Some(emoji) => button.emoji(emoji),
                None => button,
            }
        });
        let rows = vec![CreateActionRow::Buttons(buttons.collect())];
        if let Some(message) = build(option, "rating_message", vars, true) {
            self.dm(ticket, message.components(rows)).await;
        }
        Ok(())
    }

    pub async fn move_to(
        &self,
        ticket: &Ticket,
        option: &Item,
        who: Option<UserId>,
        reason: &str,
        in_place: bool,
    ) -> Result<String, Error> {
        if option.id == ticket.option_id {
            return Err(notice("The ticket is already there."));
        }
        let Some(panel) = option.parent_id else {
            return Err(notice("That option doesn't exist anymore."));
        };
        if option.is_on("threads") != ticket.is_thread {
            return Err(notice("Tickets can't move between channels and threads."));
        }
        let channels = [self.option(ticket), option].map(|item| item.channel("thread_channel"));
        if ticket.is_thread && channels[0] != channels[1] {
            return Err(notice(
                "That option's threads are in another channel, so the ticket can't move there.",
            ));
        }
        let db = &self.data.db;
        if !db
            .move_ticket(ticket.id, panel, option.id, &option.name)
            .await?
        {
            return Err(notice("Only open tickets can be moved."));
        }
        self.event(ticket, "move", who, reason).await?;
        let ticket = self.ticket(ticket.id).await?;
        let category = self.open_category(&ticket).filter(|_| !in_place);
        self.sync(ticket.id, category).await?;
        if let Some(channel) = ticket.channel().filter(|_| ticket.is_thread) {
            self.add_to_thread(channel, &self.thread_people(&ticket))
                .await;
        }
        self.refresh_controls(&ticket).await;
        let vars = self.vars(&ticket).await?;
        self.tell(&ticket, "move", &vars).await;
        if ticket.claimer().is_none() {
            self.rename_or_warn(&ticket, self.name_template(&ticket), &vars)
                .await;
        }
        Ok(format!("Moved to {}.", option.name))
    }

    /// The name format for a ticket that was just opened.
    pub fn name_template(&self, ticket: &Ticket) -> &str {
        match self.option(ticket).get("ticket_name") {
            "" => self.panel(ticket).get("ticket_name"),
            own => own,
        }
    }

    /// Asks the creator whether the ticket can be closed.
    pub async fn request_close(
        &self,
        ticket: &Ticket,
        staff: UserId,
        secs: Option<u64>,
        reason: &str,
    ) -> Result<String, Error> {
        if !ticket.is_open() {
            return Err(notice("This ticket isn't open."));
        }
        if let Some(old) = ticket.request() {
            self.remove_message(ticket, old).await;
        }
        let ends_at = secs.map(|secs| duration::now() + secs as i64);
        let mut vars = self.vars(ticket).await?;
        let values = [
            ("ticket.reason.requested", reason.to_owned()),
            ("ticket.requester.mention", format!("<@{staff}>")),
            ("ticket.requester.id", staff.to_string()),
            (
                "ticket.closes_at",
                ends_at.map_or(String::new(), |at| format!("<t:{at}:R>")),
            ),
            (
                "ticket.closes_at.short",
                ends_at.map_or(String::new(), |at| format!("<t:{at}:f>")),
            ),
            (
                "ticket.closes_at.raw",
                ends_at.map_or(String::new(), |at| at.to_string()),
            ),
        ];
        for (key, value) in values {
            vars.insert(key.to_owned(), value);
        }
        let option = self.option(ticket);
        let buttons = [("button_close", "agree"), ("button_keep", "keep")]
            .map(|(key, action)| make_button(option, key, format!("t:{action}:{}", ticket.id)));
        let Some(channel) = ticket.channel() else {
            return Err(notice("This ticket has no channel."));
        };
        let author = format!("<@{}>", ticket.author());
        let out = template::render(message_text(option, "close_request"), &vars);
        let mut text = out.text();
        if !text.contains(&author) {
            text = format!("{author} {text}");
        }
        let mut message = serenity::CreateMessage::new()
            .content(text)
            .components(vec![CreateActionRow::Buttons(buttons.into())])
            .allowed_mentions(serenity::CreateAllowedMentions::new().users([ticket.author()]));
        if let Some(embed) = out.embed() {
            message = message.embed(embed);
        }
        let sent = channel.send_message(self.ctx, message).await?;
        self.data
            .db
            .request_ticket_close(ticket.id, sent.id, staff, reason, ends_at)
            .await?;
        Ok("Asked the creator to close the ticket.".to_owned())
    }

    pub async fn end_request(&self, ticket: &Ticket) -> Result<(), Error> {
        let Some(request) = ticket.request() else {
            return Ok(());
        };
        self.data.db.end_ticket_request(ticket.id).await?;
        self.remove_message(ticket, request).await;
        Ok(())
    }

    async fn remove_message(&self, ticket: &Ticket, message: MessageId) {
        if let Some(channel) = ticket.channel()
            && let Err(err) = channel.delete_message(self.ctx, message).await
            && !is_not_found(&err)
        {
            warn!(
                ?err,
                ticket = ticket.id,
                "failed to remove a ticket message"
            );
        }
    }

    /// Applies a change to who was let into a ticket by hand.
    pub async fn set_allowed(&self, ticket: &Ticket, allowed: &[String]) -> Result<(), Error> {
        if !ticket.is_open() {
            return Err(notice(
                "Access can only be changed while the ticket is open.",
            ));
        }
        if ticket.is_thread && allowed.iter().any(|entry| entry.starts_with('r')) {
            return Err(notice("Only members can be added to a thread ticket."));
        }
        let everyone = mark(self.data.guild_id.everyone_role(), true);
        if allowed.contains(&everyone) {
            return Err(notice("Tickets can't be opened up to everyone."));
        }
        // As many as fit in a menu, so the menu never drops someone.
        for letter in ['u', 'r'] {
            let count = allowed.iter().filter(|entry| entry.starts_with(letter));
            if count.count() > 25 {
                return Err(notice("At most 25 members and 25 roles can be added."));
            }
        }
        let before = ticket.allowed_users();
        let db = &self.data.db;
        db.set_ticket_allowed(ticket.id, &allowed.join(" ")).await?;
        self.sync(ticket.id, None).await?;
        let ticket = self.ticket(ticket.id).await?;
        let Some(channel) = ticket.channel().filter(|_| ticket.is_thread) else {
            return Ok(());
        };
        let after = ticket.allowed_users();
        let new = after.iter().filter(|id| !before.contains(id)).copied();
        self.add_to_thread(channel, &new.collect::<Vec<_>>()).await;
        for gone in before.iter().filter(|id| !after.contains(id)) {
            channel.remove_thread_member(self.ctx, *gone).await?;
        }
        Ok(())
    }
}

/// A message's text, where `none` turns it off.
pub fn message_text<'a>(item: &'a Item, key: &str) -> &'a str {
    let text = item.get(key);
    if text.trim().eq_ignore_ascii_case("none") {
        ""
    } else {
        text
    }
}

/// Builds a message, or returns `None` if it's empty. One that `must_exist` because it
/// has buttons gets a short text instead.
pub fn build(
    item: &Item,
    key: &str,
    vars: &Vars,
    must_exist: bool,
) -> Option<serenity::CreateMessage> {
    let out = template::render(message_text(item, key), vars);
    if out.is_empty() && !must_exist {
        return None;
    }
    let mut message = serenity::CreateMessage::new()
        .content(out.text())
        .allowed_mentions(serenity::CreateAllowedMentions::new());
    match out.embed() {
        Some(embed) => message = message.embed(embed),
        None if out.text().is_empty() && must_exist => {
            let name = schema::find(item.kind, key).map_or("Ticket", |setting| setting.name);
            message = message.content(name);
        }
        None => {}
    }
    Some(message)
}

pub fn channel_name(template: &str, vars: &Vars) -> String {
    template::line(template, vars)
        .trim()
        .chars()
        .take(100)
        .collect()
}

fn is_gone(err: &Error) -> bool {
    err.downcast_ref().is_some_and(is_not_found)
}
