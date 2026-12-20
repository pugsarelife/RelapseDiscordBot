mod action;
mod cases;
mod channels;
pub mod jail;
mod members;

pub use action::Action;
pub use jail::on_channel_create;

use crate::{Data, Error};

pub fn commands() -> Vec<poise::Command<Data, Error>> {
    vec![
        members::warn(),
        members::timeout(),
        members::untimeout(),
        members::kick(),
        members::ban(),
        members::unban(),
        jail::jail(),
        jail::unjail(),
        channels::purge(),
        channels::lock(),
        channels::unlock(),
        cases::history(),
        cases::case(),
    ]
}
