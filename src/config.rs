use std::num::NonZeroU64;

use anyhow::Context as _;

pub struct Config {
    pub token: String,
    pub guild_id: NonZeroU64,
    /// Where to send requests instead of Discord. Only the tests set this.
    pub api_url: Option<String>,
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    fn from_lookup(get: impl Fn(&str) -> Option<String>) -> anyhow::Result<Self> {
        let required = |key: &str| {
            get(key)
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
                .with_context(|| format!("{key} is not set"))
        };

        Ok(Self {
            token: required("DISCORD_TOKEN")?,
            guild_id: required("GUILD_ID")?
                .parse()
                .context("GUILD_ID is not a valid server ID")?,
            api_url: required("DISCORD_API_URL").ok(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(token: &str, guild_id: &str) -> anyhow::Result<Config> {
        Config::from_lookup(|key| match key {
            "DISCORD_TOKEN" => Some(token.to_owned()),
            "GUILD_ID" => Some(guild_id.to_owned()),
            _ => None,
        })
    }

    #[test]
    fn accepts_valid_values() {
        let config = load(" token ", "123").unwrap();
        assert_eq!(config.token, "token");
        assert_eq!(config.guild_id.get(), 123);
        assert_eq!(config.api_url, None);
    }

    #[test]
    fn rejects_missing_or_invalid_values() {
        assert!(Config::from_lookup(|_| None).is_err());
        assert!(load("", "123").is_err());
        assert!(load("token", "0").is_err());
        assert!(load("token", "relapse").is_err());
    }
}
