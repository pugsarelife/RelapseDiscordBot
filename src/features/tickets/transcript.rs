//! Saves a ticket's messages as one web page that works without Discord.

use std::collections::HashMap;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use poise::serenity_prelude as serenity;
use serenity::{ChannelId, Message};
use tracing::warn;

use super::store::Ticket;
use super::vars::{Answer, answers};
use crate::{Data, Error, duration};

/// Pictures are kept inside the page, since Discord deletes them with the channel.
/// Discord limits a bot's upload to 10 MB, and encoding makes files a third larger.
const MAX_PICTURE: u32 = 2_000_000;
const MAX_PICTURES: u32 = 5_000_000;
const MAX_MESSAGES: usize = 5000;

const STYLE: &str = "body{background:#111318;color:#e6e8ee;font:15px/1.45 system-ui,sans-serif;margin:0}main{max-width:860px;margin:auto;padding:32px 20px}h1{font-size:24px;margin:0 0 4px}.info{color:#9aa1b2;margin:0 0 24px}.msg{display:flex;gap:12px;padding:8px 0}.msg>img{width:40px;height:40px;border-radius:50%}.msg>div{min-width:0;flex:1}b{color:#fff}time{color:#9aa1b2;font-size:12px;margin-left:8px}.tag{background:#0266ff;color:#fff;border-radius:4px;font-size:11px;padding:1px 5px;margin-left:6px}p{margin:2px 0;white-space:pre-wrap;overflow-wrap:anywhere}.reply{color:#9aa1b2;font-size:13px}.embed{border-left:4px solid #0266ff;background:#1b1e26;border-radius:4px;padding:10px 14px;margin:6px 0;max-width:520px}.file{max-width:420px;max-height:420px;border-radius:6px;display:block;margin:6px 0}.react{color:#9aa1b2;font-size:13px}.answers{background:#1b1e26;border-radius:8px;padding:12px 16px;margin-bottom:24px}:target{background:#1b2640}";

/// Reads a ticket's messages and saves the page. Returns `None` if there's no channel.
pub async fn save(
    ctx: &serenity::Context,
    data: &Data,
    ticket: &Ticket,
) -> Result<Option<String>, Error> {
    let Some(channel) = ticket.channel() else {
        return Ok(None);
    };
    let messages = read(ctx, channel).await?;
    let pictures = pictures(&messages).await;
    let names = names(ctx, data, &messages);
    let title = format!("Ticket {}: {}", ticket.id, ticket.label);
    let html = page(
        &title,
        ticket,
        &answers(ticket),
        &messages,
        &pictures,
        &names,
    );
    data.db
        .save_transcript(ticket.id, &html, duration::now())
        .await?;
    Ok(Some(html))
}

pub fn file(ticket: i64, html: String) -> serenity::CreateAttachment {
    serenity::CreateAttachment::bytes(html.into_bytes(), format!("ticket-{ticket}.html"))
}

/// Every message, oldest first.
async fn read(ctx: &serenity::Context, channel: ChannelId) -> Result<Vec<Message>, Error> {
    let mut all: Vec<Message> = Vec::new();
    while all.len() < MAX_MESSAGES {
        let mut page = serenity::GetMessages::new().limit(100);
        if let Some(oldest) = all.last() {
            page = page.before(oldest.id);
        }
        let page = channel.messages(ctx, page).await?;
        let is_last = page.len() < 100;
        all.extend(page);
        if is_last {
            break;
        }
    }
    all.reverse();
    Ok(all)
}

async fn pictures(messages: &[Message]) -> HashMap<serenity::AttachmentId, String> {
    let mut saved = HashMap::new();
    let mut total = 0;
    for file in messages.iter().flat_map(|message| &message.attachments) {
        let kind = file.content_type.as_deref().unwrap_or_default();
        let is_picture = ["image/png", "image/jpeg", "image/gif", "image/webp"].contains(&kind);
        if !is_picture || file.size > MAX_PICTURE || total + file.size > MAX_PICTURES {
            continue;
        }
        match file.download().await {
            Ok(bytes) => {
                total += file.size;
                let encoded = BASE64.encode(bytes);
                saved.insert(file.id, format!("data:{kind};base64,{encoded}"));
            }
            Err(err) => warn!(?err, "failed to keep a picture for a transcript"),
        }
    }
    saved
}

/// Names for the mentions in the messages.
fn names(ctx: &serenity::Context, data: &Data, messages: &[Message]) -> HashMap<String, String> {
    let mut names = HashMap::new();
    for message in messages {
        for user in message.mentions.iter().chain([&message.author]) {
            names.insert(format!("@{}", user.id), format!("@{}", user.display_name()));
        }
    }
    if let Some(guild) = ctx.cache.guild(data.guild_id) {
        for role in guild.roles.values() {
            names.insert(format!("@&{}", role.id), format!("@{}", role.name));
        }
        for channel in guild.channels.values() {
            names.insert(format!("#{}", channel.id), format!("#{}", channel.name));
        }
    }
    names
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// Escapes text and shows mentions and emoji by name.
fn readable(text: &str, names: &HashMap<String, String>) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        out.push_str(&escape(&rest[..start]));
        rest = &rest[start..];
        let found = rest.find('>').and_then(|end| {
            let inner = rest[1..end].trim_start_matches("@!");
            let emoji = || {
                inner
                    .split(':')
                    .nth(1)
                    .filter(|_| rest[1..end].contains(':'))
            };
            let shown = match names.get(inner).or_else(|| names.get(&format!("@{inner}"))) {
                Some(name) => format!("<b>{}</b>", escape(name)),
                None if inner.starts_with(':') || inner.starts_with("a:") => {
                    format!(":{}:", escape(emoji()?))
                }
                None => return None,
            };
            Some((shown, end))
        });
        match found {
            Some((shown, end)) => {
                out.push_str(&shown);
                rest = &rest[end + 1..];
            }
            None => {
                out.push_str("&lt;");
                rest = &rest[1..];
            }
        }
    }
    out.push_str(&escape(rest));
    out
}

fn time(unix: i64) -> String {
    let time = jiff::Timestamp::from_second(unix).unwrap_or_default();
    time.strftime("%Y-%m-%d %H:%M UTC").to_string()
}

fn page(
    title: &str,
    ticket: &Ticket,
    answers: &[Answer],
    messages: &[Message],
    pictures: &HashMap<serenity::AttachmentId, String>,
    names: &HashMap<String, String>,
) -> String {
    let mut out = format!(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\"><title>{0}</title><style>{STYLE}</style><main><h1>{0}</h1><p class=\"info\">Opened {1}, {2} messages</p>",
        escape(title),
        time(ticket.opened_at),
        messages.len()
    );
    if !answers.is_empty() {
        out.push_str("<div class=\"answers\">");
        for answer in answers {
            out.push_str(&format!(
                "<p><b>{}</b>\n{}</p>",
                escape(&answer.label),
                readable(&answer.shown(), names)
            ));
        }
        out.push_str("</div>");
    }
    for message in messages {
        out.push_str(&entry(message, pictures, names));
    }
    out.push_str("</main></html>");
    out
}

fn entry(
    message: &Message,
    pictures: &HashMap<serenity::AttachmentId, String>,
    names: &HashMap<String, String>,
) -> String {
    let tag = if message.author.bot {
        "<span class=\"tag\">BOT</span>"
    } else {
        ""
    };
    let mut out = format!(
        "<div class=\"msg\" id=\"m{}\"><img alt=\"\" loading=\"lazy\" src=\"{}\"><div>",
        message.id,
        escape(&message.author.face()),
    );
    if let Some(to) = &message.referenced_message {
        let text: String = to.content.chars().take(100).collect();
        out.push_str(&format!(
            "<p class=\"reply\"><a class=\"reply\" href=\"#m{}\">Reply to {}</a> {}</p>",
            to.id,
            escape(to.author.display_name()),
            readable(&text, names)
        ));
    }
    out.push_str(&format!(
        "<b>{}</b>{tag}<time>{}</time>",
        escape(message.author.display_name()),
        time(message.timestamp.unix_timestamp()),
    ));
    if !message.content.is_empty() {
        out.push_str(&format!("<p>{}</p>", readable(&message.content, names)));
    }
    for embed in &message.embeds {
        out.push_str("<div class=\"embed\">");
        if let Some(title) = &embed.title {
            out.push_str(&format!("<p><b>{}</b></p>", readable(title, names)));
        }
        if let Some(text) = &embed.description {
            out.push_str(&format!("<p>{}</p>", readable(text, names)));
        }
        for field in &embed.fields {
            out.push_str(&format!(
                "<p><b>{}</b>\n{}</p>",
                readable(&field.name, names),
                readable(&field.value, names)
            ));
        }
        out.push_str("</div>");
    }
    for file in &message.attachments {
        let name = escape(&file.filename);
        match pictures.get(&file.id) {
            Some(picture) => out.push_str(&format!(
                "<img class=\"file\" alt=\"{name}\" src=\"{picture}\">"
            )),
            None => out.push_str(&format!("<p class=\"react\">File: {name}</p>")),
        }
    }
    for sticker in &message.sticker_items {
        out.push_str(&format!(
            "<p class=\"react\">Sticker: {}</p>",
            escape(&sticker.name)
        ));
    }
    if !message.reactions.is_empty() {
        let all = message.reactions.iter().map(|reaction| {
            let emoji = match &reaction.reaction_type {
                serenity::ReactionType::Custom { name, .. } => {
                    format!(":{}:", name.as_deref().unwrap_or("emoji"))
                }
                other => other.to_string(),
            };
            format!("{} {}", escape(&emoji), reaction.count)
        });
        let all = all.collect::<Vec<_>>().join(" &nbsp; ");
        out.push_str(&format!("<p class=\"react\">{all}</p>"));
    }
    out.push_str("</div></div>");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_cannot_add_code_to_the_page() {
        let names = HashMap::from([("@1".to_owned(), "@<i>Ann</i>".to_owned())]);
        let show = |text| readable(text, &names);
        assert_eq!(
            show("<script>alert('1')</script>"),
            "&lt;script&gt;alert(&#39;1&#39;)&lt;/script&gt;"
        );
        assert_eq!(
            show("hi <@1> <@!1>"),
            "hi <b>@&lt;i&gt;Ann&lt;/i&gt;</b> <b>@&lt;i&gt;Ann&lt;/i&gt;</b>"
        );
        assert_eq!(show("<:wave:123> <a:\"x:1>"), ":wave: :&quot;x:");
        assert_eq!(show("a < b <@9>"), "a &lt; b &lt;@9&gt;");
        let ticket = Ticket::default();
        let html = page("<b>", &ticket, &[], &[], &HashMap::new(), &names);
        assert!(html.contains("<title>&lt;b&gt;</title>"));
    }
}
