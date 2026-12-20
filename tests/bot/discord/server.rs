//! The requests and events between Discord and the bot.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::to_bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{FromRequest, Multipart, Request};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::{
    ADMINISTRATOR, ARCHIVE, ATTACH, BOT, HELP, HELPERS, LOG, MAYA, NOAH, OWNER, REACT, SAM, SEND,
    SERVER, SUPPORT, State, TALK, TESS, TICKETS, VIEW, VOICE, id, is_thread, number, rules,
};

type Shared = Arc<Mutex<State>>;
type Files = Vec<(String, Vec<u8>)>;
/// A status and error code Discord answers with, and why.
type Refusal = (u16, u64, String);

const PRIVATE: u64 = 1 << 6;
/// Discord drops an interaction that isn't answered by then.
const ANSWER_WITHIN: Duration = Duration::from_secs(3);

pub fn new_state() -> State {
    let mut state = State::default();
    let role = |id: u64, name: &str, permissions: u64, position: u64| {
        json!({
            "id": id.to_string(), "name": name, "permissions": permissions.to_string(),
            "position": position, "color": 0, "colors": { "primary_color": 0 },
            "hoist": false, "managed": false, "mentionable": false,
        })
    };
    state.roles = vec![
        role(SERVER, "@everyone", VIEW | SEND | ATTACH | REACT, 0),
        role(HELPERS, "Helpers", 0, 1),
        role(SUPPORT, "Support", 0, 2),
        role(BOT, "Relapse", ADMINISTRATOR, 3),
    ];
    for (id, name, roles) in [
        (BOT, "relapse", vec![BOT]),
        (OWNER, "owner", vec![]),
        (SAM, "sam", vec![SUPPORT]),
        (TESS, "tess", vec![SUPPORT]),
        (MAYA, "maya", vec![]),
        (NOAH, "noah", vec![HELPERS]),
    ] {
        let roles: Vec<_> = roles.iter().map(u64::to_string).collect();
        let user = json!({
            "id": id.to_string(), "username": name, "discriminator": "0",
            "global_name": null, "avatar": null, "bot": id == BOT,
        });
        let member = json!({
            "user": user, "roles": roles, "joined_at": "2026-01-01T00:00:00Z",
            "deaf": false, "mute": false, "flags": 0, "nick": null,
        });
        state.users.insert(id, member["user"].clone());
        state.members.insert(id, member);
    }
    for (id, name, kind) in [
        (TICKETS, "Tickets", 4),
        (HELP, "help", 0),
        (LOG, "ticket-log", 0),
        (ARCHIVE, "Archive", 4),
        (TALK, "Talk", 2),
        (VOICE, "Voice", 2),
    ] {
        let channel = json!({
            "id": id.to_string(), "guild_id": SERVER.to_string(), "name": name, "type": kind,
            "permission_overwrites": [], "position": 0, "parent_id": null,
        });
        state.channels.insert(id, channel);
    }
    state
}

pub async fn listen(state: Shared) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    state.lock().unwrap().url = format!("http://{address}");
    let gateway = state.clone();
    let app = Router::new()
        .route(
            "/gateway",
            any(move |upgrade: WebSocketUpgrade| async move {
                upgrade.on_upgrade(|socket| talk(socket, gateway))
            }),
        )
        .fallback(move |request: Request| answer(request, state, format!("ws://{address}")));
    tokio::spawn(async move { axum::serve(listener, app).await });
    format!("http://{address}")
}

/// One connection of the bot.
async fn talk(mut socket: WebSocket, shared: Shared) {
    let (send, mut events) = mpsc::unbounded_channel::<Value>();
    let hello = json!({ "op": 10, "d": { "heartbeat_interval": 40_000 } });
    send.send(hello).unwrap();
    let mut count = 0;
    loop {
        tokio::select! {
            Some(mut event) = events.recv() => {
                if event["op"] == 0 {
                    count += 1;
                    event["s"] = count.into();
                }
                if socket.send(Message::Text(event.to_string().into())).await.is_err() {
                    return;
                }
            }
            received = socket.recv() => {
                let Some(Ok(message)) = received else { return };
                let Ok(text) = message.to_text() else { continue };
                let request: Value = serde_json::from_str(text).unwrap_or_default();
                match number(&request["op"]) {
                    1 if request["op"].is_u64() => {
                        let _ = send.send(json!({ "op": 11 }));
                    }
                    2 => {
                        let mut state = shared.lock().unwrap();
                        state.gateway = Some(send.clone());
                        log_in(&state);
                        drop(state);
                        tokio::spawn(send_server(shared.clone()));
                    }
                    _ => {}
                }
            }
        }
    }
}

fn log_in(state: &State) {
    state.emit(
        "READY",
        json!({
            "v": 10,
            "user": state.user(BOT),
            "guilds": [{ "id": SERVER.to_string(), "unavailable": true }],
            "session_id": "session",
            "resume_gateway_url": "ws://127.0.0.1:1",
            "shard": [0, 1],
            "application": { "id": BOT.to_string(), "flags": 0 },
        }),
    );
}

/// Sends the server's details. Discord does this a while after the bot is logged in.
async fn send_server(state: Shared) {
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let mut state = state.lock().unwrap();
    state.has_server = true;
    let (threads, channels): (Vec<&Value>, Vec<&Value>) = state
        .channels
        .values()
        .filter(|channel| channel["type"] != 1)
        .partition(|channel| is_thread(channel));
    let members: Vec<_> = state.members.values().collect();
    let voice: Vec<_> = state
        .voice
        .iter()
        .map(|(p, c)| voice(*p, Some(*c)))
        .collect();
    state.emit(
        "GUILD_CREATE",
        json!({
            "id": SERVER.to_string(), "name": "Test server", "owner_id": OWNER.to_string(),
            "afk_timeout": 300, "verification_level": 0, "default_message_notifications": 1,
            "explicit_content_filter": 0, "roles": state.roles, "emojis": [], "features": [],
            "mfa_level": 0, "system_channel_flags": 0, "premium_tier": 0,
            "preferred_locale": "en-US", "nsfw_level": 0, "stickers": [],
            "premium_progress_bar_enabled": false, "joined_at": "2026-01-01T00:00:00Z",
            "large": false, "member_count": members.len(), "voice_states": voice,
            "members": members, "channels": channels, "threads": threads, "presences": [],
            "stage_instances": [], "guild_scheduled_events": [],
        }),
    );
}

/// Where someone is in voice.
pub fn voice(person: u64, channel: Option<u64>) -> Value {
    json!({
        "guild_id": SERVER.to_string(), "user_id": person.to_string(),
        "channel_id": channel.map(|id| id.to_string()), "session_id": "voice",
        "deaf": false, "mute": false, "self_deaf": false, "self_mute": false,
        "self_video": false, "suppress": false, "request_to_speak_timestamp": null,
    })
}

async fn read(request: Request) -> (Value, Files) {
    let kind = request.headers().get(header::CONTENT_TYPE);
    let is_multipart = kind.is_some_and(|kind| kind.as_bytes().starts_with(b"multipart"));
    if !is_multipart {
        let body = to_bytes(request.into_body(), usize::MAX).await.unwrap();
        return (
            serde_json::from_slice(&body).unwrap_or_default(),
            Vec::new(),
        );
    }
    let mut body = Value::Null;
    let mut files = Vec::new();
    let mut parts = Multipart::from_request(request, &()).await.unwrap();
    while let Some(part) = parts.next_field().await.unwrap() {
        let name = part.file_name().map(str::to_owned);
        let bytes = part.bytes().await.unwrap().to_vec();
        match name {
            Some(name) => files.push((name, bytes)),
            None => body = serde_json::from_slice(&bytes).unwrap(),
        }
    }
    (body, files)
}

async fn answer(request: Request, state: Shared, gateway: String) -> Response {
    let method = request.method().to_string();
    let path = request.uri().path().to_owned();
    let query = request.uri().query().unwrap_or_default();
    let query: HashMap<_, _> = query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .map(|(key, value)| (key.to_owned(), value.parse().unwrap_or(0)))
        .collect();
    let reason = request.headers().get("X-Audit-Log-Reason");
    let reason = reason.map_or("", |reason| reason.to_str().unwrap());
    let reason_length = decode(reason).chars().count();
    let (body, files) = read(request).await;
    let route = path.strip_prefix("/api/v10/").unwrap_or(&path);
    let route: Vec<_> = route.split('/').collect();

    let mut state = state.lock().unwrap_or_else(|err| err.into_inner());
    if route[0] == "gateway" {
        let limit = json!({
            "total": 1000, "remaining": 1000, "reset_after": 0, "max_concurrency": 1,
        });
        let url = format!("{gateway}/gateway");
        let body = json!({ "url": url, "shards": 1, "session_start_limit": limit });
        return body.to_string().into_response();
    }
    if let ["", "uploads", ..] = route[..] {
        let file = state.files.get(&format!("{}{path}", state.url));
        return file.unwrap().clone().into_response();
    }
    if reason_length > 512 {
        let why = format!("{method} {path}: the reason has {reason_length} characters");
        state.problems.push(why);
    }
    match handle(&mut state, &method, &route, &query, body, files) {
        Ok(Value::Null) => StatusCode::NO_CONTENT.into_response(),
        Ok(body) => body.to_string().into_response(),
        Err((status, code, why)) => {
            // Missing things, closed DMs and people who aren't in voice are normal, and so is
            // trying to answer twice when the bot reports an error. The rest is the bot's mistake.
            if status != 404 && ![50007, 40032, 40060].contains(&code) {
                state.problems.push(format!("{method} {path}: {why}"));
            }
            let body = json!({ "code": code, "message": why }).to_string();
            (StatusCode::from_u16(status).unwrap(), body).into_response()
        }
    }
}

fn unknown(what: &str) -> Refusal {
    (404, 10000, format!("Unknown {what}"))
}

fn invalid(why: String) -> Refusal {
    (400, 50035, why)
}

/// Turns `%20` and the like back into text.
fn decode(text: &str) -> String {
    let mut bytes = Vec::new();
    let mut left = text.bytes();
    while let Some(byte) = left.next() {
        if byte == b'%' {
            let code = [left.next().unwrap(), left.next().unwrap()];
            let code = std::str::from_utf8(&code).unwrap();
            bytes.push(u8::from_str_radix(code, 16).unwrap());
        } else {
            bytes.push(byte);
        }
    }
    String::from_utf8(bytes).unwrap()
}

/// How high someone's highest role is. When two are level, the older one wins.
fn height(state: &State, roles: &[u64]) -> (u64, std::cmp::Reverse<u64>) {
    let mine = state.roles.iter().filter(|role| roles.contains(&id(role)));
    let heights = mine.map(|role| (number(&role["position"]), std::cmp::Reverse(id(role))));
    heights.max().unwrap_or((0, std::cmp::Reverse(0)))
}

/// Discord doesn't let the bot act on people or roles at its own height or above.
fn is_below_bot(state: &State, person: u64) -> Result<(), Refusal> {
    let bot = height(state, &state.role_ids(BOT));
    if person != OWNER && height(state, &state.role_ids(person)) < bot {
        Ok(())
    } else {
        Err((403, 50013, "Missing Permissions".into()))
    }
}

fn edit_member(state: &mut State, person: u64, body: &Value) -> Result<Value, Refusal> {
    let mut member = state.members.get(&person).cloned();
    let member = member.as_mut().ok_or_else(|| unknown("Member"))?;
    if let Some(channel) = body.get("channel_id") {
        // Being moved doesn't depend on roles.
        if !state.voice.contains_key(&person) {
            return Err((400, 40032, "Target user is not connected to voice.".into()));
        }
        state.voice.insert(person, number(channel));
        state.emit("VOICE_STATE_UPDATE", voice(person, Some(number(channel))));
        return Ok(member.clone());
    }
    is_below_bot(state, person)?;
    if let Some(wanted) = body["roles"].as_array() {
        let wanted: Vec<_> = wanted.iter().map(number).collect();
        let current = state.role_ids(person);
        let bot = height(state, &state.role_ids(BOT));
        let changed = wanted.iter().filter(|role| !current.contains(role));
        for role in changed.chain(current.iter().filter(|role| !wanted.contains(role))) {
            let known = state.roles.iter().find(|known| id(known) == *role);
            let known = known.ok_or_else(|| unknown("Role"))?;
            if height(state, &[*role]) >= bot || known["managed"] == true || *role == SERVER {
                return Err((403, 50013, format!("can't give or take role {role}")));
            }
        }
    }
    if let Some(name) = body["nick"].as_str() {
        if name.chars().count() > 32 {
            return Err(invalid("the nickname is too long".into()));
        }
        // Discord tidies names, and an empty one means none.
        let name = name.trim();
        member["nick"] = (!name.is_empty()).then_some(name).into();
    }
    for key in ["roles", "communication_disabled_until"] {
        if let Some(value) = body.get(key) {
            member[key] = value.clone();
        }
    }
    state.members.insert(person, member.clone());
    state.tell_member(person);
    Ok(member.clone())
}

/// Takes someone out of the server.
pub fn remove_member(state: &mut State, person: u64) {
    state.members.remove(&person);
    state.voice.remove(&person);
    for members in state.thread_members.values_mut() {
        members.retain(|member| *member != person);
    }
    let event = json!({ "guild_id": SERVER.to_string(), "user": state.user(person) });
    state.emit("GUILD_MEMBER_REMOVE", event);
}

pub fn lift_ban(state: &mut State, person: u64) -> Result<Value, Refusal> {
    let ban = state.bans.remove(&person);
    ban.ok_or_else(|| (404, 10026, "Unknown Ban".into()))?;
    let event = json!({ "guild_id": SERVER.to_string(), "user": state.user(person) });
    state.emit("GUILD_BAN_REMOVE", event);
    Ok(Value::Null)
}

pub fn add_channel(state: &mut State, body: &Value) -> Value {
    let new = state.new_id();
    let mut channel = json!({
        "id": new.to_string(), "guild_id": SERVER.to_string(), "type": 0,
        "permission_overwrites": [], "position": 0, "parent_id": null,
    });
    merge(&mut channel, body);
    state.channels.insert(new, channel.clone());
    state.emit("CHANNEL_CREATE", channel.clone());
    channel
}

pub fn remove_channel(state: &mut State, gone: u64) -> Value {
    let channel = state.channels.remove(&gone).unwrap();
    let was_there = |message: &Value| number(&message["channel_id"]) == gone;
    state.messages.retain(|_, message| !was_there(message));
    let event = if is_thread(&channel) {
        "THREAD_DELETE"
    } else {
        "CHANNEL_DELETE"
    };
    state.emit(event, channel.clone());
    channel
}

pub fn add_thread(state: &mut State, parent: u64, owner: u64, body: &Value) -> Value {
    let new = state.new_id();
    let now = jiff::Timestamp::now().to_string();
    let archive_after = body["auto_archive_duration"].as_u64().unwrap_or(1440);
    let mut thread = json!({
        "id": new.to_string(), "guild_id": SERVER.to_string(), "type": body["type"],
        "name": body["name"], "parent_id": parent.to_string(), "owner_id": owner.to_string(),
        "message_count": 0, "member_count": 1,
        "thread_metadata": {
            "archived": false, "auto_archive_duration": archive_after,
            "archive_timestamp": now, "locked": false,
        },
    });
    if body["type"] == 12 {
        let invitable = body["invitable"].as_bool().unwrap_or(true);
        thread["thread_metadata"]["invitable"] = invitable.into();
    }
    state.channels.insert(new, thread.clone());
    state.thread_members.insert(new, vec![owner]);
    state.emit("THREAD_CREATE", thread.clone());
    thread
}

/// Deletes many messages at once.
fn remove_many(state: &mut State, channel: u64, ids: &[Value]) -> Result<Value, Refusal> {
    if !(2..=100).contains(&ids.len()) {
        return Err(invalid(format!(
            "can't delete {} messages at once",
            ids.len()
        )));
    }
    let oldest = jiff::Timestamp::now().as_second() - 14 * 24 * 60 * 60;
    let ids: Vec<_> = ids.iter().map(number).collect();
    for message in ids.iter().filter_map(|id| state.messages.get(id)) {
        let sent: jiff::Timestamp = message["timestamp"].as_str().unwrap().parse().unwrap();
        if sent.as_second() < oldest {
            return Err((400, 50034, "a message is over 14 days old".into()));
        }
    }
    state.messages.retain(|id, _| !ids.contains(id));
    let ids: Vec<_> = ids.iter().map(u64::to_string).collect();
    let event = json!({
        "ids": ids, "channel_id": channel.to_string(), "guild_id": SERVER.to_string(),
    });
    state.emit("MESSAGE_DELETE_BULK", event);
    Ok(Value::Null)
}

/// Adds one reaction to a message.
pub fn react(message: &mut Value, emoji: &str) {
    if !message["reactions"].is_array() {
        message["reactions"] = json!([]);
    }
    message["reactions"].as_array_mut().unwrap().push(json!({
        "count": 1, "count_details": { "burst": 0, "normal": 1 }, "me": false,
        "me_burst": false, "emoji": { "id": null, "name": emoji }, "burst_colors": [],
    }));
}

fn handle(
    state: &mut State,
    method: &str,
    route: &[&str],
    query: &HashMap<String, u64>,
    body: Value,
    files: Files,
) -> Result<Value, Refusal> {
    let at = |index: usize| {
        let part = route.get(index);
        part.and_then(|part| part.parse::<u64>().ok()).unwrap_or(0)
    };
    if route[0] == "channels" && !state.channels.contains_key(&at(1)) {
        return Err(unknown("Channel"));
    }
    match (method, route) {
        ("GET", ["oauth2", "applications", "@me"]) => Ok(json!({
            "id": BOT.to_string(), "name": "Relapse", "icon": null, "description": "",
            "bot_public": false, "bot_require_code_grant": false, "verify_key": "",
            "owner": state.user(OWNER), "team": null, "flags": 0,
        })),
        ("PUT", ["applications", _, "guilds", _, "commands"]) => {
            let mut commands = body.as_array().cloned().unwrap_or_default();
            for command in &mut commands {
                if command["type"].is_null() {
                    command["type"] = 1.into();
                }
                command["id"] = state.new_id().to_string().into();
                command["application_id"] = BOT.to_string().into();
                command["guild_id"] = SERVER.to_string().into();
                command["version"] = "1".into();
            }
            state.commands = commands.clone();
            Ok(commands.into())
        }
        ("POST", ["interactions", _, token, "callback"]) => respond(state, token, body, files),
        ("POST", ["webhooks", _, token]) => follow_up(state, token, &body, files),
        (_, ["webhooks", _, token, "messages", message]) => {
            let interaction = state.interactions.get(*token);
            let interaction = interaction.ok_or_else(|| unknown("Webhook"))?;
            let (first, original) = (interaction.answered, interaction.original);
            let message = match *message {
                "@original" if first == Some(5) && original.is_none() => {
                    return follow_up(state, token, &body, files);
                }
                "@original" => original.unwrap_or(0),
                other => other.parse().unwrap_or(0),
            };
            match method {
                "PATCH" => edit(state, message, &body, files),
                "DELETE" => remove(state, message),
                _ => {
                    state.read.insert(message);
                    let found = state.messages.get(&message).cloned();
                    found.ok_or_else(|| unknown("Message"))
                }
            }
        }
        ("GET", ["users", _]) => {
            let found = state.users.get(&at(1)).cloned();
            found.ok_or_else(|| unknown("User"))
        }
        ("POST", ["users", "@me", "channels"]) => open_dm(state, number(&body["recipient_id"])),
        ("GET", ["guilds", _, "members", _]) => {
            let found = state.members.get(&at(3)).cloned();
            found.ok_or_else(|| unknown("Member"))
        }
        ("GET", ["guilds", _, "members"]) => {
            let after = query.get("after").copied().unwrap_or(0);
            let limit = query.get("limit").copied().unwrap_or(1) as usize;
            let some = state.members.range(after + 1..).take(limit);
            Ok(some.map(|(_, member)| member.clone()).collect())
        }
        ("GET", ["invites", code]) => {
            let guild = match *code {
                "ours" => SERVER,
                "theirs" => 1001,
                _ => return Err(unknown("Invite")),
            };
            Ok(json!({
                "type": 0, "code": code, "expires_at": null,
                "channel": { "id": HELP.to_string(), "name": "help", "type": 0 },
                "guild": {
                    "id": guild.to_string(), "name": "Some server", "features": [],
                    "icon": null, "splash": null, "banner": null, "description": null,
                    "verification_level": 0, "vanity_url_code": null, "nsfw_level": 0,
                    "premium_subscription_count": 0,
                },
            }))
        }
        ("PATCH", ["guilds", _, "members", _]) => edit_member(state, at(3), &body),
        ("DELETE", ["guilds", _, "members", _]) => {
            if !state.members.contains_key(&at(3)) {
                return Err(unknown("Member"));
            }
            is_below_bot(state, at(3))?;
            remove_member(state, at(3));
            Ok(Value::Null)
        }
        ("GET", ["guilds", _, "bans"]) => {
            let after = query.get("after").copied().unwrap_or(0);
            let limit = query.get("limit").copied().unwrap_or(1000) as usize;
            let bans = state.bans.range(after + 1..).take(limit);
            Ok(bans.map(|(_, ban)| ban.clone()).collect())
        }
        ("PUT", ["guilds", _, "bans", _]) => {
            let person = at(3);
            if !state.users.contains_key(&person) {
                return Err(unknown("User"));
            }
            let secs = query.get("delete_message_seconds").copied().unwrap_or(0);
            if secs > 7 * 24 * 60 * 60 {
                return Err(invalid(format!("can't delete {secs} seconds of messages")));
            }
            if state.members.contains_key(&person) {
                is_below_bot(state, person)?;
                remove_member(state, person);
            }
            if secs > 0 {
                let is_theirs = |message: &Value| id(&message["author"]) == person;
                state.messages.retain(|_, message| !is_theirs(message));
            }
            let user = state.user(person);
            state
                .bans
                .insert(person, json!({ "reason": null, "user": user }));
            let event = json!({ "guild_id": SERVER.to_string(), "user": user });
            state.emit("GUILD_BAN_ADD", event);
            Ok(Value::Null)
        }
        ("DELETE", ["guilds", _, "bans", _]) => lift_ban(state, at(3)),
        ("POST", ["guilds", _, "roles"]) => {
            let mut role = json!({
                "id": state.new_id().to_string(), "name": "new role", "permissions": "0",
                "position": 1, "color": 0, "colors": { "primary_color": 0 },
                "hoist": false, "managed": false, "mentionable": false,
            });
            merge(&mut role, &body);
            state.roles.push(role.clone());
            let event = json!({ "guild_id": SERVER.to_string(), "role": role });
            state.emit("GUILD_ROLE_CREATE", event);
            Ok(role)
        }
        ("PATCH", ["guilds", _, "roles", _]) => {
            let bot = height(state, &state.role_ids(BOT));
            if height(state, &[at(3)]) >= bot {
                return Err((403, 50013, "Missing Permissions".into()));
            }
            let role = state.roles.iter_mut().find(|role| id(role) == at(3));
            let role = role.ok_or_else(|| unknown("Role"))?;
            merge(role, &body);
            let role = role.clone();
            let event = json!({ "guild_id": SERVER.to_string(), "role": role });
            state.emit("GUILD_ROLE_UPDATE", event);
            Ok(role)
        }
        ("GET", ["guilds", _, "roles"]) => Ok(state.roles.clone().into()),
        ("GET", ["guilds", _, "channels"]) => {
            let all = state.channels.values();
            let all = all.filter(|channel| channel["type"] != 1 && !is_thread(channel));
            Ok(all.cloned().collect())
        }
        ("POST", ["guilds", _, "channels"]) => {
            let name = body["name"].as_str().unwrap_or_default();
            if name.is_empty() || name.chars().count() > 100 {
                return Err(invalid(format!("wrong channel name: {name:?}")));
            }
            Ok(add_channel(state, &body))
        }
        ("GET", ["channels", _]) => Ok(state.channels[&at(1)].clone()),
        ("PATCH", ["channels", _]) => {
            let mut channel = state.channels[&at(1)].clone();
            let is_thread = is_thread(&channel);
            let is_renamed = ["name", "topic"]
                .iter()
                .any(|key| body.get(key).is_some_and(|new| *new != channel[key]));
            if is_renamed {
                let count = state.renames.entry(at(1)).or_default();
                *count += 1;
                if *count > 2 {
                    return Err((429, 0, "over 2 name or topic changes".into()));
                }
            }
            if number(&body["rate_limit_per_user"]) > 21600 {
                return Err(invalid("slowmode can be 6 hours at most".into()));
            }
            if is_thread {
                merge(&mut channel["thread_metadata"], &only(&body, true));
            }
            merge(&mut channel, &only(&body, false));
            state.channels.insert(at(1), channel.clone());
            let event = if is_thread {
                "THREAD_UPDATE"
            } else {
                "CHANNEL_UPDATE"
            };
            state.emit(event, channel.clone());
            Ok(channel)
        }
        ("DELETE", ["channels", _]) => Ok(remove_channel(state, at(1))),
        ("PUT", ["channels", _, "permissions", target]) => {
            let mut rule = body;
            rule["id"] = (*target).into();
            let channel = state.channels.get_mut(&at(1)).unwrap();
            let rules = channel["permission_overwrites"].as_array_mut().unwrap();
            rules.retain(|old| id(old) != at(3));
            rules.push(rule);
            let channel = channel.clone();
            state.emit("CHANNEL_UPDATE", channel);
            Ok(Value::Null)
        }
        ("POST", ["channels", _, "threads"]) => Ok(add_thread(state, at(1), BOT, &body)),
        ("PUT", ["channels", _, "thread-members", _]) => {
            state.thread_members.entry(at(1)).or_default().push(at(3));
            Ok(Value::Null)
        }
        ("DELETE", ["channels", _, "thread-members", _]) => {
            let members = state.thread_members.entry(at(1)).or_default();
            members.retain(|member| *member != at(3));
            Ok(Value::Null)
        }
        ("GET", ["channels", _, "messages"]) => {
            let before = query.get("before").copied().unwrap_or(u64::MAX);
            let after = query.get("after").copied();
            let limit = query.get("limit").copied().unwrap_or(50) as usize;
            let all = state.messages.range(after.map_or(0, |id| id + 1)..before);
            let all = all.filter(|(id, message)| {
                number(&message["channel_id"]) == at(1) && !state.private.contains_key(id)
            });
            let all = all.map(|(_, message)| message.clone());
            // With `after` it's the oldest ones that count. The newest always come first.
            let mut found: Vec<_> = match after {
                Some(_) => all.take(limit).collect(),
                None => all.rev().take(limit).collect(),
            };
            found.sort_by_key(|message| std::cmp::Reverse(id(message)));
            Ok(found.into())
        }
        ("POST", ["channels", _, "messages", "bulk-delete"]) => {
            remove_many(state, at(1), body["messages"].as_array().unwrap())
        }
        ("PUT", ["channels", _, "messages", _, "reactions", emoji, "@me"]) => {
            let message = state.messages.get_mut(&at(3));
            react(message.ok_or_else(|| unknown("Message"))?, &decode(emoji));
            Ok(Value::Null)
        }
        ("DELETE", ["channels", _, "messages", _, "reactions"]) => {
            let message = state.messages.get_mut(&at(3));
            message.ok_or_else(|| unknown("Message"))?["reactions"] = json!([]);
            Ok(Value::Null)
        }
        ("POST", ["channels", _, "messages"]) => {
            rules::message(&body).map_err(invalid)?;
            rules::not_empty(&body, files.len()).map_err(invalid)?;
            let channel = &state.channels[&at(1)];
            if channel["type"] == 1 && state.dms_off.contains(&id(&channel["recipients"][0])) {
                return Err((403, 50007, "Cannot send messages to this user".into()));
            }
            Ok(post(state, at(1), BOT, &body, files))
        }
        (_, ["channels", _, "messages", _]) => {
            let found = state.messages.get(&at(3));
            let found = found.filter(|message| number(&message["channel_id"]) == at(1));
            let found = found.cloned().ok_or_else(|| unknown("Message"))?;
            match method {
                "PATCH" => edit(state, at(3), &body, files),
                "DELETE" => remove(state, at(3)),
                _ => Ok(found),
            }
        }
        ("GET", ["channels", _, "pins"]) => {
            let all = state.messages.values().rev();
            let pins = all.filter(|m| number(&m["channel_id"]) == at(1) && m["pinned"] == true);
            Ok(pins.cloned().collect())
        }
        ("PUT" | "DELETE", ["channels", _, "pins", _]) => {
            let message = state.messages.get_mut(&at(3));
            message.ok_or_else(|| unknown("Message"))?["pinned"] = (method == "PUT").into();
            Ok(Value::Null)
        }
        _ => Err((
            501,
            0,
            "the fake Discord doesn't know this request yet".into(),
        )),
    }
}

/// The part of a channel edit that's about the thread itself, or the rest.
fn only(body: &Value, thread: bool) -> Value {
    let keys = ["archived", "locked", "invitable", "auto_archive_duration"];
    let all = body.as_object().into_iter().flatten();
    let some = all.filter(|(key, _)| keys.contains(&key.as_str()) == thread);
    Value::Object(some.map(|(k, v)| (k.clone(), v.clone())).collect())
}

fn merge(old: &mut Value, new: &Value) {
    for (key, value) in new.as_object().into_iter().flatten() {
        old[key] = value.clone();
    }
}

fn open_dm(state: &mut State, person: u64) -> Result<Value, Refusal> {
    if let Some(channel) = super::dm_channel(state, person) {
        return Ok(state.channels[&channel].clone());
    }
    let user = state.members.get(&person).map(|m| m["user"].clone());
    let user = user.ok_or_else(|| unknown("User"))?;
    let new = state.new_id();
    let channel = json!({ "id": new.to_string(), "type": 1, "recipients": [user] });
    state.channels.insert(new, channel.clone());
    Ok(channel)
}

/// Saves uploads, and returns the attachments of a message.
pub fn upload(state: &mut State, files: Files) -> Vec<Value> {
    let files = files.into_iter().map(|(name, bytes)| {
        let id = state.new_id();
        let url = format!("{}/uploads/{id}/{name}", state.url);
        let file = json!({
            "id": id.to_string(), "filename": name, "size": bytes.len(),
            "url": url, "proxy_url": url,
        });
        let mut file = file;
        if name.ends_with(".png") {
            file["width"] = 100.into();
            file["height"] = 100.into();
            file["content_type"] = "image/png".into();
        }
        if name == "voice-message.ogg" {
            file["duration_secs"] = 2.5.into();
        }
        state.files.insert(url, bytes);
        file
    });
    files.collect()
}

/// The IDs written as mentions that may ping.
fn pinged(body: &Value, start: &str, kind: &str, field: &str) -> Vec<u64> {
    let text = body["content"].as_str().unwrap_or_default();
    let written = text.split(start).skip(1);
    let written = written.filter_map(|rest| rest.split('>').next()?.parse().ok());
    let rule = &body["allowed_mentions"];
    let has = |list: &Value, wanted: Value| list.as_array().is_some_and(|l| l.contains(&wanted));
    let allowed = |id: &u64| {
        rule.is_null()
            || has(&rule["parse"], kind.into())
            || has(&rule[field], id.to_string().into())
    };
    written.filter(allowed).collect()
}

fn build(state: &mut State, channel: u64, author: u64, body: &Value, files: Files) -> Value {
    let users = pinged(body, "<@", "users", "users");
    let users = users.iter().filter(|id| state.members.contains_key(id));
    let mentions: Vec<_> = users.map(|id| state.user(*id)).collect();
    let roles = pinged(body, "<@&", "roles", "roles");
    let roles: Vec<_> = roles.iter().map(u64::to_string).collect();
    let attachments = upload(state, files);
    let list = |key: &str| body.get(key).filter(|v| v.is_array()).cloned();
    let mut message = json!({
        "id": state.new_id().to_string(),
        "channel_id": channel.to_string(),
        "author": state.user(author),
        "content": body["content"].as_str().unwrap_or_default(),
        "timestamp": jiff::Timestamp::now().to_string(),
        "edited_timestamp": null,
        "tts": false,
        "mention_everyone": false,
        "mentions": mentions,
        "mention_roles": roles,
        "attachments": attachments,
        "embeds": list("embeds").unwrap_or_else(|| json!([])),
        "components": list("components").unwrap_or_else(|| json!([])),
        "flags": body["flags"].as_u64().unwrap_or(0),
        "pinned": false,
        "type": 0,
    });
    if body["poll"].is_object() {
        let mut poll = body["poll"].clone();
        for (index, answer) in poll["answers"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .enumerate()
        {
            answer["answer_id"] = (index + 1).into();
        }
        poll["layout_type"] = 1.into();
        poll["expiry"] = Value::Null;
        message["poll"] = poll;
    }
    message
}

/// Adds a message to a channel.
pub fn post(state: &mut State, channel: u64, author: u64, body: &Value, files: Files) -> Value {
    let message = build(state, channel, author, body, files);
    state.messages.insert(id(&message), message.clone());
    let mut event = message.clone();
    if state.channels[&channel]["type"] != 1 {
        event["guild_id"] = SERVER.to_string().into();
        let mut member = state.members[&author].clone();
        member.as_object_mut().unwrap().remove("user");
        event["member"] = member;
    }
    state.emit("MESSAGE_CREATE", event);
    message
}

pub fn edit(state: &mut State, message: u64, body: &Value, files: Files) -> Result<Value, Refusal> {
    rules::message(body).map_err(invalid)?;
    let mut new = state.messages.get(&message).cloned();
    let new = new.as_mut().ok_or_else(|| unknown("Message"))?;
    for key in ["content", "embeds", "components"] {
        if let Some(value) = body.get(key) {
            new[key] = value.clone();
        }
    }
    if let Some(kept) = body["attachments"].as_array() {
        let kept: Vec<_> = kept.iter().map(id).collect();
        let files = new["attachments"].as_array_mut().unwrap();
        files.retain(|file| kept.contains(&id(file)));
    }
    let added = upload(state, files);
    new["attachments"].as_array_mut().unwrap().extend(added);
    rules::not_empty(new, new["attachments"].as_array().map_or(0, Vec::len)).map_err(invalid)?;
    new["edited_timestamp"] = jiff::Timestamp::now().to_string().into();
    state.messages.insert(message, new.clone());
    if !state.private.contains_key(&message) {
        let mut event = new.clone();
        if state.channels[&number(&new["channel_id"])]["type"] != 1 {
            event["guild_id"] = SERVER.to_string().into();
        }
        state.emit("MESSAGE_UPDATE", event);
    }
    Ok(new.clone())
}

pub fn remove(state: &mut State, message: u64) -> Result<Value, Refusal> {
    let gone = state.messages.remove(&message);
    let gone = gone.ok_or_else(|| unknown("Message"))?;
    let event = json!({
        "id": gone["id"], "channel_id": gone["channel_id"], "guild_id": SERVER.to_string(),
    });
    state.emit("MESSAGE_DELETE", event);
    Ok(Value::Null)
}

/// The bot's first answer to something a person did.
fn respond(state: &mut State, token: &str, body: Value, files: Files) -> Result<Value, Refusal> {
    let interaction = state.interactions.get(token);
    let interaction = interaction.ok_or_else(|| unknown("Interaction"))?;
    if interaction.answered.is_some() {
        return Err((400, 40060, "already acknowledged".into()));
    }
    if interaction.at.elapsed() > ANSWER_WITHIN {
        return Err((400, 10062, "answered after 3 seconds".into()));
    }
    let (user, channel, source) = (interaction.user, interaction.channel, interaction.source);
    let is_form = interaction.is_form;
    let kind = number(&body["type"]);
    let data = &body["data"];
    if source.is_none() && (kind == 7 || (kind == 6 && !is_form)) {
        return Err(invalid("there's no message to update".into()));
    }
    let (original, shown) = match kind {
        4 => {
            rules::message(data).map_err(invalid)?;
            rules::not_empty(data, files.len()).map_err(invalid)?;
            let message = reply(state, user, channel, data, files);
            (Some(id(&message)), Some(message))
        }
        // The answer follows later.
        5 => (None, None),
        6 => (source, Some(Value::Null)),
        7 => {
            let message = edit(state, source.unwrap_or(0), data, files)?;
            (source, Some(message))
        }
        8 => (None, Some(data.clone())),
        9 if !is_form => {
            rules::form(data).map_err(invalid)?;
            let mut form = data.clone();
            form["channel_id"] = channel.to_string().into();
            form["message"] = source
                .and_then(|id| state.messages.get(&id))
                .cloned()
                .unwrap_or_default();
            (None, Some(form))
        }
        _ => return Err(invalid(format!("wrong answer type {kind}"))),
    };
    let is_private = number(&data["flags"]) & PRIVATE != 0;
    let interaction = state.interactions.get_mut(token).unwrap();
    interaction.is_private = is_private;
    interaction.answered = Some(kind);
    interaction.original = original;
    interaction.shown = shown;
    Ok(Value::Null)
}

/// A message only the person sees, or a normal one.
fn reply(state: &mut State, user: u64, channel: u64, data: &Value, files: Files) -> Value {
    if number(&data["flags"]) & PRIVATE == 0 {
        return post(state, channel, BOT, data, files);
    }
    let message = build(state, channel, BOT, data, files);
    state.messages.insert(id(&message), message.clone());
    state.private.insert(id(&message), user);
    message
}

/// Another message after the answer, or the one that was promised.
fn follow_up(state: &mut State, token: &str, body: &Value, files: Files) -> Result<Value, Refusal> {
    let interaction = state.interactions.get(token);
    let interaction = interaction.ok_or_else(|| unknown("Webhook"))?;
    let (user, channel) = (interaction.user, interaction.channel);
    let is_promised = interaction.answered == Some(5) && interaction.original.is_none();
    let is_private = interaction.is_private;
    if interaction.answered.is_none() {
        return Err(unknown("Webhook"));
    }
    if !state.channels.contains_key(&channel) {
        return Err(unknown("Channel"));
    }
    rules::message(body).map_err(invalid)?;
    rules::not_empty(body, files.len()).map_err(invalid)?;
    let mut body = body.clone();
    if is_promised {
        // Who sees it was settled when it was promised.
        body["flags"] = if is_private { PRIVATE } else { 0 }.into();
    }
    let message = reply(state, user, channel, &body, files);
    if is_promised {
        let interaction = state.interactions.get_mut(token).unwrap();
        interaction.original = Some(id(&message));
        interaction.shown = Some(message.clone());
    }
    // The answer has the whole message, so the bot doesn't need to read it back.
    state.read.insert(id(&message));
    Ok(message)
}
