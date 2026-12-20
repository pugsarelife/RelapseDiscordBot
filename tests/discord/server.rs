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
    ADMINISTRATOR, ARCHIVE, BOT, HELP, HELPERS, LOG, MAYA, NOAH, OWNER, SAM, SEND, SERVER, SUPPORT,
    State, TESS, TICKETS, VIEW, id, number, rules,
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
        role(SERVER, "@everyone", VIEW | SEND, 0),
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
            "deaf": false, "mute": false, "flags": 0,
        });
        state.members.insert(id, member);
    }
    for (id, name, kind) in [
        (TICKETS, "Tickets", 4),
        (HELP, "help", 0),
        (LOG, "ticket-log", 0),
        (ARCHIVE, "Archive", 4),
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
async fn talk(mut socket: WebSocket, state: Shared) {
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
                        let mut state = state.lock().unwrap();
                        state.gateway = Some(send.clone());
                        welcome(&state);
                    }
                    _ => {}
                }
            }
        }
    }
}

fn welcome(state: &State) {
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
    let (threads, channels): (Vec<&Value>, Vec<&Value>) = state
        .channels
        .values()
        .filter(|channel| channel["type"] != 1)
        .partition(|channel| channel["type"] == 12);
    let members: Vec<_> = state.members.values().collect();
    state.emit(
        "GUILD_CREATE",
        json!({
            "id": SERVER.to_string(), "name": "Test server", "owner_id": OWNER.to_string(),
            "afk_timeout": 300, "verification_level": 0, "default_message_notifications": 1,
            "explicit_content_filter": 0, "roles": state.roles, "emojis": [], "features": [],
            "mfa_level": 0, "system_channel_flags": 0, "premium_tier": 0,
            "preferred_locale": "en-US", "nsfw_level": 0, "stickers": [],
            "premium_progress_bar_enabled": false, "joined_at": "2026-01-01T00:00:00Z",
            "large": false, "member_count": members.len(), "voice_states": [],
            "members": members, "channels": channels, "threads": threads, "presences": [],
            "stage_instances": [], "guild_scheduled_events": [],
        }),
    );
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
    match handle(&mut state, &method, &route, &query, body, files) {
        Ok(Value::Null) => StatusCode::NO_CONTENT.into_response(),
        Ok(body) => body.to_string().into_response(),
        Err((status, code, why)) => {
            // Missing things and closed DMs are normal, and so is trying to answer twice when
            // the bot reports an error. The rest is the bot's mistake.
            if status != 404 && ![50007, 40060].contains(&code) {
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
                    let found = state.messages.get(&message).cloned();
                    found.ok_or_else(|| unknown("Message"))
                }
            }
        }
        ("GET", ["users", _]) => {
            let found = state.members.get(&at(1));
            let found = found.map(|member| member["user"].clone());
            found.ok_or_else(|| unknown("User"))
        }
        ("POST", ["users", "@me", "channels"]) => open_dm(state, number(&body["recipient_id"])),
        ("GET", ["guilds", _, "members", _]) => {
            let found = state.members.get(&at(3)).cloned();
            found.ok_or_else(|| unknown("Member"))
        }
        ("GET", ["guilds", _, "roles"]) => Ok(state.roles.clone().into()),
        ("GET", ["guilds", _, "channels"]) => {
            let all = state.channels.values();
            let all = all.filter(|channel| channel["type"] != 1 && channel["type"] != 12);
            Ok(all.cloned().collect())
        }
        ("POST", ["guilds", _, "channels"]) => {
            let name = body["name"].as_str().unwrap_or_default();
            if name.is_empty() || name.chars().count() > 100 {
                return Err(invalid(format!("wrong channel name: {name:?}")));
            }
            let new = state.new_id();
            let mut channel = json!({
                "id": new.to_string(), "guild_id": SERVER.to_string(), "type": 0,
                "permission_overwrites": [], "position": 0, "parent_id": null,
            });
            merge(&mut channel, &body);
            state.channels.insert(new, channel.clone());
            state.emit("CHANNEL_CREATE", channel.clone());
            Ok(channel)
        }
        ("GET", ["channels", _]) => Ok(state.channels[&at(1)].clone()),
        ("PATCH", ["channels", _]) => {
            let mut channel = state.channels[&at(1)].clone();
            let is_thread = channel["type"] == 12;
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
        ("DELETE", ["channels", _]) => {
            let channel = state.channels.remove(&at(1)).unwrap();
            let gone = |message: &Value| number(&message["channel_id"]) == at(1);
            state.messages.retain(|_, message| !gone(message));
            let event = if channel["type"] == 12 {
                "THREAD_DELETE"
            } else {
                "CHANNEL_DELETE"
            };
            state.emit(event, channel.clone());
            Ok(channel)
        }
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
        ("POST", ["channels", _, "threads"]) => {
            let new = state.new_id();
            let now = jiff::Timestamp::now().to_string();
            let thread = json!({
                "id": new.to_string(), "guild_id": SERVER.to_string(), "type": body["type"],
                "name": body["name"], "parent_id": at(1).to_string(), "owner_id": BOT.to_string(),
                "message_count": 0, "member_count": 1,
                "thread_metadata": {
                    "archived": false, "auto_archive_duration": body["auto_archive_duration"],
                    "archive_timestamp": now, "locked": false, "invitable": body["invitable"],
                },
            });
            state.channels.insert(new, thread.clone());
            state.thread_members.insert(new, vec![BOT]);
            state.emit("THREAD_CREATE", thread.clone());
            Ok(thread)
        }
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
            let limit = query.get("limit").copied().unwrap_or(50) as usize;
            let all = state.messages.range(..before).rev();
            let all = all.filter(|(id, message)| {
                number(&message["channel_id"]) == at(1) && !state.private.contains_key(id)
            });
            Ok(all
                .map(|(_, message)| message.clone())
                .take(limit)
                .collect())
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
        ("PUT", ["channels", _, "pins", _]) => {
            let message = state.messages.get_mut(&at(3));
            message.ok_or_else(|| unknown("Message"))?["pinned"] = true.into();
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
fn upload(state: &mut State, files: Files) -> Vec<Value> {
    let files = files.into_iter().map(|(name, bytes)| {
        let id = state.new_id();
        let url = format!("https://cdn.test/{id}/{name}");
        let file = json!({
            "id": id.to_string(), "filename": name, "size": bytes.len(),
            "url": url, "proxy_url": url,
        });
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
    json!({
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
    })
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

fn edit(state: &mut State, message: u64, body: &Value, files: Files) -> Result<Value, Refusal> {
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

fn remove(state: &mut State, message: u64) -> Result<Value, Refusal> {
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
    if source.is_none() && matches!(kind, 6 | 7) {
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
    let interaction = state.interactions.get_mut(token).unwrap();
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
        // Every promise the bot makes is private.
        body["flags"] = PRIVATE.into();
    }
    let message = reply(state, user, channel, &body, files);
    if is_promised {
        let interaction = state.interactions.get_mut(token).unwrap();
        interaction.original = Some(id(&message));
        interaction.shown = Some(message.clone());
    }
    Ok(message)
}
