//! What Discord refuses in messages and forms.

use std::collections::HashSet;

use serde_json::Value;

type Check = Result<(), String>;

fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn size(name: &str, text: &Value, min: usize, max: usize) -> Check {
    let length = text.as_str().map_or(0, |text| text.chars().count());
    if (min..=max).contains(&length) {
        Ok(())
    } else {
        Err(format!(
            "{name} must have {min} to {max} characters: {text}"
        ))
    }
}

fn count(name: &str, all: &[Value], min: usize, max: usize) -> Check {
    if (min..=max).contains(&all.len()) {
        Ok(())
    } else {
        Err(format!("there must be {min} to {max} {name}: {all:?}"))
    }
}

pub fn message(message: &Value) -> Check {
    size("content", &message["content"], 0, 2000)?;
    count("embeds", list(&message["embeds"]), 0, 10)?;
    for embed in list(&message["embeds"]) {
        size("embed title", &embed["title"], 0, 256)?;
        size("embed description", &embed["description"], 0, 4096)?;
        size("embed footer", &embed["footer"]["text"], 0, 2048)?;
        count("embed fields", list(&embed["fields"]), 0, 25)?;
        for field in list(&embed["fields"]) {
            size("field name", &field["name"], 1, 256)?;
            size("field value", &field["value"], 1, 1024)?;
        }
        if super::text(&serde_json::json!({ "embeds": [embed] })).len() > 24_000 {
            return Err("an embed is too long".into());
        }
    }
    if message["poll"].is_object() {
        poll(&message["poll"])?;
    }
    let rows = list(&message["components"]);
    count("rows", rows, 0, 5)?;
    let mut ids = HashSet::new();
    for part in rows.iter().flat_map(|row| list(&row["components"])) {
        if part["style"] == 5 {
            continue;
        }
        size("custom_id", &part["custom_id"], 1, 100)?;
        if !ids.insert(part["custom_id"].as_str()) {
            return Err(format!("the same custom_id twice: {part}"));
        }
    }
    for row in rows {
        let parts = list(&row["components"]);
        count("components in a row", parts, 1, 5)?;
        for part in parts {
            if part["type"] == 2 {
                button(part)?;
            } else {
                count("menus in a row", parts, 1, 1)?;
                menu(part)?;
            }
        }
    }
    Ok(())
}

/// A new message needs something in it.
pub fn not_empty(message: &Value, files: usize) -> Check {
    let has_text = !super::text(message).trim().is_empty();
    let has_poll = message["poll"].is_object();
    if has_text || has_poll || files > 0 || !list(&message["components"]).is_empty() {
        Ok(())
    } else {
        Err("an empty message".into())
    }
}

fn poll(poll: &Value) -> Check {
    size("poll question", &poll["question"]["text"], 1, 300)?;
    let answers = list(&poll["answers"]);
    count("poll answers", answers, 1, 10)?;
    for answer in answers {
        size("poll answer", &answer["poll_media"]["text"], 1, 55)?;
    }
    if !(1..=768).contains(&super::number(&poll["duration"])) {
        return Err(format!("a poll can take 1 to 768 hours: {poll}"));
    }
    Ok(())
}

fn button(button: &Value) -> Check {
    size("button label", &button["label"], 0, 80)?;
    let has_label = button["label"]
        .as_str()
        .is_some_and(|text| !text.is_empty());
    if has_label || button["emoji"].is_object() {
        Ok(())
    } else {
        Err(format!("a button needs a label or emoji: {button}"))
    }
}

fn menu(menu: &Value) -> Check {
    size("placeholder", &menu["placeholder"], 0, 150)?;
    let min = menu["min_values"].as_u64().unwrap_or(1);
    let max = menu["max_values"].as_u64().unwrap_or(1);
    if min > max || !(1..=25).contains(&max) {
        return Err(format!("wrong min_values or max_values: {menu}"));
    }
    let defaults = list(&menu["default_values"]).len() as u64;
    if defaults > max {
        return Err(format!("too many default values: {menu}"));
    }
    if menu["type"] != 3 {
        return Ok(());
    }
    let options = list(&menu["options"]);
    count("options", options, 1, 25)?;
    if max as usize > options.len() {
        return Err(format!("max_values is more than the options: {menu}"));
    }
    let mut values = HashSet::new();
    for option in options {
        size("option label", &option["label"], 1, 100)?;
        size("option value", &option["value"], 1, 100)?;
        size("option description", &option["description"], 0, 100)?;
        if !values.insert(option["value"].as_str()) {
            return Err(format!("the same option twice: {option}"));
        }
    }
    let chosen = options.iter().filter(|option| option["default"] == true);
    if chosen.count() as u64 > max {
        return Err(format!("too many options chosen: {menu}"));
    }
    Ok(())
}

pub fn form(form: &Value) -> Check {
    size("form title", &form["title"], 1, 45)?;
    size("form custom_id", &form["custom_id"], 1, 100)?;
    let rows = list(&form["components"]);
    count("questions", rows, 1, 5)?;
    let mut ids = HashSet::new();
    for row in rows {
        let inputs = list(&row["components"]);
        count("inputs in a row", inputs, 1, 1)?;
        let input = &inputs[0];
        let max = input["max_length"].as_u64().unwrap_or(4000) as usize;
        let min = input["min_length"].as_u64().unwrap_or(0) as usize;
        if !(1..=4000).contains(&max) || min > max {
            return Err(format!("wrong min_length or max_length: {input}"));
        }
        size("question", &input["label"], 1, 45)?;
        size("question placeholder", &input["placeholder"], 0, 100)?;
        size("question value", &input["value"], 0, max)?;
        size("question custom_id", &input["custom_id"], 1, 100)?;
        if !ids.insert(input["custom_id"].as_str()) {
            return Err(format!("the same question twice: {input}"));
        }
    }
    Ok(())
}
