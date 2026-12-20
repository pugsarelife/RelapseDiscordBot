mod general;
mod moderation;
mod setup;

pub use moderation::{Snipes, end_expired_punishments, on_event, run_scheduled_nukes};

use crate::{Data, Error};

/// Every command the bot registers. Add new features here.
pub fn commands() -> Vec<poise::Command<Data, Error>> {
    let mut commands = vec![general::ping(), setup::setup()];
    commands.extend(moderation::commands());
    commands
}
