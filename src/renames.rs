use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use poise::serenity_prelude::ChannelId;

const WINDOW: Duration = Duration::from_secs(10 * 60);

/// Discord allows two name or topic changes per channel every 10 minutes. Going over
/// that blocks every other edit to the channel until the time is up.
#[derive(Default)]
pub struct Renames(Mutex<HashMap<ChannelId, Vec<Instant>>>);

impl Renames {
    /// Returns whether the channel can be renamed now, and counts it if so.
    pub fn allow(&self, channel: ChannelId) -> bool {
        let mut all = self.0.lock().unwrap_or_else(|err| err.into_inner());
        all.retain(|_, times| {
            times.retain(|time| time.elapsed() < WINDOW);
            !times.is_empty()
        });
        let times = all.entry(channel).or_default();
        let allowed = times.len() < 2;
        if allowed {
            times.push(Instant::now());
        }
        allowed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_third_rename_is_refused_per_channel() {
        let renames = Renames::default();
        let (one, two) = (ChannelId::new(1), ChannelId::new(2));
        assert!(renames.allow(one) && renames.allow(one));
        assert!(!renames.allow(one));
        assert!(renames.allow(two));
    }
}
