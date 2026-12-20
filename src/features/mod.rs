mod general;
mod moderation;
mod setup;
mod tickets;

use poise::serenity_prelude as serenity;

pub use moderation::{Snipes, end_expired_punishments, run_scheduled_nukes};
pub use tickets::{TicketState, run_ticket_timers};

use crate::{Data, Error};

/// Every command the bot registers. Add new features here.
pub fn commands() -> Vec<poise::Command<Data, Error>> {
    let mut commands = vec![general::ping(), setup::setup(), tickets::tickets()];
    commands.extend(moderation::commands());
    commands
}

pub async fn on_event(
    ctx: &serenity::Context,
    data: &Data,
    event: &serenity::FullEvent,
) -> Result<(), Error> {
    // A problem in one feature shouldn't keep the others from seeing the event.
    let moderation = moderation::on_event(ctx, data, event).await;
    let tickets = tickets::on_event(ctx, data, event).await;
    moderation.and(tickets)
}
