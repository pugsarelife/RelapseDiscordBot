//! What's in a message or name. Nothing here talks to Discord.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::{Regex, RegexBuilder};
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

use super::rules::Rule;
use crate::features::moderation::Sentence;
use crate::notice::notice;
use crate::{Error, duration};

static LINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)https?://(?:[^\s/?#@]*@)?([^\s/?#:<>()|]+)").unwrap());
static INVITE: LazyLock<Regex> = LazyLock::new(|| {
    let hosts = r"discord\.(?:gg|me|io|li)|discord(?:app)?\.com/invite|dsc\.gg";
    Regex::new(&format!(r"(?i)\b(?:{hosts})/+([\w-]+)")).unwrap()
});
static MENTION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<@[!&]?(\d+)>").unwrap());
static CUSTOM_EMOJI: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<a?:\w+:\d+>").unwrap());

const SOUNDS: [&str; 9] = [
    "mp3", "wav", "ogg", "flac", "m4a", "aac", "opus", "wma", "aiff",
];

pub fn capitals(text: &str) -> usize {
    text.chars().filter(|c| c.is_uppercase()).count()
}

pub fn emojis(text: &str) -> usize {
    let custom = CUSTOM_EMOJI.find_iter(text).count();
    let (mut count, mut flags, mut is_joined) = (0, 0, false);
    for c in text.chars() {
        match c as u32 {
            // A flag is two of these.
            0x1F1E6..=0x1F1FF => flags += 1,
            // Skin tones belong to the emoji before them.
            0x1F3FB..=0x1F3FF => {}
            0x1F300..=0x1FAFF | 0x2600..=0x27BF | 0x2B00..=0x2BFF | 0x2300..=0x23FF
                if !is_joined =>
            {
                count += 1;
            }
            _ => {}
        }
        // Joins two emojis into one, such as a family.
        is_joined = c == '\u{200D}';
    }
    custom + count + flags / 2
}

pub fn spoilers(text: &str) -> usize {
    text.matches("||").count() / 2
}

pub fn invites(text: &str) -> Vec<&str> {
    let found = INVITE.captures_iter(text);
    found.filter_map(|m| Some(m.get(1)?.as_str())).collect()
}

/// How many links go to sites that aren't allowed. Invites have their own filter.
pub fn links<'a>(text: &str, allowed: impl Iterator<Item = &'a str> + Clone) -> usize {
    let text = INVITE.replace_all(text, "");
    let hosts = LINK.captures_iter(&text).map(|found| {
        let host = found[1].to_lowercase();
        host.trim_end_matches('.').to_owned()
    });
    let is_allowed = |host: &str| {
        allowed.clone().any(|site| {
            host.strip_suffix(site)
                .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
        })
    };
    hosts.filter(|host| !is_allowed(host)).count()
}

/// How many different people and roles are mentioned. Being replied to doesn't count.
pub fn mentions(text: &str) -> usize {
    let found = MENTION.captures_iter(text).map(|found| found[1].to_owned());
    found.collect::<HashSet<_>>().len()
}

pub fn is_sound(file: &str) -> bool {
    let ending = file.rsplit_once('.').map(|(_, ending)| ending);
    ending.is_some_and(|ending| SOUNDS.contains(&ending.to_lowercase().as_str()))
}

/// Takes away what people use to get around a word filter: fancy letters, accents and
/// characters that can't be seen.
fn plain(text: &str) -> String {
    let visible = text.nfkd().filter(|c| !is_hidden(*c));
    let letters = visible.filter(|c| !is_combining_mark(*c));
    letters.collect::<String>().to_lowercase()
}

fn is_hidden(c: char) -> bool {
    matches!(c, '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{115F}'..='\u{1160}'
        | '\u{17B4}'..='\u{17B5}' | '\u{180B}'..='\u{180E}' | '\u{200B}'..='\u{200F}'
        | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{3164}' | '\u{FE00}'..='\u{FE0F}'
        | '\u{FEFF}' | '\u{FFA0}' | '\u{E0000}'..='\u{E0FFF}')
}

/// The word filter's lists, ready to use.
pub struct Words {
    /// The settings this was made from.
    source: [String; 3],
    blocked: Option<Regex>,
    allowed: Option<Regex>,
    patterns: Vec<Regex>,
}

impl Words {
    fn source(rule: &Rule) -> [String; 3] {
        ["words", "allowed", "patterns"].map(|key| rule.get(key).to_owned())
    }

    pub fn is_current(&self, rule: &Rule) -> bool {
        self.source == Self::source(rule)
    }

    pub fn new(rule: &Rule) -> Self {
        Self {
            source: Self::source(rule),
            blocked: any_word(rule.lines("words")),
            allowed: any_word(rule.lines("allowed")),
            patterns: rule.lines("patterns").flat_map(compile).collect(),
        }
    }

    pub fn matches(&self, text: &str) -> bool {
        let mut text = plain(text);
        if let Some(allowed) = &self.allowed {
            text = allowed.replace_all(&text, " ").into_owned();
        }
        self.blocked.iter().any(|words| words.is_match(&text))
            || self.patterns.iter().any(|pattern| pattern.is_match(&text))
    }
}

/// Matches any of the words, but not inside longer ones. `*` stands for the rest of a word.
fn any_word<'a>(words: impl Iterator<Item = &'a str>) -> Option<Regex> {
    let words: Vec<_> = words
        .map(|word| regex::escape(&plain(word)).replace(r"\*", r"\w*"))
        .collect();
    if words.is_empty() {
        return None;
    }
    Regex::new(&format!(
        r"\b{{start-half}}(?:{})\b{{end-half}}",
        words.join("|")
    ))
    .ok()
}

fn compile(pattern: &str) -> Result<Regex, regex::Error> {
    RegexBuilder::new(pattern)
        .case_insensitive(true)
        .size_limit(1 << 18)
        .build()
}

/// A name without fancy letters and without symbols in front, or `None` if it's fine.
pub fn clean_name(name: &str) -> Option<String> {
    let mut letters: String = name.nfkd().filter(|c| !is_hidden(*c)).collect();
    // Accents are put back on their letters, but not piles of them.
    let mut marks = 0;
    letters.retain(|c| {
        marks = if is_combining_mark(c) { marks + 1 } else { 0 };
        marks <= 2
    });
    let letters: String = letters.nfc().collect();
    let clean = letters.trim_start_matches(|c: char| !c.is_alphanumeric());
    let clean = clean.trim();
    if clean == name {
        return None;
    }
    let clean: String = clean.chars().take(32).collect();
    Some(match clean.trim() {
        "" => "Member".to_owned(),
        clean => clean.to_owned(),
    })
}

pub fn word(text: &str) -> Result<String, Error> {
    if text.chars().count() > 60 {
        return Err(notice("A word can have at most 60 characters."));
    }
    if text.chars().all(|c| c == '*' || c.is_whitespace()) {
        return Err(notice("`*` alone would block everything."));
    }
    Ok(text.to_lowercase())
}

pub fn pattern(text: &str) -> Result<String, Error> {
    let wrong = || notice(format!("`{text}` isn't a pattern I can use."));
    let pattern = compile(text).map_err(|_| wrong())?;
    if pattern.is_match("") {
        return Err(notice(format!("`{text}` would block everything.")));
    }
    Ok(text.to_owned())
}

pub fn site(text: &str) -> Result<String, Error> {
    let site = text.to_lowercase();
    let site = site
        .split_once("://")
        .map_or(site.as_str(), |(_, rest)| rest);
    let site = site.split(['/', '?', '#', ':']).next().unwrap_or_default();
    let site = site.trim_start_matches("*.").trim_start_matches("www.");
    if !site.contains('.') || site.contains(char::is_whitespace) || site.starts_with('.') {
        return Err(notice(format!(
            "`{text}` isn't a site. Use one like `youtube.com`."
        )));
    }
    Ok(site.to_owned())
}

/// A punishment for reaching a number of points.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub points: u64,
    pub sentence: Sentence,
    pub secs: Option<u64>,
    pub reason: Option<String>,
}

impl Step {
    pub fn parse(line: &str) -> Option<Self> {
        let (rest, reason) = match line.split_once('|') {
            Some((rest, reason)) => (rest, Some(reason.trim().to_owned())),
            None => (line, None),
        };
        let mut words = rest.split_whitespace();
        let points = words
            .next()?
            .parse()
            .ok()
            .filter(|n| (1..=100).contains(n))?;
        let sentence = Sentence::from_key(&words.next()?.to_lowercase())?;
        let allowed = [
            Sentence::Warn,
            Sentence::Timeout,
            Sentence::Jail,
            Sentence::Kick,
            Sentence::Softban,
            Sentence::Ban,
        ];
        let secs = match words.next() {
            Some(text) => Some(duration::parse(text)?),
            None => None,
        };
        // Discord's own limit on timeouts.
        let is_too_long = sentence == Sentence::Timeout && secs > Some(28 * 24 * 60 * 60);
        let is_fine = allowed.contains(&sentence)
            && words.next().is_none()
            && (secs.is_none() || sentence.has_length())
            && secs.is_none_or(|secs| secs <= 365 * 24 * 60 * 60)
            && !is_too_long;
        is_fine.then_some(Self {
            points,
            sentence,
            secs,
            reason: reason.filter(|reason| !reason.is_empty()),
        })
    }
}

pub fn step(text: &str) -> Result<String, Error> {
    let example = "Use points, a punishment and a length, such as `5 timeout 15m` or `20 ban`. You can add `| reason`. The punishments are warn, timeout, jail, kick, softban and ban.";
    match Step::parse(text) {
        Some(_) if text.len() <= 300 => Ok(text.to_owned()),
        _ => Err(notice(format!("I can't read `{text}`. {example}"))),
    }
}

/// What staff can do that adds points.
pub const STAFF_ACTIONS: [&str; 5] = ["warn", "timeout", "mute", "jail", "purge"];

pub fn staff_points(text: &str) -> Result<String, Error> {
    let text = text.to_lowercase();
    let mut words = text.split_whitespace();
    let action = words.next().unwrap_or_default();
    let points = words.next().and_then(|points| points.parse::<u64>().ok());
    match points {
        Some(points @ 1..=100) if STAFF_ACTIONS.contains(&action) && words.next().is_none() => {
            Ok(format!("{action} {points}"))
        }
        _ => Err(notice(format!(
            "I can't read `{text}`. Use an action and points, such as `warn 1`. The actions are {}.",
            STAFF_ACTIONS.join(", ")
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::security::rules::Module;
    use crate::settings::Settings;

    #[test]
    fn things_are_counted() {
        assert_eq!(capitals("ABC def ÉÑ 12"), 5);
        assert_eq!(emojis("hi 😀😀 <:a:1><a:b:22>"), 4);
        assert_eq!(emojis("👨‍👩‍👧 👍🏽 🇳🇱 ❤️"), 4);
        assert_eq!(emojis("plain text 123 ✓"), 1);
        assert_eq!(spoilers("||a|| b ||c||"), 2);
        assert_eq!(spoilers("a || b"), 0);
        assert_eq!(mentions("<@1> <@!1> <@&2> <@3> <#4>"), 3);
        assert!(is_sound("song.MP3") && !is_sound("song.png") && !is_sound("mp3"));
    }

    #[test]
    fn links_to_allowed_sites_are_fine() {
        let count = |text: &str| links(text, ["youtube.com", "relapse.gg"].into_iter());
        assert_eq!(
            count("https://youtube.com/watch https://www.youtube.com"),
            0
        );
        assert_eq!(count("http://evil.com and HTTPS://Evil.com/x"), 2);
        // These only look like an allowed site.
        assert_eq!(
            count("https://notyoutube.com https://youtube.com.evil.com"),
            2
        );
        assert_eq!(count("https://youtube.com@evil.com/"), 1);
        assert_eq!(count("https://discord.gg/abc no link.here"), 0);
        assert_eq!(count("<https://evil.com>"), 1);
    }

    #[test]
    fn invites_are_found() {
        assert_eq!(invites("join discord.gg/abc-1 now"), ["abc-1"]);
        assert_eq!(invites("https://discord.com/invite/xyz"), ["xyz"]);
        assert_eq!(
            invites("DISCORD.GG/Abc discordapp.com/invite/q"),
            ["Abc", "q"]
        );
        assert!(invites("discord.com/channels/1/2 notdiscord.ggg/a").is_empty());
    }

    #[test]
    fn words_are_found_without_catching_innocent_ones() {
        let mut rule = Rule::load(&Settings::default(), Module::Words);
        rule.set("words", "ass\nbad word\nspam*".into());
        rule.set("allowed", "spammer".into());
        rule.set("patterns", r"\d{4}-\d{4}".into());
        let words = Words::new(&rule);
        for text in [
            "ASS",
            "you ass!",
            "a bad word.",
            "spamming",
            "𝓪𝓼𝓼",
            "a\u{200B}ss",
            "áss",
            "1234-5678",
        ] {
            assert!(words.matches(text), "{text}");
        }
        for text in ["class", "assume", "bad words", "spammer spammer", "123-456"] {
            assert!(!words.matches(text), "{text}");
        }
        assert!(words.is_current(&rule));
        rule.set("words", "other".into());
        assert!(!words.is_current(&rule));
    }

    #[test]
    fn names_are_cleaned_once() {
        for (name, clean) in [
            ("𝓭𝓮𝓻𝓻𝓲𝓬𝓴", "derrick"),
            ("!!! Max", "Max"),
            ("ＷＩＤＥ", "WIDE"),
            ("!!!", "Member"),
            ("\u{200B}", "Member"),
        ] {
            assert_eq!(clean_name(name).as_deref(), Some(clean));
            assert_eq!(clean_name(clean), None);
        }
        for fine in ["Max", "José", "Ольга", "山田", "max_01", "Max !"] {
            assert_eq!(clean_name(fine), None, "{fine}");
        }
        let zalgo = format!("a{}b", "\u{0301}".repeat(20));
        let clean = clean_name(&zalgo).unwrap();
        assert!(clean.chars().count() <= 4);
        assert_eq!(clean_name(&clean), None);
    }

    #[test]
    fn lists_are_checked() {
        let shown = |result: Result<String, Error>| result.ok();
        let sites = ["https://www.YouTube.com/x", "*.youtube.com", "youtube.com"];
        for text in sites {
            assert_eq!(shown(site(text)).as_deref(), Some("youtube.com"));
        }
        assert!(site("youtube").is_err() && site("a b.com").is_err());
        assert!(pattern("a*").is_err() && pattern("a+").is_ok());
        assert!(word("*").is_err());
        let found = Step::parse("5 Timeout 15m | Too much").unwrap();
        assert_eq!((found.points, found.secs), (5, Some(900)));
        assert_eq!(found.reason.as_deref(), Some("Too much"));
        for wrong in [
            "5",
            "0 kick",
            "5 kick 1h",
            "5 hug",
            "5 timeout 60d",
            "5 ban 1d x",
        ] {
            assert!(step(wrong).is_err(), "{wrong}");
        }
        assert_eq!(shown(staff_points("Warn  2")).as_deref(), Some("warn 2"));
        assert!(staff_points("hug 2").is_err() && staff_points("warn").is_err());
    }
}
