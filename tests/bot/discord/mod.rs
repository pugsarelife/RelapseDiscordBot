//! A small Discord that runs on this computer. The real bot connects to it, and tests act
//! as people: they click what's on screen, fill in forms and run commands.
//!
//! It knows only the requests the bot makes today. Anything else, and anything Discord
//! would refuse, fails the test in `Discord::finish`.

mod rules;
mod server;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{ConnectOptions, Connection};
use tokio::sync::mpsc::UnboundedSender;

pub const SERVER: u64 = 1000;
pub const BOT: u64 = 2000;

/// People. Each test gets its own server with all of them in it.
pub const OWNER: u64 = 3001;
pub const SAM: u64 = 3002;
pub const TESS: u64 = 3003;
pub const MAYA: u64 = 3004;
pub const NOAH: u64 = 3005;

/// Sam and Tess have this role.
pub const SUPPORT: u64 = 4001;
/// Noah has this role.
pub const HELPERS: u64 = 4002;

pub const TICKETS: u64 = 5001;
pub const HELP: u64 = 5002;
pub const LOG: u64 = 5003;
pub const ARCHIVE: u64 = 5004;
/// Two voice channels.
pub const TALK: u64 = 5005;
pub const VOICE: u64 = 5006;

pub const VIEW: u64 = 1 << 10;
pub const SEND: u64 = 1 << 11;
pub const REACT: u64 = 1 << 6;
pub const ATTACH: u64 = 1 << 15;
const ADMINISTRATOR: u64 = 1 << 3;
const MANAGE_THREADS: u64 = 1 << 34;

const PATIENCE: Duration = Duration::from_secs(40);
/// Some commands start listening for clicks only after they've read their own message back,
/// which takes a person longer to react to than it takes a test.
const REACTION: Duration = Duration::from_millis(300);

#[derive(Default)]
struct State {
    url: String,
    last_id: u64,
    channels: BTreeMap<u64, Value>,
    /// Everyone, including people who left.
    users: BTreeMap<u64, Value>,
    members: BTreeMap<u64, Value>,
    bans: BTreeMap<u64, Value>,
    /// The voice channel people are in.
    voice: BTreeMap<u64, u64>,
    roles: Vec<Value>,
    messages: BTreeMap<u64, Value>,
    /// Who can see a private answer, by message.
    private: HashMap<u64, u64>,
    /// Answers the bot has read back.
    read: HashSet<u64>,
    thread_members: HashMap<u64, Vec<u64>>,
    commands: Vec<Value>,
    interactions: HashMap<String, Interaction>,
    files: HashMap<String, Vec<u8>>,
    /// Files chosen in a command, by ID.
    uploads: HashMap<u64, Value>,
    /// How often the bot changed a channel's name or topic.
    renames: HashMap<u64, u64>,
    dms_off: Vec<u64>,
    gateway: Option<UnboundedSender<Value>>,
    /// Whether the bot was sent the server's details.
    has_server: bool,
    problems: Vec<String>,
}

/// Something a person did, and what they got back.
struct Interaction {
    user: u64,
    channel: u64,
    at: Instant,
    is_form: bool,
    /// The message that was clicked.
    source: Option<u64>,
    /// The kind of answer Discord was given first.
    answered: Option<u64>,
    is_private: bool,
    original: Option<u64>,
    /// What the person sees now.
    shown: Option<Value>,
}

pub struct Discord {
    state: Arc<Mutex<State>>,
    url: String,
    folder: PathBuf,
    bot: Child,
}

impl Drop for Discord {
    fn drop(&mut self) {
        let _ = self.bot.kill();
        let _ = self.bot.wait();
    }
}

impl State {
    fn new_id(&mut self) -> u64 {
        let now = jiff::Timestamp::now().as_millisecond() as u64 - 1_420_070_400_000;
        self.last_id = (self.last_id + 1).max(now << 22);
        self.last_id
    }

    fn emit(&self, event: &str, data: Value) {
        if let Some(gateway) = &self.gateway {
            let _ = gateway.send(json!({ "op": 0, "t": event, "d": data }));
        }
    }

    fn user(&self, id: u64) -> Value {
        self.users[&id].clone()
    }

    fn tell_member(&self, person: u64) {
        let mut event = self.members[&person].clone();
        event["guild_id"] = SERVER.to_string().into();
        self.emit("GUILD_MEMBER_UPDATE", event);
    }

    fn role_ids(&self, person: u64) -> Vec<u64> {
        let roles = self.members.get(&person).map(|member| &member["roles"]);
        let roles = roles.and_then(Value::as_array);
        roles.into_iter().flatten().map(number).collect()
    }

    fn permissions(&self, person: u64, channel: u64) -> u64 {
        let mine = self.role_ids(person);
        let is_mine = |id: u64| id == SERVER || mine.contains(&id);
        let mut can = 0;
        for role in self.roles.iter().filter(|role| is_mine(id(role))) {
            can |= number(&role["permissions"]);
        }
        if person == OWNER || can & ADMINISTRATOR != 0 {
            return u64::MAX;
        }
        let place = &self.channels[&channel];
        if is_thread(place) {
            let parent = self.permissions(person, number(&place["parent_id"]));
            if place["type"] == 11 {
                return parent;
            }
            let is_in = self.thread_members[&channel].contains(&person);
            return match parent & VIEW != 0 && (is_in || parent & MANAGE_THREADS != 0) {
                true => parent,
                false => 0,
            };
        }
        let none = Vec::new();
        let rules = place["permission_overwrites"].as_array().unwrap_or(&none);
        let everyone: &dyn Fn(u64) -> bool = &|id| id == SERVER;
        let roles: &dyn Fn(u64) -> bool = &|id| id != SERVER && mine.contains(&id);
        let member: &dyn Fn(u64) -> bool = &|id| id == person;
        for applies in [everyone, roles, member] {
            let rules = rules.iter().filter(|rule| applies(id(rule)));
            let (mut allow, mut deny) = (0, 0);
            for rule in rules {
                allow |= number(&rule["allow"]);
                deny |= number(&rule["deny"]);
            }
            can = (can & !deny) | allow;
        }
        can
    }

    fn can_see(&self, person: u64, message: u64) -> bool {
        let Some(message_now) = self.messages.get(&message) else {
            return false;
        };
        if let Some(owner) = self.private.get(&message) {
            return *owner == person;
        }
        let channel = number(&message_now["channel_id"]);
        match self.channels.get(&channel) {
            Some(place) if place["type"] == 1 => id(&place["recipients"][0]) == person,
            Some(_) => self.permissions(person, channel) & VIEW != 0,
            None => false,
        }
    }
}

pub fn number(value: &Value) -> u64 {
    match value {
        Value::String(text) => text.parse().unwrap_or(0),
        value => value.as_u64().unwrap_or(0),
    }
}

pub fn id(value: &Value) -> u64 {
    number(&value["id"])
}

fn is_thread(channel: &Value) -> bool {
    channel["type"] == 11 || channel["type"] == 12
}

/// Everything written on a message, with its embeds.
pub fn text(message: &Value) -> String {
    let mut all = vec![message["content"].as_str().unwrap_or_default()];
    for embed in message["embeds"].as_array().into_iter().flatten() {
        all.extend(embed["title"].as_str());
        all.extend(embed["description"].as_str());
        for field in embed["fields"].as_array().into_iter().flatten() {
            all.extend(field["name"].as_str());
            all.extend(field["value"].as_str());
        }
    }
    all.join("\n")
}

fn parts(message: &Value) -> impl Iterator<Item = &Value> {
    let rows = message["components"].as_array().into_iter().flatten();
    rows.flat_map(|row| row["components"].as_array().into_iter().flatten())
}

/// The text on each button that can be clicked.
pub fn buttons(message: &Value) -> Vec<String> {
    let buttons = parts(message).filter(|part| part["type"] == 2 && part["disabled"] != true);
    let labels = buttons.filter_map(|button| button["label"].as_str());
    labels.map(str::to_owned).collect()
}

impl Discord {
    /// Starts a server with a few people, and the bot in it.
    pub async fn start(name: &str) -> Self {
        let state = Arc::new(Mutex::new(server::new_state()));
        let url = server::listen(state.clone()).await;
        let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let bot = launch(&url, &folder);
        let discord = Self {
            state,
            url,
            folder,
            bot,
        };
        discord.wait_for_bot().await;
        discord
    }

    pub async fn restart_bot(&mut self) {
        self.bot.kill().unwrap();
        self.bot.wait().unwrap();
        {
            let mut state = self.state();
            state.commands.clear();
            state.gateway = None;
            state.has_server = false;
        }
        self.bot = launch(&self.url, &self.folder);
        self.wait_for_bot().await;
    }

    async fn wait_for_bot(&self) {
        self.until("the bot is online", |state| {
            (state.has_server && !state.commands.is_empty()).then_some(())
        })
        .await;
    }

    /// Fails if the bot did anything Discord refuses, or logged a problem.
    pub fn finish(mut self) {
        let _ = self.bot.kill();
        let _ = self.bot.wait();
        let mut problems = self.state().problems.clone();
        let log = self.log();
        let bad = log
            .lines()
            .filter(|line| line.contains(" WARN ") || line.contains(" ERROR "));
        problems.extend(bad.map(str::to_owned));
        assert!(problems.is_empty(), "{}", problems.join("\n"));
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.folder.join("bot.log")).unwrap_or_default()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|err| err.into_inner())
    }

    async fn until<T>(&self, what: &str, check: impl Fn(&State) -> Option<T>) -> T {
        self.poll(what, || check(&self.state())).await
    }

    /// Waits for something the bot does by itself.
    pub async fn wait(&self, what: &str, check: impl Fn(&Self) -> bool) {
        self.poll(what, || check(self).then_some(())).await;
    }

    async fn poll<T>(&self, what: &str, check: impl Fn() -> Option<T>) -> T {
        let started = Instant::now();
        loop {
            if let Some(found) = check() {
                return found;
            }
            if started.elapsed() > PATIENCE {
                let problems = self.state().problems.join("\n");
                panic!("waited for: {what}\n{problems}\n{}", self.log());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Waits until a channel that someone can see has a message with this text.
    pub async fn find(&self, person: u64, channel: u64, words: &str) -> Value {
        self.until(&format!("a message with {words:?}"), |state| {
            let mut all = state.messages.iter().rev();
            let found = all.find(|(id, message)| {
                number(&message["channel_id"]) == channel
                    && text(message).contains(words)
                    && state.can_see(person, **id)
            });
            found.map(|(_, message)| message.clone())
        })
        .await
    }

    /// The newest message in a channel that passes a check.
    pub fn latest(&self, channel: u64, check: impl Fn(&Value) -> bool) -> Value {
        let state = self.state();
        let mut all = state.messages.values().rev();
        let found = all.find(|m| number(&m["channel_id"]) == channel && check(m));
        found.expect("no such message").clone()
    }

    /// How many messages a channel has.
    pub fn count(&self, channel: u64) -> usize {
        let state = self.state();
        let all = state.messages.values();
        all.filter(|m| number(&m["channel_id"]) == channel).count()
    }

    /// The text of everything that can be picked in a menu.
    pub fn choices(&self, message: &Value, menu: &str) -> Vec<String> {
        let mut menus = parts(message).filter(|part| part["placeholder"] == menu);
        let options = menus.next().expect("no such menu")["options"].as_array();
        let labels = options
            .unwrap()
            .iter()
            .map(|o| o["label"].as_str().unwrap());
        labels.map(str::to_owned).collect()
    }

    /// Waits for a direct message from the bot.
    pub async fn find_dm(&self, person: u64, words: &str) -> Value {
        let channel = self
            .until("a direct message", |state| dm_channel(state, person))
            .await;
        self.find(person, channel, words).await
    }

    pub fn has_dms(&self, person: u64) -> bool {
        dm_channel(&self.state(), person).is_some()
    }

    pub fn turn_off_dms(&self, person: u64) {
        self.state().dms_off.push(person);
    }

    /// A message as it looks now, or `None` if it was deleted.
    pub fn now(&self, message: &Value) -> Option<Value> {
        self.state().messages.get(&id(message)).cloned()
    }

    pub async fn gone(&self, channel: u64) {
        self.until("the channel is deleted", |state| {
            (!state.channels.contains_key(&channel)).then_some(())
        })
        .await;
    }

    pub fn channel(&self, channel: u64) -> Value {
        self.state().channels[&channel].clone()
    }

    pub fn can(&self, person: u64, permission: u64, channel: u64) -> bool {
        self.state().permissions(person, channel) & permission != 0
    }

    pub fn file(&self, message: &Value) -> String {
        let url = message["attachments"][0]["url"].as_str();
        let url = url.expect("the message has no file");
        String::from_utf8(self.state().files[url].clone()).unwrap()
    }

    /// Writes a message.
    pub fn say(&self, person: u64, channel: u64, words: &str) -> Value {
        let mut state = self.state();
        let can = state.permissions(person, channel);
        assert!(can & VIEW != 0 && can & SEND != 0, "they can't write there");
        let payload = json!({ "content": words });
        server::post(&mut state, channel, person, &payload, Vec::new())
    }

    /// Writes a message with files.
    pub fn attach(&self, person: u64, channel: u64, words: &str, files: &[(&str, &str)]) -> Value {
        let files = files.iter().map(|(name, contents)| {
            let contents = contents.as_bytes().to_vec();
            ((*name).to_owned(), contents)
        });
        let payload = json!({ "content": words });
        server::post(
            &mut self.state(),
            channel,
            person,
            &payload,
            files.collect(),
        )
    }

    /// Changes a message someone wrote earlier.
    pub fn rewrite(&self, message: &Value, words: &str) {
        let payload = json!({ "content": words });
        server::edit(&mut self.state(), id(message), &payload, Vec::new()).unwrap();
    }

    pub fn erase(&self, message: &Value) {
        server::remove(&mut self.state(), id(message)).unwrap();
    }

    /// Makes a message look older than it is.
    pub fn backdate(&self, message: &Value, days: i64) {
        let sent = jiff::Timestamp::now().as_second() - days * 24 * 60 * 60;
        let sent = jiff::Timestamp::from_second(sent).unwrap().to_string();
        let mut state = self.state();
        state.messages.get_mut(&id(message)).unwrap()["timestamp"] = sent.into();
    }

    pub fn react(&self, message: &Value, emoji: &str) {
        let mut state = self.state();
        server::react(state.messages.get_mut(&id(message)).unwrap(), emoji);
    }

    /// Takes a reaction off a message again.
    pub fn unreact(&self, person: u64, message: &Value, emoji: &str) {
        let mut state = self.state();
        let found = state.messages.get_mut(&id(message)).unwrap();
        let reactions = found["reactions"].as_array_mut().unwrap();
        reactions.retain(|reaction| reaction["emoji"]["name"] != emoji);
        let event = json!({
            "user_id": person.to_string(), "channel_id": message["channel_id"],
            "message_id": message["id"], "guild_id": SERVER.to_string(), "type": 0,
            "emoji": { "id": null, "name": emoji }, "burst": false,
        });
        state.emit("MESSAGE_REACTION_REMOVE", event);
    }

    /// The link people get with "Copy message link".
    pub fn link(&self, message: &Value) -> Value {
        let (channel, message) = (number(&message["channel_id"]), id(message));
        format!("https://discord.com/channels/{SERVER}/{channel}/{message}").into()
    }

    pub fn leave(&self, person: u64) {
        server::remove_member(&mut self.state(), person);
    }

    /// Joins without any roles or nickname, like everyone does.
    pub fn join(&self, person: u64) {
        let mut state = self.state();
        let member = json!({
            "user": state.user(person), "roles": [], "joined_at": "2026-01-01T00:00:00Z",
            "deaf": false, "mute": false, "flags": 0, "nick": null,
        });
        state.members.insert(person, member.clone());
        let mut event = member;
        event["guild_id"] = SERVER.to_string().into();
        state.emit("GUILD_MEMBER_ADD", event);
    }

    /// Makes an account that isn't in the server yet. New ones were made just now.
    pub fn add_user(&self, name: &str, is_new: bool, has_avatar: bool, is_bot: bool) -> u64 {
        let mut state = self.state();
        let id = match is_new {
            true => state.new_id(),
            false => 8000 + state.users.len() as u64,
        };
        let avatar = has_avatar.then_some("0123456789abcdef0123456789abcdef");
        let user = json!({
            "id": id.to_string(), "username": name, "discriminator": "0",
            "global_name": null, "avatar": avatar, "bot": is_bot,
        });
        state.users.insert(id, user);
        id
    }

    /// Changes when someone joined to now.
    pub fn joined_now(&self, person: u64) {
        let now = jiff::Timestamp::now().to_string();
        self.state().members.get_mut(&person).unwrap()["joined_at"] = now.into();
    }

    pub fn add_role(&self, name: &str, permissions: u64) -> u64 {
        let mut state = self.state();
        let id = state.new_id();
        // Below the bot, like a role that was just made.
        let role = json!({
            "id": id.to_string(), "name": name, "permissions": permissions.to_string(),
            "position": 2, "color": 0, "colors": { "primary_color": 0 },
            "hoist": false, "managed": false, "mentionable": false,
        });
        state.roles.push(role.clone());
        let event = json!({ "guild_id": SERVER.to_string(), "role": role });
        state.emit("GUILD_ROLE_CREATE", event);
        id
    }

    /// The permissions a role has.
    pub fn role_permissions(&self, role: u64) -> u64 {
        let state = self.state();
        let found = state.roles.iter().find(|known| id(known) == role);
        number(&found.unwrap()["permissions"])
    }

    /// Reports something a person did in Discord itself. The numbers are Discord's.
    pub fn audit(&self, who: u64, action: u64, target: u64, more: Value) {
        let mut state = self.state();
        let mut entry = json!({
            "id": state.new_id().to_string(), "guild_id": SERVER.to_string(),
            "user_id": who.to_string(), "target_id": target.to_string(),
            "action_type": action,
        });
        for (key, value) in more.as_object().into_iter().flatten() {
            entry[key] = value.clone();
        }
        state.emit("GUILD_AUDIT_LOG_ENTRY_CREATE", entry);
    }

    pub fn name(&self, person: u64) -> Value {
        self.state().members[&person]["nick"].clone()
    }

    /// Someone changes their own nickname.
    pub fn rename(&self, person: u64, name: &str) {
        let mut state = self.state();
        state.members.get_mut(&person).unwrap()["nick"] = name.into();
        state.tell_member(person);
    }

    /// Gives someone exactly these roles by hand.
    pub fn set_roles(&self, person: u64, roles: &[u64]) {
        let roles: Vec<_> = roles.iter().map(u64::to_string).collect();
        let mut state = self.state();
        state.members.get_mut(&person).unwrap()["roles"] = json!(roles);
        state.tell_member(person);
    }

    /// `None` if they aren't in the server.
    pub fn member(&self, person: u64) -> Option<Value> {
        self.state().members.get(&person).cloned()
    }

    pub fn has_role(&self, person: u64, name: &str) -> bool {
        let state = self.state();
        let mut roles = state.roles.iter().filter(|role| role["name"] == name);
        roles.any(|role| state.role_ids(person).contains(&id(role)))
    }

    pub fn is_banned(&self, person: u64) -> bool {
        self.state().bans.contains_key(&person)
    }

    /// Lifts a ban in Discord itself, without the bot.
    pub fn unban(&self, person: u64) {
        server::lift_ban(&mut self.state(), person).unwrap();
    }

    pub fn join_voice(&self, person: u64, channel: u64) {
        let mut state = self.state();
        state.voice.insert(person, channel);
        state.emit("VOICE_STATE_UPDATE", server::voice(person, Some(channel)));
    }

    pub fn in_voice(&self, person: u64) -> Option<u64> {
        self.state().voice.get(&person).copied()
    }

    /// Makes a channel by hand.
    pub fn add_channel(&self, name: &str) -> u64 {
        id(&server::add_channel(
            &mut self.state(),
            &json!({ "name": name }),
        ))
    }

    /// Deletes a channel by hand.
    pub fn remove_channel(&self, channel: u64) {
        server::remove_channel(&mut self.state(), channel);
    }

    /// Drags a channel into another category.
    pub fn move_channel(&self, channel: u64, category: u64) {
        let mut state = self.state();
        let found = state.channels.get_mut(&channel).unwrap();
        found["parent_id"] = category.to_string().into();
        let event = found.clone();
        state.emit("CHANNEL_UPDATE", event);
    }

    /// Bans people who were never here.
    pub fn ban_strangers(&self, count: u64) {
        let mut state = self.state();
        for person in 10_000..10_000 + count {
            let user = json!({
                "id": person.to_string(), "username": format!("stranger{person}"),
                "discriminator": "0", "global_name": null, "avatar": null, "bot": false,
            });
            state.users.insert(person, user.clone());
            let ban = json!({ "reason": null, "user": user });
            state.bans.insert(person, ban);
        }
    }

    pub fn bans(&self) -> usize {
        self.state().bans.len()
    }

    pub fn find_channel(&self, name: &str) -> Option<u64> {
        let state = self.state();
        let mut all = state.channels.iter();
        all.find(|(_, channel)| channel["name"] == name)
            .map(|(id, _)| *id)
    }

    /// Starts a public thread.
    pub fn add_thread(&self, person: u64, channel: u64, name: &str) -> u64 {
        let body = json!({ "type": 11, "name": name, "auto_archive_duration": 1440 });
        id(&server::add_thread(
            &mut self.state(),
            channel,
            person,
            &body,
        ))
    }

    /// Closes a thread, as Discord does by itself after a while.
    pub fn archive(&self, thread: u64) {
        let mut state = self.state();
        let found = state.channels.get_mut(&thread).unwrap();
        found["thread_metadata"]["archived"] = true.into();
        let event = found.clone();
        state.emit("THREAD_UPDATE", event);
    }

    pub fn is_in_thread(&self, person: u64, thread: u64) -> bool {
        self.state().thread_members[&thread].contains(&person)
    }

    /// Chooses a file for a command's option.
    pub fn choose_file(&self, name: &str, bytes: &[u8]) -> Value {
        let mut state = self.state();
        let files = vec![(name.to_owned(), bytes.to_vec())];
        let file = server::upload(&mut state, files).remove(0);
        state.uploads.insert(id(&file), file.clone());
        file["id"].clone()
    }

    /// Changes the bot's database, to make time pass. Waits until there's something to change.
    pub async fn sql(&self, query: &'static str) {
        let file = self.folder.join(format!("relapse-{SERVER}.db"));
        let options = SqliteConnectOptions::new().filename(file);
        let mut db = options.connect().await.unwrap();
        let started = Instant::now();
        while sqlx::query(query)
            .execute(&mut db)
            .await
            .unwrap()
            .rows_affected()
            == 0
        {
            assert!(started.elapsed() < PATIENCE, "nothing changed: {query}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        db.close().await.unwrap();
    }

    /// The full name of every command, like `tickets notes add`.
    pub fn commands(&self) -> Vec<String> {
        fn add(all: &mut Vec<String>, path: &str, command: &Value) {
            let path = format!("{path} {}", command["name"].as_str().unwrap());
            let inside = command["options"].as_array().into_iter().flatten();
            let inside: Vec<_> = inside.filter(|o| number(&o["type"]) <= 2).collect();
            if inside.is_empty() {
                all.push(path.trim().to_owned());
            }
            for command in inside {
                add(all, &path, command);
            }
        }
        let mut all = Vec::new();
        for command in &self.state().commands {
            add(&mut all, "", command);
        }
        all
    }

    /// Clicks a button by its text.
    pub async fn click(&self, person: u64, message: &Value, label: &str) -> Value {
        let message = self.on_screen(person, message);
        let mut buttons = parts(&message).filter(|part| part["type"] == 2);
        let button = buttons
            .find(|button| button["label"] == label)
            .unwrap_or_else(|| panic!("no {label:?} button, only {:?}", self::buttons(&message)));
        assert_ne!(button["disabled"], true, "{label:?} is turned off");
        let data = json!({ "component_type": 2, "custom_id": button["custom_id"] });
        self.act(person, 3, data, Some(&message), 0).await
    }

    /// Picks from a menu, found by its text. Members, roles and channels are given by ID.
    pub async fn pick(
        &self,
        person: u64,
        message: &Value,
        menu: &str,
        picks: &[impl ToString],
    ) -> Value {
        let message = self.on_screen(person, message);
        let mut menus = parts(&message).filter(|part| part["type"] != 2);
        let menu = menus
            .find(|part| part["placeholder"] == menu)
            .unwrap_or_else(|| panic!("no {menu:?} menu on: {message}"));
        let picks: Vec<_> = picks.iter().map(ToString::to_string).collect();
        let min = menu["min_values"].as_u64().unwrap_or(1) as usize;
        let max = menu["max_values"].as_u64().unwrap_or(1) as usize;
        assert!((min..=max).contains(&picks.len()), "pick {min} to {max}");
        let mut data = json!({ "component_type": menu["type"], "custom_id": menu["custom_id"] });
        if menu["type"] == 3 {
            let options = menu["options"].as_array().unwrap();
            let values = picks.iter().map(|pick| {
                let option = options.iter().find(|option| option["label"] == **pick);
                option.unwrap_or_else(|| panic!("no {pick:?} in {options:?}"))["value"].clone()
            });
            data["values"] = values.collect();
        } else {
            data["values"] = json!(picks);
            let kind = match number(&menu["type"]) {
                5 => 6,
                6 => 8,
                _ => 7,
            };
            let picked = picks.iter().map(|pick| (kind, pick.parse().unwrap()));
            data["resolved"] = resolve(&self.state(), picked);
        }
        self.act(person, 3, data, Some(&message), 0).await
    }

    /// Sends a form, with answers found by their question. The rest stays as it was.
    pub async fn submit(&self, person: u64, form: &Value, answers: &[(&str, &str)]) -> Value {
        assert!(form["title"].is_string(), "that isn't a form: {form}");
        for (label, _) in answers {
            let known = parts(form).any(|input| input["label"] == *label);
            assert!(known, "no {label:?} question in {form}");
        }
        let rows = parts(form).map(|input| {
            let answer = answers.iter().find(|(label, _)| input["label"] == *label);
            let old = input["value"].as_str().unwrap_or_default();
            let value = answer.map_or(old, |(_, value)| value);
            let length = value.chars().count() as u64;
            let min = input["min_length"].as_u64().unwrap_or(0);
            let max = input["max_length"].as_u64().unwrap_or(4000);
            let is_needed = input["required"] != false;
            assert!(length > 0 || !is_needed, "{} is required", input["label"]);
            assert!(length == 0 || (min..=max).contains(&length), "wrong length");
            let input = json!({ "type": 4, "custom_id": input["custom_id"], "value": value });
            json!({ "type": 1, "components": [input] })
        });
        let rows: Vec<_> = rows.collect();
        let data = json!({ "custom_id": form["custom_id"], "components": rows });
        let source = Some(&form["message"]).filter(|message| message.is_object());
        let channel = number(&form["channel_id"]);
        self.act(person, 5, data, source, channel).await
    }

    /// Runs a command, like `tickets close`. Members, roles and channels are given by ID, and
    /// choices by their name.
    pub async fn run(
        &self,
        person: u64,
        channel: u64,
        command: &str,
        options: &[(&str, Value)],
    ) -> Value {
        let data = self.command(command, options, None);
        self.act(person, 2, data, None, channel).await
    }

    /// Types in a command's option, and returns the suggestions.
    pub async fn suggestions(
        &self,
        person: u64,
        channel: u64,
        command: &str,
        option: &str,
        typed: &str,
    ) -> Vec<Value> {
        let options = [(option, json!(typed))];
        let data = self.command(command, &options, Some(option));
        let answer = self.act(person, 4, data, None, channel).await;
        answer["choices"].as_array().unwrap().clone()
    }

    fn command(&self, path: &str, given: &[(&str, Value)], typing: Option<&str>) -> Value {
        let state = self.state();
        let mut names = path.split(' ');
        let root = names.next().unwrap();
        let mut found = state.commands.iter().find(|c| c["name"] == root);
        let mut steps = Vec::new();
        for name in names {
            let options = found.and_then(|command| command["options"].as_array());
            found = options.and_then(|all| all.iter().find(|option| option["name"] == name));
            steps.push(name);
        }
        let found = found.unwrap_or_else(|| panic!("there's no /{path}"));
        let none = Vec::new();
        let known = found["options"].as_array().unwrap_or(&none);
        for option in known.iter().filter(|option| option["required"] == true) {
            let is_given = given.iter().any(|(name, _)| option["name"] == *name);
            assert!(is_given || typing.is_some(), "/{path} needs {option}");
        }
        let mut entities = Vec::new();
        let given = given.iter().map(|(name, value)| {
            let option = known.iter().find(|option| option["name"] == *name);
            let option = option.unwrap_or_else(|| panic!("/{path} has no {name}"));
            let kind = number(&option["type"]);
            let mut value = value.clone();
            if let Some(choices) = option["choices"].as_array().filter(|c| !c.is_empty()) {
                let choice = choices.iter().find(|choice| choice["name"] == value);
                value =
                    choice.unwrap_or_else(|| panic!("no {value} in {choices:?}"))["value"].clone();
            }
            if let Some(types) = option["channel_types"].as_array().filter(|t| !t.is_empty()) {
                let picked = &state.channels[&number(&value)]["type"];
                assert!(
                    types.contains(picked),
                    "/{path} doesn't take that kind of channel"
                );
            }
            let length = value.as_str().map_or(0, |text| text.chars().count()) as u64;
            let max = option["max_length"].as_u64().unwrap_or(6000);
            assert!(length <= max, "{name} is over {max} characters");
            if (6..=8).contains(&kind) || kind == 11 {
                entities.push((kind, number(&value)));
                value = number(&value).to_string().into();
            }
            let mut given = json!({ "name": name, "type": kind, "value": value });
            if typing == Some(*name) {
                given["focused"] = true.into();
            }
            given
        });
        let mut options: Value = given.collect();
        for (depth, name) in steps.iter().enumerate().rev() {
            // A group holds subcommands.
            let kind = if depth + 1 == steps.len() { 1 } else { 2 };
            options = json!([{ "name": name, "type": kind, "options": options }]);
        }
        let resolved = resolve(&state, entities);
        json!({ "id": "9000", "name": root, "type": 1, "options": options, "resolved": resolved })
    }

    /// The message as it is now. Fails if the person couldn't click it.
    fn on_screen(&self, person: u64, message: &Value) -> Value {
        let state = self.state();
        assert!(
            state.can_see(person, id(message)),
            "they can't see: {message}"
        );
        state.messages[&id(message)].clone()
    }

    /// Tells the bot what someone did, and waits for what they see next.
    async fn act(
        &self,
        person: u64,
        kind: u64,
        data: Value,
        source: Option<&Value>,
        channel: u64,
    ) -> Value {
        let custom_id = data["custom_id"].as_str().unwrap_or_default();
        // Ticket and security buttons always work. The others belong to a command that's still running.
        if matches!(kind, 3 | 5)
            && !["t:", "s:"]
                .iter()
                .any(|start| custom_id.starts_with(start))
        {
            if let Some(message) = source {
                self.until("the bot listens for clicks", |state| {
                    state.read.contains(&id(message)).then_some(())
                })
                .await;
            }
            tokio::time::sleep(REACTION).await;
        }
        let token = {
            let mut state = self.state();
            let channel = source.map_or(channel, |message| number(&message["channel_id"]));
            let new = state.new_id();
            let token = format!("token-{new}");
            let place = state.channels[&channel].clone();
            let mut event = json!({
                "id": new.to_string(),
                "application_id": BOT.to_string(),
                "type": kind,
                "token": token,
                "version": 1,
                "data": data,
                "channel_id": channel.to_string(),
                "channel": place,
                "app_permissions": ADMINISTRATOR.to_string(),
                "locale": "en-US",
                "entitlements": [],
                "authorizing_integration_owners": {},
                "attachment_size_limit": 10_485_760,
            });
            if let Some(message) = source {
                event["message"] = message.clone();
            }
            if place["type"] == 1 {
                event["user"] = state.user(person);
                event["context"] = 1.into();
            } else {
                let can = state.permissions(person, channel) & (u64::MAX >> 14);
                let mut member = state.members[&person].clone();
                member["permissions"] = can.to_string().into();
                event["channel"]["permissions"] = can.to_string().into();
                event["guild_id"] = SERVER.to_string().into();
                event["guild_locale"] = "en-US".into();
                event["context"] = 0.into();
                event["member"] = member;
            }
            let interaction = Interaction {
                user: person,
                channel,
                at: Instant::now(),
                is_form: kind == 5,
                source: source.map(id),
                answered: None,
                is_private: false,
                original: None,
                shown: None,
            };
            state.interactions.insert(token.clone(), interaction);
            state.emit("INTERACTION_CREATE", event);
            token
        };
        self.until("an answer from the bot", |state| {
            state.interactions[&token].shown.clone()
        })
        .await
    }
}

fn dm_channel(state: &State, person: u64) -> Option<u64> {
    let mut all = state.channels.iter();
    let found = all.find(|(_, c)| c["type"] == 1 && id(&c["recipients"][0]) == person);
    found.map(|(id, _)| *id)
}

/// Details of the members (6), channels (7), roles (8) and files (11) in an answer.
fn resolve(state: &State, all: impl IntoIterator<Item = (u64, u64)>) -> Value {
    let mut out =
        json!({ "users": {}, "members": {}, "roles": {}, "channels": {}, "attachments": {} });
    for (kind, id_) in all {
        let key = id_.to_string();
        match kind {
            6 => {
                out["users"][&key] = state.user(id_);
                if let Some(mut member) = state.members.get(&id_).cloned() {
                    member.as_object_mut().unwrap().remove("user");
                    out["members"][&key] = member;
                }
            }
            11 => out["attachments"][&key] = state.uploads[&id_].clone(),
            8 => {
                let role = state.roles.iter().find(|role| id(role) == id_);
                out["roles"][&key] = role.expect("no such role").clone();
            }
            _ => {
                let mut channel = state.channels[&id_].clone();
                channel["permissions"] = "0".into();
                out["channels"][&key] = channel;
            }
        }
    }
    out
}

fn launch(url: &str, folder: &PathBuf) -> Child {
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(folder.join("bot.log"))
        .unwrap();
    Command::new(env!("CARGO_BIN_EXE_relapse-bot"))
        .current_dir(folder)
        .env("DISCORD_TOKEN", "test")
        .env("GUILD_ID", SERVER.to_string())
        .env("DISCORD_API_URL", url)
        .env("RUST_LOG", "info")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .spawn()
        .unwrap()
}
