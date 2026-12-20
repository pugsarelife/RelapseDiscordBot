mod general;

use crate::{Data, Error};

/// Every command the bot registers. Add new features here.
pub fn commands() -> Vec<poise::Command<Data, Error>> {
    vec![general::ping()]
}
