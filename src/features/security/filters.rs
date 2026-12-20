//! Deletes messages that break the rules, and punishes who wrote them.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use poise::serenity_prelude as serenity;
use serenity::futures::StreamExt;
use serenity::{ChannelId, MessageId, MessageType, RoleId, UserId};
use tracing::warn;

use super::checks::{self, Words};
use super::rules::{Group, LENGTH, LIMIT, Module, POINTS, Place, Rule, SENTENCE, WINDOW, parse};
use super::{antiraid, names, panel, points};
use crate::confirm::confirm;
use crate::features::moderation::{Sentence, is_not_found, punish};
use crate::modlog::{self, BLUE};
use crate::notice::notice;
use crate::ranks::{Rank, admin, moderator, rank, senior};
use crate::settings::Settings;
use crate::{Context, Data, Error};

/// The filters that look at messages.
const ALL: [Module; 10] = [
    Module::Caps,
    Module::Emoji,
    Module::Links,
    Module::Invites,
    Module::Spoilers,
    Module::Music,
    Module::Mentions,
    Module::Spam,
    Module::Scams,
    Module::Words,
];
const SCAM_WINDOW: Duration = Duration::from_secs(60);
/// The longest time any filter looks back.
const MEMORY: Duration = Duration::from_secs(60);
/// Messages that were already on their way when someone was punished don't count again.
const SAME_MOMENT: Duration = Duration::from_secs(3);
const NOTICE_LIFETIME: Duration = Duration::from_secs(8);

/// What tells a picture apart: its size in bytes and pixels. Names change with each upload.
type Picture = (u32, Option<u32>, Option<u32>);

struct Sent {
    at: Instant,
    channel: ChannelId,
    message: MessageId,
    is_deleted: bool,
}

/// What people posted lately: everything for spam, and by picture for scams.
type Posted = HashMap<(UserId, Vec<Picture>), Vec<Sent>>;

/// What the filters remember.
#[derive(Default)]
pub struct Recent {
    sent: Mutex<Posted>,
    punished: Mutex<HashMap<UserId, Instant>>,
    words: Mutex<Option<Arc<Words>>>,
    /// Whether an invite leads to this server.
    invites: Mutex<HashMap<String, bool>>,
}

/// Messages that were one too many together.
struct Burst {
    messages: Vec<(ChannelId, MessageId)>,
    /// False when it goes on after it was noticed.
    is_new: bool,
}

impl Recent {
    /// Remembers a message. Returns the burst it's part of, if that's big enough.
    fn add(
        &self,
        key: (UserId, Vec<Picture>),
        (channel, message): (ChannelId, MessageId),
        window: Duration,
        is_enough: impl Fn(&[Sent]) -> bool,
    ) -> Option<Burst> {
        let mut all = self.sent.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        all.retain(|_, sent| sent.last().is_some_and(|last| now - last.at < MEMORY));
        let sent = all.entry(key).or_default();
        sent.retain(|sent| now - sent.at < window);
        sent.push(Sent {
            at: now,
            channel,
            message,
            is_deleted: false,
        });
        if !is_enough(sent) {
            return None;
        }
        let is_new = sent.iter().all(|sent| !sent.is_deleted);
        let mut messages = Vec::new();
        for sent in sent.iter_mut().filter(|sent| !sent.is_deleted) {
            sent.is_deleted = true;
            messages.push((sent.channel, sent.message));
        }
        Some(Burst { messages, is_new })
    }

    /// Whether someone wasn't punished a moment ago.
    fn may_punish(&self, user: UserId) -> bool {
        let mut all = self.punished.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        all.retain(|_, at| now - *at < SAME_MOMENT);
        all.insert(user, now).is_none()
    }

    fn words(&self, rule: &Rule) -> Arc<Words> {
        let mut saved = self.words.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(words) = saved.as_ref().filter(|words| words.is_current(rule)) {
            return words.clone();
        }
        saved.insert(Arc::new(Words::new(rule))).clone()
    }
}

/// A new or changed message, as far as filters care.
struct Post<'a> {
    id: MessageId,
    channel: ChannelId,
    author: &'a serenity::User,
    roles: Vec<RoleId>,
    text: String,
    files: &'a [serenity::Attachment],
    /// Edits don't count as another message.
    is_new: bool,
}

pub async fn on_message(
    ctx: &serenity::Context,
    data: &Data,
    message: &serenity::Message,
) -> Result<(), Error> {
    let is_written = matches!(
        message.kind,
        MessageType::Regular | MessageType::InlineReply
    );
    if !is_written || message.author.bot || message.webhook_id.is_some() {
        return Ok(());
    }
    let Some(member) = &message.member else {
        return Ok(());
    };
    let settings = data.db.settings().await?;
    if !is_member(ctx, data, &settings, message.author.id, &member.roles) {
        return Ok(());
    }
    let places = places(ctx, data, message.channel_id);
    if antiraid::on_message(ctx, data, &settings, &places, message).await? {
        return Ok(());
    }
    let mut text = message.content.clone();
    for forwarded in &message.message_snapshots {
        text.push('\n');
        text.push_str(&forwarded.content);
    }
    if let Some(poll) = &message.poll {
        let answers = poll.answers.iter().map(|answer| &answer.poll_media.text);
        for part in std::iter::once(&poll.question.text).chain(answers) {
            text.push('\n');
            text.push_str(part.as_deref().unwrap_or_default());
        }
    }
    let post = Post {
        id: message.id,
        channel: message.channel_id,
        author: &message.author,
        roles: member.roles.clone(),
        text,
        files: &message.attachments,
        is_new: true,
    };
    check(ctx, data, &settings, &places, &post).await
}

pub async fn on_edit(
    ctx: &serenity::Context,
    data: &Data,
    event: &serenity::MessageUpdateEvent,
) -> Result<(), Error> {
    // Discord also sends this when it adds a link preview, which isn't an edit.
    let (Some(author), Some(text), Some(_)) =
        (&event.author, &event.content, event.edited_timestamp)
    else {
        return Ok(());
    };
    if author.bot || event.webhook_id.flatten().is_some() {
        return Ok(());
    }
    let roles = match &event.member {
        Some(Some(member)) => Some(member.roles.clone()),
        _ => ctx.cache.guild(data.guild_id).and_then(|guild| {
            let member = guild.members.get(&author.id);
            member.map(|member| member.roles.clone())
        }),
    };
    let settings = data.db.settings().await?;
    let Some(roles) = roles.filter(|roles| is_member(ctx, data, &settings, author.id, roles))
    else {
        return Ok(());
    };
    let post = Post {
        id: event.id,
        channel: event.channel_id,
        author,
        roles,
        text: text.clone(),
        files: event.attachments.as_deref().unwrap_or_default(),
        is_new: false,
    };
    let places = places(ctx, data, event.channel_id);
    check(ctx, data, &settings, &places, &post).await
}

/// Whether someone isn't staff. If the server isn't known yet, nobody is punished.
fn is_member(
    ctx: &serenity::Context,
    data: &Data,
    settings: &Settings,
    user: UserId,
    roles: &[RoleId],
) -> bool {
    let guild = ctx.cache.guild(data.guild_id);
    guild.is_some_and(|guild| rank(&guild, settings, user, roles) == Rank::Member)
}

/// A channel and what it's in, such as a thread, its channel and the category.
fn places(ctx: &serenity::Context, data: &Data, channel: ChannelId) -> Vec<ChannelId> {
    let mut places = vec![channel];
    let Some(guild) = ctx.cache.guild(data.guild_id) else {
        return places;
    };
    let thread = guild.threads.iter().find(|thread| thread.id == channel);
    let mut next = thread.or_else(|| guild.channels.get(&channel));
    while let Some(parent) = next.and_then(|channel| channel.parent_id) {
        places.push(parent);
        next = guild.channels.get(&parent).filter(|_| places.len() < 3);
    }
    places
}

async fn check(
    ctx: &serenity::Context,
    data: &Data,
    settings: &Settings,
    places: &[ChannelId],
    post: &Post<'_>,
) -> Result<(), Error> {
    let mut hits = Vec::new();
    let mut gone = HashSet::new();
    for module in ALL {
        let Some(rule) = Rule::load(settings, module).at(places) else {
            continue;
        };
        if rule.exempts(&post.roles) {
            continue;
        }
        let Some(burst) = breaks(ctx, data, &rule, post).await else {
            continue;
        };
        gone.extend(burst.messages);
        if burst.is_new {
            hits.push(rule);
        }
    }
    delete(ctx, gone).await;
    let worst = hits
        .iter()
        .max_by_key(|rule| (rule.sentence(), rule.secs(LENGTH)));
    let Some(worst) = worst else { return Ok(()) };

    let user = post.author;
    let sentence = worst.sentence();
    let reason = format!("Filter: {}", worst.spec.name.to_lowercase());
    let is_repeated = sentence > Sentence::Warn && !data.security.filters.may_punish(user.id);
    if is_repeated {
        return Ok(());
    }
    let secs = worst.secs(LENGTH);
    points::report(punish(ctx, data, user, sentence, secs, &reason, false).await);

    let amount = hits.iter().map(|rule| rule.number(POINTS)).max();
    let amount = amount.unwrap_or(0);
    let source = worst.spec.name;
    let told = points::add(ctx, data, settings, user, amount, source, sentence).await?;
    if let Some(text) = told.filter(|_| sentence < Sentence::Kick) {
        tell(ctx.clone(), post.channel, user.id, text);
    }
    Ok(())
}

/// Whether a message breaks a rule, and which messages have to go for it.
async fn breaks(
    ctx: &serenity::Context,
    data: &Data,
    rule: &Rule,
    post: &Post<'_>,
) -> Option<Burst> {
    let (text, limit) = (post.text.as_str(), rule.limit());
    let place = (post.channel, post.id);
    let recent = &data.security.filters;
    let is_hit = match rule.spec.module {
        Module::Caps => checks::capitals(text) >= limit,
        Module::Emoji => checks::emojis(text) >= limit,
        Module::Links => checks::links(text, rule.lines("sites")) >= limit,
        Module::Invites => has_foreign_invite(ctx, data, text).await,
        Module::Spoilers => checks::spoilers(text) >= limit,
        Module::Music => post.files.iter().any(is_music),
        Module::Mentions => checks::mentions(text) >= limit,
        Module::Words => recent.words(rule).matches(text),
        Module::Spam if post.is_new => {
            let window = Duration::from_secs(rule.secs(WINDOW).unwrap_or(5));
            let key = (post.author.id, Vec::new());
            return recent.add(key, place, window, |sent| sent.len() >= limit);
        }
        Module::Scams if post.is_new => {
            let mut pictures: Vec<Picture> = post
                .files
                .iter()
                .filter(|file| file.width.is_some())
                .map(|file| (file.size, file.width, file.height))
                .collect();
            if pictures.is_empty() {
                return None;
            }
            pictures.sort_unstable();
            let key = (post.author.id, pictures);
            return recent.add(key, place, SCAM_WINDOW, |sent| {
                let channels: HashSet<_> = sent.iter().map(|sent| sent.channel).collect();
                channels.len() >= rule.number(LIMIT) as usize
            });
        }
        _ => false,
    };
    is_hit.then(|| Burst {
        messages: vec![place],
        is_new: true,
    })
}

/// Voice messages are sound files too, but they have a length.
fn is_music(file: &serenity::Attachment) -> bool {
    let kind = file.content_type.as_deref().unwrap_or_default();
    file.duration_secs.is_none() && (kind.starts_with("audio/") || checks::is_sound(&file.filename))
}

/// Whether a message has an invite to another server. One that doesn't work counts too.
async fn has_foreign_invite(ctx: &serenity::Context, data: &Data, text: &str) -> bool {
    let codes: HashSet<_> = checks::invites(text).into_iter().collect();
    // Nobody needs this many invites to the same server.
    if codes.len() > 3 {
        return true;
    }
    for code in codes {
        let known = &data.security.filters.invites;
        let lock = || known.lock().unwrap_or_else(PoisonError::into_inner);
        let saved = lock().get(code).copied();
        let is_ours = match saved {
            Some(is_ours) => is_ours,
            None => {
                let invite = ctx.http.get_invite(code, false, false, None).await;
                let guild = invite.ok().and_then(|invite| invite.guild);
                let is_ours = guild.is_some_and(|guild| guild.id == data.guild_id);
                let mut known = lock();
                if known.len() >= 1000 {
                    known.clear();
                }
                known.insert(code.to_owned(), is_ours);
                is_ours
            }
        };
        if !is_ours {
            return true;
        }
    }
    false
}

async fn delete(ctx: &serenity::Context, messages: HashSet<(ChannelId, MessageId)>) {
    let mut channels: HashMap<_, Vec<_>> = HashMap::new();
    for (channel, message) in messages {
        channels.entry(channel).or_default().push(message);
    }
    for (channel, messages) in channels {
        for some in messages.chunks(100) {
            let result = match some {
                [one] => channel.delete_message(ctx, one).await,
                many => channel.delete_messages(ctx, many).await,
            };
            if let Err(err) = result
                && !is_not_found(&err)
            {
                warn!(?err, %channel, "failed to delete filtered messages");
            }
        }
    }
}

/// Tells someone something in a channel, and cleans it up after a while.
fn tell(ctx: serenity::Context, channel: ChannelId, user: UserId, text: String) {
    tokio::spawn(async move {
        let message = serenity::CreateMessage::new()
            .content(format!("<@{user}> {text}"))
            .allowed_mentions(serenity::CreateAllowedMentions::new().users([user]));
        match channel.send_message(&ctx, message).await {
            Ok(message) => {
                tokio::time::sleep(NOTICE_LIFETIME).await;
                delete(&ctx, HashSet::from([(channel, message.id)])).await;
            }
            Err(err) => warn!(?err, %channel, "failed to tell a member their points"),
        }
    });
}

/// Whether `/snipe` must not show a message.
pub async fn hides(data: &Data, message: &serenity::Message) -> Result<bool, Error> {
    let settings = data.db.settings().await?;
    let rule = Rule::load(&settings, Module::Snipe);
    let text = &message.content;
    let is_hidden = |kind| rule.has("hidden", kind);
    let has_file = |check: fn(&serenity::Attachment) -> bool| message.attachments.iter().any(check);
    Ok(!rule.is_on("show")
        || is_hidden("invites") && !checks::invites(text).is_empty()
        || is_hidden("links") && {
            let links = Rule::load(&settings, Module::Links);
            checks::links(text, links.lines("sites")) > 0
        }
        || is_hidden("words") && {
            let words = Rule::load(&settings, Module::Words);
            data.security.filters.words(&words).matches(text)
        }
        || is_hidden("images") && has_file(|file| file.width.is_some())
        || is_hidden("files") && has_file(|_| true)
        || is_hidden("music") && has_file(is_music))
}

/// Whether staff may use `/snipe`.
pub async fn can_snipe(data: &Data) -> Result<bool, Error> {
    Ok(Rule::load(&data.db.settings().await?, Module::Snipe).is_on("show"))
}

/// What can be picked in commands.
#[derive(Clone, Copy, Debug, poise::ChoiceParameter)]
enum Filter {
    #[name = "Capitals"]
    Caps,
    Emoji,
    Links,
    Invites,
    Spoilers,
    #[name = "Music files"]
    Music,
    #[name = "Mass mentions"]
    Mentions,
    Spam,
    #[name = "Scam images"]
    Scams,
    Words,
}

impl Filter {
    fn module(self) -> Module {
        match self {
            Self::Caps => Module::Caps,
            Self::Emoji => Module::Emoji,
            Self::Links => Module::Links,
            Self::Invites => Module::Invites,
            Self::Spoilers => Module::Spoilers,
            Self::Music => Module::Music,
            Self::Mentions => Module::Mentions,
            Self::Spam => Module::Spam,
            Self::Scams => Module::Scams,
            Self::Words => Module::Words,
        }
    }
}

#[derive(Clone, Copy, Debug, poise::ChoiceParameter)]
enum Punishment {
    #[name = "Only delete"]
    Delete,
    Warn,
    Timeout,
    Jail,
    Kick,
    Softban,
    Ban,
}

impl Punishment {
    fn sentence(self) -> Sentence {
        match self {
            Self::Delete => Sentence::Delete,
            Self::Warn => Sentence::Warn,
            Self::Timeout => Sentence::Timeout,
            Self::Jail => Sentence::Jail,
            Self::Kick => Sentence::Kick,
            Self::Softban => Sentence::Softban,
            Self::Ban => Sentence::Ban,
        }
    }
}

/// Delete messages that break the rules
#[poise::command(
    slash_command,
    guild_only,
    subcommands("config", "set", "clear", "word", "filter_names", "filter_points"),
    subcommand_required
)]
pub async fn filter(_: Context<'_>) -> Result<(), Error> {
    Ok(())
}

/// See and change the filters, points and what /snipe hides
#[poise::command(slash_command, guild_only, ephemeral)]
async fn config(
    ctx: Context<'_>,
    #[description = "Open this filter right away"] filter: Option<Filter>,
) -> Result<(), Error> {
    panel::open(ctx, Group::Filter, filter.map(Filter::module)).await
}

/// Change a filter, also for just one channel
#[poise::command(slash_command, guild_only, ephemeral, check = "admin")]
#[allow(clippy::too_many_arguments)] // Each is an option of the command.
async fn set(
    ctx: Context<'_>,
    #[description = "Which filter"] filter: Filter,
    #[description = "Turn it on or off"] on: bool,
    #[description = "Only change it in this channel or category"] channel: Option<
        serenity::GuildChannel,
    >,
    #[description = "How many it takes"] limit: Option<u64>,
    #[description = "What happens to who did it"] punishment: Option<Punishment>,
    #[description = "How long a timeout, jail or ban lasts, such as 10m or 1d"] length: Option<
        String,
    >,
) -> Result<(), Error> {
    let module = filter.module();
    let spec = module.spec();
    let mut values = Vec::new();
    for (key, typed) in [
        (LIMIT, limit.map(|limit| limit.to_string())),
        (SENTENCE, punishment.map(|p| p.sentence().key().to_owned())),
        (LENGTH, length),
    ] {
        let Some(typed) = typed else { continue };
        let Some(setting) = spec.setting(key) else {
            return Err(notice("That filter has no limit."));
        };
        values.push((key, parse(setting, &typed)?));
    }
    let rule = Rule::change(ctx.data(), module, |rule| {
        let Some(channel) = &channel else {
            rule.on = on;
            values
                .into_iter()
                .for_each(|(key, value)| rule.set(key, value));
            return Ok(());
        };
        if rule.places.len() >= 50 && !rule.places.contains_key(&channel.id.get()) {
            return Err(notice("A filter can be different in at most 50 channels."));
        }
        let place = rule.places.entry(channel.id.get()).or_default();
        place.on = on;
        let values = values
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value));
        place.values.extend(values);
        Ok(())
    })
    .await?;
    let place = channel.map_or("everywhere".to_owned(), |channel| {
        format!("in <#{}>", channel.id)
    });
    let summary = match &place[..] {
        "everywhere" => panel::summary(&rule),
        _ => if on { "on" } else { "off" }.to_owned(),
    };
    changed(ctx, &rule, &format!("{place}: {summary}")).await
}

/// Forget what's different in a channel, or in every channel
#[poise::command(slash_command, guild_only, ephemeral, check = "admin")]
async fn clear(
    ctx: Context<'_>,
    #[description = "Which filter"] filter: Filter,
    #[description = "Only this channel or category"] channel: Option<serenity::GuildChannel>,
) -> Result<(), Error> {
    let rule = Rule::change(ctx.data(), filter.module(), |rule| {
        let before = rule.places.len();
        let id = channel.as_ref().map(|channel| channel.id.get());
        rule.places
            .retain(|place, _: &mut Place| id.is_some_and(|id| id != *place));
        if rule.places.len() == before {
            return Err(notice("Nothing is different there."));
        }
        Ok(())
    })
    .await?;
    let place = channel.map_or("everywhere".to_owned(), |channel| {
        format!("in <#{}>", channel.id)
    });
    changed(ctx, &rule, &format!("the same {place} again")).await
}

async fn changed(ctx: Context<'_>, rule: &Rule, what: &str) -> Result<(), Error> {
    let embed = modlog::entry(ctx.author().id, "Filter changed", BLUE)
        .field("Filter", rule.spec.name, true)
        .field("Change", panel::short(what, 1024), false);
    let reply = format!("**{}** filter, {what}.", rule.spec.name);
    modlog::post_and_reply(ctx, embed, reply).await
}

/// Change the word filter's lists
#[poise::command(
    slash_command,
    guild_only,
    subcommands("word_add", "word_remove"),
    subcommand_required
)]
async fn word(_: Context<'_>) -> Result<(), Error> {
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, poise::ChoiceParameter)]
enum List {
    #[name = "Blocked words"]
    Blocked,
    #[name = "Allowed words"]
    Allowed,
    Patterns,
}

impl List {
    fn key(self) -> &'static str {
        match self {
            Self::Blocked => "words",
            Self::Allowed => "allowed",
            Self::Patterns => "patterns",
        }
    }
}

/// Add a word to the filter, and turn it on
#[poise::command(slash_command, guild_only, ephemeral, rename = "add", check = "admin")]
async fn word_add(
    ctx: Context<'_>,
    #[description = "A word or phrase. Use * for any ending or start"]
    #[max_length = 200]
    word: String,
    #[description = "Which list (blocked words by default)"] list: Option<List>,
) -> Result<(), Error> {
    let list = list.unwrap_or(List::Blocked);
    let rule = Rule::change(ctx.data(), Module::Words, |rule| {
        let setting = rule.spec.setting(list.key()).expect("the list exists");
        let before = rule.get(list.key());
        let after = parse(setting, &format!("{before}\n{word}"))?;
        if after == before {
            return Err(notice("That's already on the list."));
        }
        rule.set(list.key(), after);
        // An allowed word alone doesn't filter anything.
        rule.on |= list != List::Allowed;
        Ok(())
    })
    .await?;
    changed(ctx, &rule, &format!("added `{}`", word.trim())).await
}

/// Take a word off the filter
#[poise::command(
    slash_command,
    guild_only,
    ephemeral,
    rename = "remove",
    check = "admin"
)]
async fn word_remove(
    ctx: Context<'_>,
    #[description = "The word, phrase or pattern"] word: String,
) -> Result<(), Error> {
    let word = word.trim();
    let rule = Rule::change(ctx.data(), Module::Words, |rule| {
        let mut is_found = false;
        for key in ["words", "allowed", "patterns"] {
            let lines = rule.lines(key);
            let left: Vec<_> = lines
                .filter(|line| !line.eq_ignore_ascii_case(word))
                .collect();
            let left = left.join("\n");
            if left != rule.get(key) {
                is_found = true;
                rule.set(key, left);
            }
        }
        match is_found {
            true => Ok(()),
            false => Err(notice("That isn't on any list.")),
        }
    })
    .await?;
    changed(ctx, &rule, &format!("removed `{word}`")).await
}

/// Keep names readable
#[poise::command(
    slash_command,
    guild_only,
    rename = "names",
    subcommands("names_config", "names_cleanup"),
    subcommand_required
)]
async fn filter_names(_: Context<'_>) -> Result<(), Error> {
    Ok(())
}

/// Clean names automatically, or stop doing it
#[poise::command(slash_command, guild_only, ephemeral, rename = "config")]
async fn names_config(ctx: Context<'_>) -> Result<(), Error> {
    panel::open(ctx, Group::Filter, Some(Module::Names)).await
}

/// Clean everyone's name once: fancy letters, and symbols in front
#[poise::command(
    slash_command,
    guild_only,
    ephemeral,
    rename = "cleanup",
    check = "admin"
)]
async fn names_cleanup(ctx: Context<'_>) -> Result<(), Error> {
    let question = "Change fancy letters in everyone's name to normal ones, and remove symbols in front? Staff, bots and exempt roles are skipped.";
    if !confirm(ctx, question, "Clean names").await? {
        return Ok(());
    }
    let (discord, data) = (ctx.serenity_context(), ctx.data());
    let settings = data.db.settings().await?;
    let rule = Rule::load(&settings, Module::Names);
    let (mut done, mut failed) = (0, 0);
    let mut members = data.guild_id.members_iter(discord).boxed();
    while let Some(member) = members.next().await {
        let member = member?;
        let named = names::Named::from(&member);
        match names::clean(discord, data, &settings, &rule, &named).await {
            Ok(is_changed) => done += usize::from(is_changed),
            Err(err) => {
                warn!(?err, user = %member.user.id, "failed to clean a name");
                failed += 1;
            }
        }
    }
    let embed = modlog::entry(ctx.author().id, "Names cleaned up", BLUE)
        .field("Changed", done.to_string(), true)
        .field("Failed", failed.to_string(), true);
    let reply = format!("Cleaned {done} name(s). {failed} failed.");
    modlog::post_and_reply(ctx, embed, reply).await
}

/// See or clear a member's points
#[poise::command(
    slash_command,
    guild_only,
    rename = "points",
    subcommands("points_member", "points_clear"),
    subcommand_required
)]
async fn filter_points(_: Context<'_>) -> Result<(), Error> {
    Ok(())
}

/// See how many points a member has, and why
#[poise::command(
    slash_command,
    guild_only,
    ephemeral,
    rename = "member",
    check = "moderator"
)]
async fn points_member(
    ctx: Context<'_>,
    #[description = "Whose points"] member: serenity::User,
) -> Result<(), Error> {
    let db = &ctx.data().db;
    let rule = Rule::load(&db.settings().await?, Module::Points);
    let hits = db.points(member.id, points::since(&rule)).await?;
    let total: i64 = hits.iter().map(|hit| hit.amount).sum();
    let total = (total as u64).min(rule.number("most"));
    let lines = hits.iter().take(15).map(|hit| {
        let (amount, source) = (hit.amount, &hit.source);
        format!("**{amount}** for {source}, <t:{}:R>", hit.created_at)
    });
    let mut text = format!("<@{}> has **{total}** point(s).\n", member.id);
    text.push_str(&lines.collect::<Vec<_>>().join("\n"));
    let embed = serenity::CreateEmbed::new()
        .title("Points")
        .color(BLUE)
        .description(text)
        .field(
            "Escalation",
            panel::short(&points::ladder(&rule), 1024),
            false,
        );
    ctx.send(poise::CreateReply::default().embed(embed)).await?;
    Ok(())
}

/// Take points away from a member
#[poise::command(
    slash_command,
    guild_only,
    ephemeral,
    rename = "clear",
    check = "senior"
)]
async fn points_clear(
    ctx: Context<'_>,
    #[description = "Whose points"] member: serenity::User,
    #[description = "How many (all of them by default)"]
    #[min = 1]
    #[max = 1000]
    amount: Option<u64>,
) -> Result<(), Error> {
    let gone = ctx.data().db.clear_points(member.id, amount).await?;
    if gone == 0 {
        return Err(notice("That member has no points."));
    }
    let embed = modlog::entry(ctx.author().id, "Points cleared", BLUE)
        .field("Member", format!("<@{}>", member.id), true)
        .field("Points", gone.to_string(), true);
    let reply = format!("Took {gone} point(s) from <@{}>.", member.id);
    modlog::post_and_reply(ctx, embed, reply).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_burst_is_noticed_once_and_every_message_goes() {
        let recent = Recent::default();
        let window = Duration::from_millis(150);
        let add = |user, message| {
            let key = (UserId::new(user), Vec::new());
            let place = (ChannelId::new(1), MessageId::new(message));
            let burst = recent.add(key, place, window, |sent| sent.len() >= 3);
            burst.map(|burst| (burst.messages.len(), burst.is_new))
        };
        assert_eq!((add(1, 1), add(1, 2), add(2, 3)), (None, None, None));
        assert_eq!(add(1, 4), Some((3, true)));
        assert_eq!(add(1, 5), Some((1, false)));
        std::thread::sleep(window);
        assert_eq!(add(1, 6), None);
        assert!(recent.may_punish(UserId::new(1)));
        assert!(!recent.may_punish(UserId::new(1)));
        assert!(recent.may_punish(UserId::new(2)));
    }
}
