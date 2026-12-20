use std::time::Duration;

use poise::serenity_prelude as serenity;

use crate::{Context, Error};

/// Asks the author to confirm something that can't be undone. Returns false if they
/// cancel or don't answer within a minute.
pub async fn confirm(ctx: Context<'_>, question: &str, yes: &str) -> Result<bool, Error> {
    let buttons = vec![
        serenity::CreateButton::new("yes")
            .label(yes)
            .style(serenity::ButtonStyle::Danger),
        serenity::CreateButton::new("no")
            .label("Cancel")
            .style(serenity::ButtonStyle::Secondary),
    ];
    let reply = ctx
        .send(
            poise::CreateReply::default()
                .content(question)
                .ephemeral(true)
                .components(vec![serenity::CreateActionRow::Buttons(buttons)]),
        )
        .await?;
    let message = reply.message().await?.id;
    let press = serenity::ComponentInteractionCollector::new(ctx)
        .message_id(message)
        .author_id(ctx.author().id)
        .timeout(Duration::from_secs(60))
        .await;
    if let Some(press) = &press {
        press.defer(ctx).await?;
    }
    let confirmed = press.is_some_and(|press| press.data.custom_id == "yes");
    let text = if confirmed {
        "Confirmed."
    } else {
        "Cancelled."
    };
    let closed = poise::CreateReply::default()
        .content(text)
        .components(vec![]);
    reply.edit(ctx, closed).await?;
    Ok(confirmed)
}
