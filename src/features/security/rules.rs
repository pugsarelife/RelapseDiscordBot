//! Every protection, what can be set about it, and how that is saved.

use std::collections::BTreeMap;

use poise::serenity_prelude as serenity;
use serde::{Deserialize, Serialize};
use serenity::{ChannelId, Permissions, RoleId};

use super::checks;
use crate::features::moderation::Sentence;
use crate::notice::notice;
use crate::settings::{Settings, parse_ids};
use crate::{Data, Error, duration};

/// The panels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Nuke,
    Raid,
    Filter,
}

impl Group {
    pub const ALL: [Self; 3] = [Self::Nuke, Self::Raid, Self::Filter];

    pub fn key(self) -> &'static str {
        match self {
            Self::Nuke => "nuke",
            Self::Raid => "raid",
            Self::Filter => "filter",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Nuke => "Antinuke",
            Self::Raid => "Antiraid",
            Self::Filter => "Filters",
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            Self::Nuke => "Stops staff and bots who use their permissions to wreck the server.",
            Self::Raid => "Stops waves of fake accounts.",
            Self::Filter => "Deletes messages that break the rules. Staff are never filtered.",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Module {
    Bans,
    Kicks,
    Roles,
    Channels,
    Emojis,
    Webhooks,
    Vanity,
    Bots,
    Permissions,
    MassJoins,
    NewAccounts,
    Avatars,
    Honeypot,
    Caps,
    Emoji,
    Links,
    Invites,
    Spoilers,
    Music,
    Mentions,
    Spam,
    Scams,
    Words,
    Names,
    Points,
    Snipe,
}

/// What can be typed or picked for a setting.
#[derive(Clone, Copy, Debug)]
pub enum Input {
    Number(u64, u64),
    /// At most this many seconds.
    Time(u64),
    Sentence(&'static [Sentence]),
    Toggle,
    Roles,
    /// At most this many.
    Channels(u8),
    /// Several lines, each changed into how it's saved. At most this many.
    Lines(usize, fn(&str) -> Result<String, Error>),
    /// Any of these, as a saved value and what's shown.
    Many(&'static [(&'static str, &'static str)]),
}

impl Input {
    /// Whether it's typed in a form rather than picked from a menu.
    pub fn is_typed(self) -> bool {
        matches!(self, Self::Number(..) | Self::Time(_) | Self::Lines(..))
    }
}

#[derive(Debug)]
pub struct Setting {
    pub key: &'static str,
    pub label: &'static str,
    /// Shown under the label when choosing what to change.
    pub hint: &'static str,
    pub input: Input,
    /// Used until it's changed.
    pub default: &'static str,
}

#[derive(Debug)]
pub struct Spec {
    pub module: Module,
    pub key: &'static str,
    pub name: &'static str,
    pub group: Group,
    pub about: &'static str,
    /// False for settings that aren't a protection, and so can't be turned off.
    pub has_switch: bool,
    pub settings: &'static [Setting],
}

const DAY: u64 = 24 * 60 * 60;

const fn setting(
    key: &'static str,
    label: &'static str,
    hint: &'static str,
    input: Input,
    default: &'static str,
) -> Setting {
    Setting {
        key,
        label,
        hint,
        input,
        default,
    }
}

const fn limit(label: &'static str, max: u64, default: &'static str) -> Setting {
    setting(
        LIMIT,
        label,
        "How many it takes",
        Input::Number(1, max),
        default,
    )
}

const fn window(default: &'static str) -> Setting {
    let hint = "How close together they have to be";
    setting(WINDOW, "Within", hint, Input::Time(60 * 60), default)
}

const fn sentence(choices: &'static [Sentence], default: &'static str) -> Setting {
    let hint = "What happens to who did it";
    setting(
        SENTENCE,
        "Punishment",
        hint,
        Input::Sentence(choices),
        default,
    )
}

const fn length() -> Setting {
    let hint = "For timeouts, jail and bans";
    let input = Input::Time(365 * DAY);
    setting(LENGTH, "Punishment length", hint, input, "")
}

const fn exempt() -> Setting {
    let hint = "Members with these roles are ignored";
    setting(ROLES, "Exempt roles", hint, Input::Roles, "")
}

const fn skipped() -> Setting {
    let hint = "Channels and categories it doesn't look at";
    setting(CHANNELS, "Skipped channels", hint, Input::Channels(25), "")
}

const fn points(default: &'static str) -> Setting {
    let hint = "Added to the member each time";
    setting(POINTS, "Points", hint, Input::Number(0, 100), default)
}

pub const LIMIT: &str = "limit";
pub const WINDOW: &str = "window";
pub const SENTENCE: &str = "punishment";
pub const LENGTH: &str = "length";
pub const ROLES: &str = "roles";
pub const CHANNELS: &str = "channels";
pub const POINTS: &str = "points";

/// What the antinuke can do to someone. A timeout is missing because Discord doesn't allow
/// one for administrators.
const FOR_STAFF: &[Sentence] = &[
    Sentence::Strip,
    Sentence::Jail,
    Sentence::Kick,
    Sentence::Ban,
    Sentence::Hardban,
    Sentence::Nothing,
];
const FOR_JOINS: &[Sentence] = &[
    Sentence::Kick,
    Sentence::Ban,
    Sentence::Softban,
    Sentence::Jail,
    Sentence::Timeout,
    Sentence::Nothing,
];
const FOR_BAIT: &[Sentence] = &[Sentence::Softban, Sentence::Ban, Sentence::Jail];
pub const FOR_MESSAGES: &[Sentence] = &[
    Sentence::Delete,
    Sentence::Warn,
    Sentence::Timeout,
    Sentence::Jail,
    Sentence::Kick,
    Sentence::Softban,
    Sentence::Ban,
];

/// The permissions that can be watched. Discord's bits, and their names in Discord.
const WATCHABLE: &[(&str, &str)] = &[
    ("ADMINISTRATOR", "Administrator"),
    ("BAN_MEMBERS", "Ban members"),
    ("KICK_MEMBERS", "Kick members"),
    ("MODERATE_MEMBERS", "Timeout members"),
    ("MANAGE_GUILD", "Manage server"),
    ("MANAGE_CHANNELS", "Manage channels"),
    ("MANAGE_ROLES", "Manage roles"),
    ("MANAGE_WEBHOOKS", "Manage webhooks"),
    ("MANAGE_GUILD_EXPRESSIONS", "Manage expressions"),
    ("MANAGE_NICKNAMES", "Manage nicknames"),
    ("MENTION_EVERYONE", "Mention everyone"),
    ("VIEW_AUDIT_LOG", "View audit log"),
];

const HIDEABLE: &[(&str, &str)] = &[
    ("invites", "Server invites"),
    ("links", "Links that aren't allowed"),
    ("words", "Filtered words"),
    ("images", "Images"),
    ("files", "Files"),
    ("music", "Music files"),
];

/// A protection against doing something too often.
const fn nuke(
    module: Module,
    key: &'static str,
    name: &'static str,
    about: &'static str,
    settings: &'static [Setting],
) -> Spec {
    Spec {
        module,
        key,
        name,
        group: Group::Nuke,
        about,
        has_switch: true,
        settings,
    }
}

const fn raid(
    module: Module,
    key: &'static str,
    name: &'static str,
    about: &'static str,
    settings: &'static [Setting],
) -> Spec {
    Spec {
        module,
        key,
        name,
        group: Group::Raid,
        about,
        has_switch: true,
        settings,
    }
}

const fn filter(
    module: Module,
    key: &'static str,
    name: &'static str,
    about: &'static str,
    settings: &'static [Setting],
) -> Spec {
    Spec {
        module,
        key,
        name,
        group: Group::Filter,
        about,
        has_switch: true,
        settings,
    }
}

const COMMANDS: Setting = setting(
    "commands",
    "Count bot commands",
    "Also count what they do with my commands",
    Input::Toggle,
    "on",
);

pub static SPECS: &[Spec] = &[
    nuke(
        Module::Bans,
        "bans",
        "Mass bans",
        "Someone bans many members.",
        &[
            limit("Bans", 100, "5"),
            window("10"),
            sentence(FOR_STAFF, "strip"),
            COMMANDS,
        ],
    ),
    nuke(
        Module::Kicks,
        "kicks",
        "Mass kicks",
        "Someone kicks many members, or removes inactive ones in bulk.",
        &[
            limit("Kicks", 100, "5"),
            window("10"),
            sentence(FOR_STAFF, "strip"),
            COMMANDS,
        ],
    ),
    nuke(
        Module::Roles,
        "roles",
        "Role deletes",
        "Someone deletes many roles.",
        &[
            limit("Deleted roles", 100, "3"),
            window("10"),
            sentence(FOR_STAFF, "strip"),
        ],
    ),
    nuke(
        Module::Channels,
        "channels",
        "Channels",
        "Someone creates or deletes many channels.",
        &[
            limit("Created or deleted channels", 100, "3"),
            window("10"),
            sentence(FOR_STAFF, "strip"),
        ],
    ),
    nuke(
        Module::Emojis,
        "emojis",
        "Emoji deletes",
        "Someone deletes many emojis.",
        &[
            limit("Deleted emojis", 100, "5"),
            window("10"),
            sentence(FOR_STAFF, "strip"),
        ],
    ),
    nuke(
        Module::Webhooks,
        "webhooks",
        "Webhooks",
        "Someone creates many webhooks, which can post as anyone.",
        &[
            limit("Created webhooks", 100, "3"),
            window("10"),
            sentence(FOR_STAFF, "strip"),
        ],
    ),
    nuke(
        Module::Vanity,
        "vanity",
        "Custom invite link",
        "Someone changes the server's own invite link. Discord doesn't let me change it back.",
        &[sentence(FOR_STAFF, "strip")],
    ),
    nuke(
        Module::Bots,
        "bots",
        "Bots that weren't approved",
        "Someone adds a bot that isn't on the whitelist. The bot is kicked.",
        &[sentence(FOR_STAFF, "nothing")],
    ),
    nuke(
        Module::Permissions,
        "permissions",
        "Watched permissions",
        "Someone gives a watched permission to a role, or takes one away. The change is undone.",
        &[
            setting(
                "watched",
                "Permissions",
                "Which ones to watch",
                Input::Many(WATCHABLE),
                "ADMINISTRATOR BAN_MEMBERS KICK_MEMBERS MANAGE_GUILD MANAGE_CHANNELS MANAGE_ROLES MANAGE_WEBHOOKS",
            ),
            sentence(FOR_STAFF, "nothing"),
        ],
    ),
    raid(
        Module::MassJoins,
        "mass_joins",
        "Mass joins",
        "Many accounts join at once. The server goes into raid mode until staff end it.",
        &[
            limit("Joins", 100, "7"),
            window("10"),
            sentence(FOR_JOINS, "kick"),
            length(),
            setting(
                "during",
                "Punish everyone who joins in raid mode",
                "Also anyone who joins after the raid was noticed",
                Input::Toggle,
                "on",
            ),
            setting(
                "lock",
                "Lock the server in raid mode",
                "Like /lockdown, until raid mode ends",
                Input::Toggle,
                "off",
            ),
        ],
    ),
    raid(
        Module::NewAccounts,
        "new_accounts",
        "New accounts",
        "Someone joins with an account that was made recently.",
        &[
            setting(
                LIMIT,
                "Days",
                "How old an account has to be",
                Input::Number(1, 365),
                "7",
            ),
            sentence(FOR_JOINS, "kick"),
            length(),
        ],
    ),
    raid(
        Module::Avatars,
        "avatars",
        "Default avatars",
        "Someone joins without a profile picture.",
        &[sentence(FOR_JOINS, "kick"), length()],
    ),
    raid(
        Module::Honeypot,
        "honeypot",
        "Honeypot",
        "A bait channel for spam bots and hacked accounts. Anyone but staff who writes in it is punished.",
        &[
            setting(CHANNELS, "Bait channels", "Up to 5", Input::Channels(5), ""),
            sentence(FOR_BAIT, "softban"),
            length(),
        ],
    ),
    filter(
        Module::Caps,
        "caps",
        "Capitals",
        "Messages with many capital letters.",
        &[
            limit("Capital letters", 1000, "30"),
            sentence(FOR_MESSAGES, "delete"),
            length(),
            points("0"),
            exempt(),
            skipped(),
        ],
    ),
    filter(
        Module::Emoji,
        "emoji",
        "Emoji",
        "Messages with many emojis.",
        &[
            limit("Emojis", 200, "8"),
            sentence(FOR_MESSAGES, "delete"),
            length(),
            points("0"),
            exempt(),
            skipped(),
        ],
    ),
    filter(
        Module::Links,
        "links",
        "Links",
        "Messages with links to sites that aren't allowed.",
        &[
            limit("Links", 50, "1"),
            setting(
                "sites",
                "Allowed sites",
                "One per line, such as youtube.com",
                Input::Lines(100, checks::site),
                "",
            ),
            sentence(FOR_MESSAGES, "delete"),
            length(),
            points("0"),
            exempt(),
            skipped(),
        ],
    ),
    filter(
        Module::Invites,
        "invites",
        "Invites",
        "Messages with invites to other servers.",
        &[
            sentence(FOR_MESSAGES, "delete"),
            length(),
            points("0"),
            exempt(),
            skipped(),
        ],
    ),
    filter(
        Module::Spoilers,
        "spoilers",
        "Spoilers",
        "Messages with ||hidden|| text.",
        &[
            limit("Spoilers", 50, "1"),
            sentence(FOR_MESSAGES, "delete"),
            length(),
            points("0"),
            exempt(),
            skipped(),
        ],
    ),
    filter(
        Module::Music,
        "music",
        "Music files",
        "Messages with sound files. Voice messages are fine.",
        &[
            sentence(FOR_MESSAGES, "delete"),
            length(),
            points("0"),
            exempt(),
            skipped(),
        ],
    ),
    filter(
        Module::Mentions,
        "mentions",
        "Mass mentions",
        "Messages that mention many people and roles.",
        &[
            limit("Mentions", 100, "9"),
            sentence(FOR_MESSAGES, "ban"),
            length(),
            points("1"),
            exempt(),
            skipped(),
        ],
    ),
    filter(
        Module::Spam,
        "spam",
        "Spam",
        "Many messages from one person in a short time. All of them are deleted.",
        &[
            limit("Messages", 100, "5"),
            setting(
                WINDOW,
                "Within",
                "How close together they have to be",
                Input::Time(60),
                "5",
            ),
            sentence(FOR_MESSAGES, "delete"),
            length(),
            points("0"),
            exempt(),
            skipped(),
        ],
    ),
    filter(
        Module::Scams,
        "scams",
        "Scam images",
        "The same pictures posted in several channels within a minute, as hacked accounts do.",
        &[
            setting(
                LIMIT,
                "Channels",
                "How many channels it takes",
                Input::Number(2, 20),
                "2",
            ),
            sentence(FOR_MESSAGES, "softban"),
            length(),
            points("1"),
            exempt(),
            skipped(),
        ],
    ),
    filter(
        Module::Words,
        "words",
        "Words",
        "Messages with words or patterns you choose.",
        &[
            setting(
                "words",
                "Blocked words",
                "One per line. Use * for any ending or start",
                Input::Lines(500, checks::word),
                "",
            ),
            setting(
                "allowed",
                "Allowed words",
                "Never blocked, even if a pattern matches",
                Input::Lines(500, checks::word),
                "",
            ),
            setting(
                "patterns",
                "Patterns",
                "Regular expressions, one per line",
                Input::Lines(25, checks::pattern),
                "",
            ),
            sentence(FOR_MESSAGES, "delete"),
            length(),
            points("0"),
            exempt(),
            skipped(),
        ],
    ),
    filter(
        Module::Names,
        "names",
        "Names",
        "Changes fancy letters in names to normal ones, and removes symbols that put a name on top of the list.",
        &[exempt()],
    ),
    Spec {
        module: Module::Points,
        key: "points",
        name: "Points and escalation",
        group: Group::Filter,
        about: "Punishes members as they collect points.",
        has_switch: false,
        settings: &[
            setting(
                "steps",
                "Escalation",
                "One per line, such as: 5 timeout 15m",
                Input::Lines(25, checks::step),
                "",
            ),
            setting(
                "most",
                "Most points",
                "A member can't have more than this",
                Input::Number(5, 100),
                "25",
            ),
            setting(
                "staff",
                "Points for staff actions",
                "One per line, such as: warn 1",
                Input::Lines(10, checks::staff_points),
                "",
            ),
            setting(
                "expire",
                "Points expire after",
                "Never, if left empty",
                Input::Time(365 * DAY),
                "",
            ),
            setting(
                "tell",
                "Tell members their points",
                "And what happens next",
                Input::Toggle,
                "on",
            ),
        ],
    },
    Spec {
        module: Module::Snipe,
        key: "snipe",
        name: "Snipe",
        group: Group::Filter,
        about: "Whether staff can bring deleted messages back with /snipe, and which ones.",
        has_switch: false,
        settings: &[
            setting(
                "show",
                "Let staff use /snipe",
                "While this is off, nothing is remembered",
                Input::Toggle,
                "on",
            ),
            setting(
                "hidden",
                "Hidden",
                "Messages with any of these can't be brought back",
                Input::Many(HIDEABLE),
                "invites words",
            ),
        ],
    },
];

impl Module {
    pub fn spec(self) -> &'static Spec {
        let mut all = SPECS.iter();
        all.find(|spec| spec.module == self)
            .expect("every module has a spec")
    }

    pub fn from_key(key: &str) -> Option<Self> {
        let mut all = SPECS.iter();
        all.find(|spec| spec.key == key).map(|spec| spec.module)
    }
}

impl Spec {
    pub fn setting(&self, key: &str) -> Option<&'static Setting> {
        self.settings.iter().find(|setting| setting.key == key)
    }

    fn saved_as(&self) -> String {
        format!("rule_{}", self.key)
    }
}

/// A filter's own settings for one channel or category.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub on: bool,
    /// Replaces the filter's settings.
    pub values: BTreeMap<String, String>,
}

/// A protection's settings. Anything that wasn't changed is left out.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Rule {
    #[serde(skip, default = "nothing")]
    pub spec: &'static Spec,
    pub on: bool,
    values: BTreeMap<String, String>,
    pub places: BTreeMap<u64, Place>,
}

fn nothing() -> &'static Spec {
    &SPECS[0]
}

impl Rule {
    pub fn load(settings: &Settings, module: Module) -> Self {
        let spec = module.spec();
        let saved = settings.text(&spec.saved_as());
        let mut rule = saved
            .and_then(|text| serde_json::from_str(text).ok())
            .unwrap_or(Self {
                spec,
                on: false,
                values: BTreeMap::new(),
                places: BTreeMap::new(),
            });
        rule.spec = spec;
        rule
    }

    /// Changes a rule. Only one change happens at a time, so none is lost.
    pub async fn change(
        data: &Data,
        module: Module,
        change: impl FnOnce(&mut Self) -> Result<(), Error>,
    ) -> Result<Self, Error> {
        let _guard = data.security.saving.lock().await;
        let mut rule = Self::load(&data.db.settings().await?, module);
        change(&mut rule)?;
        let text = serde_json::to_string(&rule)?;
        data.db.set(&rule.spec.saved_as(), &text).await?;
        Ok(rule)
    }

    pub fn get(&self, key: &str) -> &str {
        let default = || self.spec.setting(key).map_or("", |setting| setting.default);
        self.values.get(key).map_or_else(default, String::as_str)
    }

    pub fn set(&mut self, key: &str, value: String) {
        self.values.insert(key.to_owned(), value);
    }

    pub fn number(&self, key: &str) -> u64 {
        self.get(key).parse().unwrap_or(0)
    }

    pub fn limit(&self) -> usize {
        self.number(LIMIT).max(1) as usize
    }

    pub fn secs(&self, key: &str) -> Option<u64> {
        self.get(key).parse().ok().filter(|secs| *secs > 0)
    }

    pub fn is_on(&self, key: &str) -> bool {
        self.get(key) == "on"
    }

    pub fn sentence(&self) -> Sentence {
        Sentence::from_key(self.get(SENTENCE)).unwrap_or(Sentence::Nothing)
    }

    pub fn lines(&self, key: &str) -> impl Iterator<Item = &str> + Clone {
        self.get(key).lines().filter(|line| !line.is_empty())
    }

    pub fn has(&self, key: &str, value: &str) -> bool {
        self.get(key).split_whitespace().any(|found| found == value)
    }

    pub fn channels(&self) -> Vec<ChannelId> {
        parse_ids(self.get(CHANNELS))
    }

    pub fn exempts(&self, roles: &[RoleId]) -> bool {
        let exempt: Vec<RoleId> = parse_ids(self.get(ROLES));
        exempt.iter().any(|role| roles.contains(role))
    }

    pub fn watched(&self) -> Permissions {
        let names = self.get("watched").split_whitespace();
        names.filter_map(Permissions::from_name).collect()
    }

    /// The rule as it applies in a channel, or `None` if it doesn't. `channels` is the
    /// channel and then what it's in.
    pub fn at(mut self, channels: &[ChannelId]) -> Option<Self> {
        let own = channels.iter().find_map(|id| self.places.remove(&id.get()));
        if let Some(place) = own {
            self.on = place.on;
            self.values.extend(place.values);
        } else if self.spec.group == Group::Filter {
            let skipped = self.channels();
            if channels.iter().any(|id| skipped.contains(id)) {
                return None;
            }
        }
        self.on.then_some(self)
    }
}

/// Checks something that was typed. Returns how it's saved.
pub fn parse(setting: &Setting, text: &str) -> Result<String, Error> {
    let text = text.trim();
    match setting.input {
        Input::Number(min, max) => {
            let number = text.parse().ok();
            let number: Option<u64> = number.filter(|number| (min..=max).contains(number));
            let wrong = || notice(format!("Use a number from {min} to {max}."));
            Ok(number.ok_or_else(wrong)?.to_string())
        }
        Input::Time(_) if text.is_empty() => Ok(setting.default.to_owned()),
        Input::Time(max) => {
            let secs = duration::parse(text).filter(|secs| (1..=max).contains(secs));
            let most = duration::format(max);
            let wrong = || {
                notice(format!(
                    "Use a time like `30s`, `10m` or `1d`, up to {most}."
                ))
            };
            Ok(secs.ok_or_else(wrong)?.to_string())
        }
        Input::Lines(most, clean) => {
            let mut lines = Vec::new();
            for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
                let line = clean(line)?;
                if !lines.contains(&line) {
                    lines.push(line);
                }
            }
            if lines.len() > most {
                return Err(notice(format!("You can have at most {most} of these.")));
            }
            let text = lines.join("\n");
            // The form can't show more, so changing it would lose the rest.
            if text.chars().count() > 4000 {
                return Err(notice("The whole list can have at most 4000 characters."));
            }
            Ok(text)
        }
        _ => Ok(text.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_default_is_allowed() {
        for spec in SPECS {
            assert_eq!(Module::from_key(spec.key), Some(spec.module));
            assert!(spec.about.len() <= 200 && spec.settings.len() <= 25);
            let rule = Rule::load(&Settings::default(), spec.module);
            for setting in spec.settings {
                // Discord's limits for menus and forms.
                assert!(setting.label.len() <= 45, "{}", setting.label);
                assert!(setting.hint.len() <= 100, "{}", setting.hint);
                match setting.input {
                    Input::Number(..) => {
                        assert_eq!(parse(setting, setting.default).unwrap(), setting.default);
                    }
                    Input::Sentence(choices) => assert!(choices.contains(&rule.sentence())),
                    Input::Many(choices) => {
                        for value in setting.default.split_whitespace() {
                            assert!(choices.iter().any(|(key, _)| *key == value), "{value}");
                        }
                    }
                    _ => {}
                }
            }
        }
        let watched = Rule::load(&Settings::default(), Module::Permissions).watched();
        assert_eq!(watched.bits().count_ones(), 7);
        for (name, _) in WATCHABLE {
            assert!(Permissions::from_name(name).is_some(), "{name}");
        }
    }

    #[test]
    fn a_channel_can_have_its_own_settings() {
        let (category, channel) = (ChannelId::new(1), ChannelId::new(2));
        let mut rule = Rule::load(&Settings::default(), Module::Caps);
        rule.on = true;
        let here = [channel, category];
        assert_eq!(rule.clone().at(&here).unwrap().limit(), 30);
        rule.set(CHANNELS, "1".into());
        assert!(rule.clone().at(&here).is_none());
        let mut place = Place {
            on: true,
            ..Place::default()
        };
        place.values.insert(LIMIT.into(), "5".into());
        rule.places.insert(2, place);
        rule.on = false;
        assert_eq!(rule.clone().at(&here).unwrap().limit(), 5);
        assert!(rule.at(&[category]).is_none());
    }

    #[test]
    fn typed_settings_are_checked() {
        let read = |module: Module, key: &str, text: &str| {
            parse(module.spec().setting(key).unwrap(), text).ok()
        };
        assert_eq!(read(Module::Bans, LIMIT, " 7 ").as_deref(), Some("7"));
        assert_eq!(read(Module::Bans, LIMIT, "0"), None);
        assert_eq!(read(Module::Bans, LIMIT, "many"), None);
        assert_eq!(read(Module::Spam, WINDOW, "10s").as_deref(), Some("10"));
        assert_eq!(read(Module::Spam, WINDOW, "2m"), None);
        assert_eq!(read(Module::Points, "expire", "").as_deref(), Some(""));
        let words = read(Module::Words, "words", "One\n\n two\none");
        assert_eq!(words.as_deref(), Some("one\ntwo"));
        assert_eq!(read(Module::Words, "patterns", "(oops"), None);
    }
}
