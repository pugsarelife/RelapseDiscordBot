use crate::duration;
use crate::modlog::{BLUE, GREEN, ORANGE, RED};
use crate::settings::Settings;

pub const NO_REASON: &str = "No reason given";

/// Everything that is recorded as a case. The names are shown in `/setup messages`.
#[derive(Clone, Copy, Debug, PartialEq, poise::ChoiceParameter)]
pub enum Action {
    Warn,
    Timeout,
    #[name = "Timeout removed"]
    Untimeout,
    Mute,
    Unmute,
    #[name = "Image mute"]
    ImageMute,
    #[name = "Image unmute"]
    ImageUnmute,
    #[name = "Reaction mute"]
    ReactionMute,
    #[name = "Reaction unmute"]
    ReactionUnmute,
    Jail,
    Unjail,
    Kick,
    Ban,
    Softban,
    Hardban,
    Unban,
    #[name = "Staff roles removed"]
    StripStaff,
    Note,
}

impl Action {
    pub fn title(self) -> &'static str {
        poise::ChoiceParameter::name(&self)
    }

    pub fn past_tense(self) -> &'static str {
        match self {
            Self::Warn => "Warned",
            Self::Timeout => "Timed out",
            Self::Untimeout => "Removed the timeout from",
            Self::Mute => "Muted",
            Self::Unmute => "Unmuted",
            Self::ImageMute => "Image muted",
            Self::ImageUnmute => "Image unmuted",
            Self::ReactionMute => "Reaction muted",
            Self::ReactionUnmute => "Reaction unmuted",
            Self::Jail => "Jailed",
            Self::Unjail => "Unjailed",
            Self::Kick => "Kicked",
            Self::Ban => "Banned",
            Self::Softban => "Softbanned",
            Self::Hardban => "Hardbanned",
            Self::Unban => "Unbanned",
            Self::StripStaff => "Removed the staff roles from",
            Self::Note => "Added a note about",
        }
    }

    pub fn color(self) -> u32 {
        match self {
            Self::Kick | Self::Ban | Self::Softban | Self::Hardban | Self::StripStaff => RED,
            Self::Untimeout
            | Self::Unmute
            | Self::ImageUnmute
            | Self::ReactionUnmute
            | Self::Unjail
            | Self::Unban => GREEN,
            Self::Note => BLUE,
            _ => ORANGE,
        }
    }

    fn default_dm(self) -> &'static str {
        match self {
            Self::Warn => "You were warned in **{server}**.\nReason: {reason}",
            Self::Timeout => "You were timed out in **{server}** for {duration}.\nReason: {reason}",
            Self::Mute => "You were muted in **{server}**.\nReason: {reason}\nDuration: {duration}",
            Self::ImageMute => {
                "You can no longer send images in **{server}**.\nReason: {reason}\nDuration: {duration}"
            }
            Self::ReactionMute => {
                "You can no longer add reactions in **{server}**.\nReason: {reason}\nDuration: {duration}"
            }
            Self::Jail => {
                "You were jailed in **{server}**.\nReason: {reason}\nDuration: {duration}"
            }
            Self::Kick | Self::Softban => "You were kicked from **{server}**.\nReason: {reason}",
            Self::Ban | Self::Hardban => {
                "You were banned from **{server}**.\nReason: {reason}\nDuration: {duration}"
            }
            _ => "",
        }
    }

    /// The setting that holds this action's DM or channel message.
    pub fn message_key(self, target: Target) -> String {
        let prefix = match target {
            Target::Dm => "dm",
            Target::Channel => "message",
        };
        format!("{prefix}_{}", self.title().to_lowercase().replace(' ', "_"))
    }

    /// The text to send for this action, or `None` if there isn't any.
    pub fn template(self, target: Target, settings: &Settings) -> Option<&str> {
        // Notes are for staff only, so the member must never hear about them.
        if self == Self::Note {
            return None;
        }
        let default = match target {
            Target::Dm => self.default_dm(),
            Target::Channel => "",
        };
        let text = settings.text(&self.message_key(target)).unwrap_or(default);
        (!text.is_empty()).then_some(text)
    }
}

#[derive(Clone, Copy)]
pub enum Target {
    Dm,
    Channel,
}

pub struct Placeholders<'a> {
    pub user: &'a str,
    pub moderator: &'a str,
    pub server: &'a str,
    pub reason: &'a str,
    pub secs: Option<u64>,
}

impl Placeholders<'_> {
    pub fn fill(&self, template: &str) -> String {
        let length = self.secs.map_or("Permanent".to_owned(), duration::format);
        let text = template
            .replace("{user}", self.user)
            .replace("{moderator}", self.moderator)
            .replace("{server}", self.server)
            .replace("{duration}", &length)
            .replace("{reason}", self.reason);
        // Discord's message limit.
        text.chars().take(2000).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dm_uses_the_default_until_changed_and_can_be_turned_off() {
        let dm = |settings: Settings| {
            Action::Ban
                .template(Target::Dm, &settings)
                .map(str::to_owned)
        };
        let saved = |value: &str| Settings::from_rows(vec![("dm_ban".into(), value.into())]);
        assert!(dm(Settings::default()).unwrap().contains("banned"));
        assert_eq!(dm(saved("bye")).as_deref(), Some("bye"));
        assert_eq!(dm(saved("")), None);
    }

    #[test]
    fn notes_are_never_sent_to_the_member() {
        let key = Action::Note.message_key(Target::Dm);
        let settings = Settings::from_rows(vec![(key, "secret".into())]);
        assert_eq!(Action::Note.template(Target::Dm, &settings), None);
    }

    #[test]
    fn placeholders_are_filled_in_within_the_message_limit() {
        let long = "é".repeat(1500);
        let mut values = Placeholders {
            user: "<@1>",
            moderator: "<@2>",
            server: "Relapse",
            reason: "{server}",
            secs: Some(60),
        };
        assert_eq!(
            values.fill("{user} {moderator} {server} {duration} {reason}"),
            "<@1> <@2> Relapse 1 minute {server}"
        );
        values.secs = None;
        assert_eq!(values.fill("{duration}"), "Permanent");
        values.reason = &long;
        assert_eq!(values.fill("{reason}{reason}").chars().count(), 2000);
    }
}
