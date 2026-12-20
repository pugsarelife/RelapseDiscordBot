//! A small Discord that runs on this computer. The real bot connects to it, and tests act
//! as people: they click what's on screen, fill in forms and run commands.
//!
//! It knows only the requests the bot makes today. Anything else, and anything Discord
//! would refuse, fails the test in `Discord::finish`.

mod rules;
mod server;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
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

pub const VIEW: u64 = 1 << 10;
pub const SEND: u64 = 1 << 11;
const ADMINISTRATOR: u64 = 1 << 3;
const MANAGE_THREADS: u64 = 1 << 34;

const PATIENCE: Duration = Duration::from_secs(20);

#[derive(Default)]
struct State {
    last_id: u64,
    channels: BTreeMap<u64, Value>,
    members: BTreeMap<u64, Value>,
    roles: Vec<Value>,
    messages: BTreeMap<u64, Value>,
    /// Who can see a private answer, by message.
    private: HashMap<u64, u64>,
    thread_members: HashMap<u64, Vec<u64>>,
    commands: Vec<Value>,
    interactions: HashMap<String, Interaction>,
    files: HashMap<String, Vec<u8>>,
    dms_off: Vec<u64>,
    gateway: Option<UnboundedSender<Value>>,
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
        self.members[&id]["user"].clone()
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
        if place["type"] == 12 {
            let parent = self.permissions(person, number(&place["parent_id"]));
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
        }
        self.bot = launch(&self.url, &self.folder);
        self.wait_for_bot().await;
    }

    async fn wait_for_bot(&self) {
        self.until("the bot is online", |state| {
            (!state.commands.is_empty()).then_some(())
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
        let started = Instant::now();
        loop {
            if let Some(found) = check(&self.state()) {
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
    pub fn say(&self, person: u64, channel: u64, words: &str) {
        let mut state = self.state();
        let can = state.permissions(person, channel);
        assert!(can & VIEW != 0 && can & SEND != 0, "they can't write there");
        let payload = json!({ "content": words });
        server::post(&mut state, channel, person, &payload, Vec::new());
    }

    pub fn leave(&self, person: u64) {
        let mut state = self.state();
        let user = state.user(person);
        state.members.remove(&person);
        let event = json!({ "guild_id": SERVER.to_string(), "user": user });
        state.emit("GUILD_MEMBER_REMOVE", event);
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

    /// Runs a command, like `tickets close`.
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
            if (6..=8).contains(&kind) {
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

/// Details of the members (6), channels (7) and roles (8) in an answer.
fn resolve(state: &State, all: impl IntoIterator<Item = (u64, u64)>) -> Value {
    let mut out = json!({ "users": {}, "members": {}, "roles": {}, "channels": {} });
    for (kind, id_) in all {
        let key = id_.to_string();
        match kind {
            6 => {
                let mut member = state.members[&id_].clone();
                out["users"][&key] = member["user"].take();
                member.as_object_mut().unwrap().remove("user");
                out["members"][&key] = member;
            }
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
