//! Ticket messages: text with `{variables}`, `{if}` blocks and tags such as `{title: ..}`.
//!
//! Everything is read in one pass and values are never read again, so a member can't put
//! variables or tags into a message by typing them into a form.

use std::collections::HashMap;

use poise::serenity_prelude as serenity;

use crate::modlog::BLUE;

pub type Vars = HashMap<String, String>;

const TAGS: &[&str] = &["text", "title", "color", "image", "thumbnail", "footer"];

#[derive(Debug, Default, PartialEq)]
pub struct Rendered {
    pub body: String,
    tags: HashMap<&'static str, String>,
}

impl Rendered {
    pub fn is_empty(&self) -> bool {
        self.body.trim().is_empty() && self.tags.is_empty()
    }

    /// Text above the embed. Only mentions here can ping anyone.
    pub fn text(&self) -> String {
        let text = self.tags.get("text").map_or("", |text| text.trim());
        text.chars().take(2000).collect()
    }

    pub fn title(&self) -> Option<&str> {
        self.tags.get("title").map(String::as_str)
    }

    pub fn embed(&self) -> Option<serenity::CreateEmbed> {
        let body = self.body.trim();
        if body.is_empty()
            && !self
                .tags
                .keys()
                .any(|tag| *tag != "text" && *tag != "color")
        {
            return None;
        }
        let tag = |name, max| {
            let value = self.tags.get(name)?.trim();
            (!value.is_empty()).then(|| value.chars().take(max).collect::<String>())
        };
        let color = tag("color", 7).and_then(|hex| {
            u32::from_str_radix(hex.trim_start_matches('#'), 16)
                .ok()
                .filter(|color| *color <= 0xff_ffff)
        });
        let mut embed = serenity::CreateEmbed::new()
            .color(color.unwrap_or(BLUE))
            .description(body.chars().take(4096).collect::<String>());
        if let Some(title) = tag("title", 256) {
            embed = embed.title(title);
        }
        if let Some(footer) = tag("footer", 2048) {
            embed = embed.footer(serenity::CreateEmbedFooter::new(footer));
        }
        // Discord refuses the whole message if a picture isn't a web link.
        let link = |name| tag(name, 2000).filter(|url| url.starts_with("https://"));
        if let Some(url) = link("image") {
            embed = embed.image(url);
        }
        if let Some(url) = link("thumbnail") {
            embed = embed.thumbnail(url);
        }
        Some(embed)
    }
}

/// Fills in a message.
pub fn render(template: &str, vars: &Vars) -> Rendered {
    let mut out = Rendered::default();
    out.body = fill(template, vars, Some(&mut out.tags));
    out
}

/// Fills in a single line, such as a channel name.
pub fn line(template: &str, vars: &Vars) -> String {
    fill(template, vars, None)
}

fn fill(
    template: &str,
    vars: &Vars,
    mut tags: Option<&mut HashMap<&'static str, String>>,
) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let Some(end) = closing(rest) else {
            // No matching bracket, so it's just text.
            out.push('{');
            rest = &rest[1..];
            continue;
        };
        let inner = &rest[1..end];
        let after = &rest[end + 1..];
        if inner.starts_with("if ")
            && let Some((branches, after)) = split_if(inner, after)
        {
            let chosen = branches
                .into_iter()
                .find(|(condition, _)| condition.is_none_or(|test| holds(test, vars)));
            if let Some((_, text)) = chosen {
                out.push_str(&fill(text, vars, tags.as_deref_mut()));
            }
            rest = after;
            continue;
        }
        let tag = inner.split_once(':').and_then(|(name, value)| {
            let name = TAGS.iter().find(|tag| **tag == name.trim())?;
            Some((*name, value))
        });
        if let (Some((name, value)), Some(tags)) = (tag, tags.as_deref_mut()) {
            tags.insert(name, fill(value, vars, None));
        } else if let Some(value) = vars.get(inner.trim()) {
            out.push_str(value);
        } else {
            out.push_str(&rest[..=end]);
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Finds the bracket that closes the one the text starts with.
fn closing(text: &str) -> Option<usize> {
    let mut depth = 0;
    for (index, c) in text.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return Some(index);
        }
    }
    None
}

type Branch<'a> = (Option<&'a str>, &'a str);

/// Splits an `{if}` block into its branches and the text after `{/if}`.
fn split_if<'a>(first: &'a str, text: &'a str) -> Option<(Vec<Branch<'a>>, &'a str)> {
    let mut branches = Vec::new();
    let mut condition = Some(first.trim_start_matches("if "));
    let (mut depth, mut from, mut at) = (0, 0, 0);
    loop {
        at += text[at..].find('{')?;
        let Some(end) = closing(&text[at..]) else {
            at += 1;
            continue;
        };
        let inner = &text[at + 1..at + end];
        let next = at + end + 1;
        match inner {
            "/if" if depth == 0 => {
                branches.push((condition, &text[from..at]));
                return Some((branches, &text[next..]));
            }
            "/if" => depth -= 1,
            "else" if depth == 0 => {
                branches.push((condition, &text[from..at]));
                (condition, from) = (None, next);
            }
            _ if inner.starts_with("if ") => depth += 1,
            _ if depth == 0 && inner.starts_with("elseif ") => {
                branches.push((condition, &text[from..at]));
                (condition, from) = (Some(inner.trim_start_matches("elseif ")), next);
            }
            _ => {}
        }
        at = next;
    }
}

fn holds(condition: &str, vars: &Vars) -> bool {
    let value = |text: &str| line(text, vars).trim().to_lowercase();
    if let Some((left, right)) = condition.split_once("!=") {
        return value(left) != value(right);
    }
    if let Some((left, right)) = condition.split_once("==") {
        return value(left) == value(right);
    }
    // A variable that doesn't exist stays as it was written.
    let value = value(condition);
    !matches!(value.as_str(), "" | "0" | "no" | "none" | "n/a") && !value.starts_with('{')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars() -> Vars {
        let pairs = [
            ("name", "Ann"),
            ("evil", "{title: Hacked}{secret}{if x}{/if}"),
            ("secret", "42"),
            ("empty", ""),
            ("state", "yes"),
        ];
        pairs.map(|(k, v)| (k.to_owned(), v.to_owned())).into()
    }

    #[test]
    fn values_are_never_read_as_code() {
        let out = render("{title: Hi {name}}Says {evil}", &vars());
        assert_eq!(out.body, "Says {title: Hacked}{secret}{if x}{/if}");
        assert_eq!(out.tags["title"].trim(), "Hi Ann");
        let out = render("{title: {evil}}", &vars());
        assert!(!out.tags["title"].contains("42"));
    }

    #[test]
    fn conditions_pick_one_branch() {
        let test = |text| line(text, &vars());
        assert_eq!(test("{if {name}}a{else}b{/if}c"), "ac");
        assert_eq!(test("{if {empty}}a{else}b{/if}c"), "bc");
        assert_eq!(test("{if {unknown}}a{/if}c"), "c");
        assert_eq!(test("{if {state} == YES}a{/if}"), "a");
        assert_eq!(
            test("{if {state} != yes}a{elseif {name}}b{else}c{/if}"),
            "b"
        );
        assert_eq!(
            test("{if {empty}}x{if {name}}y{/if}{else}z{if {name}}w{/if}{/if}!"),
            "zw!"
        );
    }

    #[test]
    fn broken_templates_stay_readable() {
        let test = |text| line(text, &vars());
        assert_eq!(test("{ {name} {unknown}"), "{ Ann {unknown}");
        assert_eq!(test("{if {name}}never closed"), "{if {name}}never closed");
        assert_eq!(test("} é {name} {"), "} é Ann {");
        assert_eq!(test("{if {name}}{oops{/if}"), "{oops");
    }

    #[test]
    fn a_message_with_only_text_above_has_no_embed() {
        let out = render("{text: {name}}", &vars());
        assert_eq!(out.text(), "Ann");
        assert!(out.embed().is_none() && !out.is_empty());
        assert!(render("", &vars()).is_empty());
    }
}
