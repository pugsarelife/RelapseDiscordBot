use std::collections::HashMap;

use poise::serenity_prelude::{ChannelId, RoleId, UserId};

pub const MOD_LOG: &str = "mod_log_channel";
pub const MODERATORS: &str = "moderator_roles";
pub const SENIORS: &str = "senior_roles";
pub const LOCKDOWN_ROLE: &str = "lockdown_role";
pub const JAIL_CHANNEL: &str = "jail_channel";
pub const JAIL_CELLS: &str = "jail_cells";
pub const LOCKDOWN_IGNORED: &str = "lockdown_ignored";

/// Everything chosen through `/setup`.
#[derive(Default)]
pub struct Settings(HashMap<String, String>);

impl Settings {
    pub fn from_rows(rows: Vec<(String, String)>) -> Self {
        Self(rows.into_iter().collect())
    }

    pub fn text(&self, key: &str) -> Option<&str> {
        self.0.get(key).map(String::as_str)
    }

    pub fn roles(&self, key: &str) -> Vec<RoleId> {
        self.text(key).map(parse_ids).unwrap_or_default()
    }

    pub fn users(&self, key: &str) -> Vec<UserId> {
        self.text(key).map(parse_ids).unwrap_or_default()
    }

    pub fn role(&self, key: &str) -> Option<RoleId> {
        self.roles(key).first().copied()
    }

    pub fn channels(&self, key: &str) -> Vec<ChannelId> {
        self.text(key).map(parse_ids).unwrap_or_default()
    }

    pub fn channel(&self, key: &str) -> Option<ChannelId> {
        self.channels(key).first().copied()
    }

    pub fn is_on(&self, key: &str) -> bool {
        self.text(key) == Some("on")
    }
}

pub fn parse_ids<T: From<std::num::NonZeroU64>>(text: &str) -> Vec<T> {
    text.split_whitespace()
        .filter_map(|id| id.parse().ok())
        .map(|id: std::num::NonZeroU64| id.into())
        .collect()
}

pub fn join_ids<T: Copy + Into<u64>>(ids: &[T]) -> String {
    let ids: Vec<_> = ids.iter().map(|id| (*id).into().to_string()).collect();
    ids.join(" ")
}
