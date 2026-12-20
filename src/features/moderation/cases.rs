use poise::serenity_prelude as serenity;

use crate::db::Case;
use crate::modlog::{self, BLUE};
use crate::notice::notice;
use crate::ranks::{Rank, author_standing, moderator, senior};
use crate::{Context, Error, duration};

const HISTORY_LIMIT: i64 = 10;

async fn find(ctx: Context<'_>, id: i64) -> Result<Case, Error> {
    let case = ctx.data().db.case(id).await?;
    case.ok_or_else(|| notice(format!("There's no case {id}.")))
}

/// Cuts text to a number of characters, so long reasons fit in one embed.
fn shorten(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    text.chars().take(max - 1).chain(['…']).collect()
}

/// Show a user's past cases
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
pub async fn history(
    ctx: Context<'_>,
    #[description = "Whose cases to show"] user: serenity::User,
) -> Result<(), Error> {
    let (cases, total) = ctx.data().db.history(user.id, HISTORY_LIMIT).await?;
    if cases.is_empty() {
        ctx.say(format!("<@{}> has no cases.", user.id)).await?;
        return Ok(());
    }
    let lines: Vec<_> = cases
        .iter()
        .map(|case| {
            format!(
                "**{} | {}** <t:{}:R> by <@{}>\n{}",
                case.id,
                case.action,
                case.created_at,
                case.moderator(),
                shorten(&case.reason, 200),
            )
        })
        .collect();
    let mut embed = serenity::CreateEmbed::new()
        .title(format!("Cases for {}", user.name))
        .color(BLUE)
        .description(lines.join("\n\n"));
    if total > HISTORY_LIMIT {
        embed = embed.footer(serenity::CreateEmbedFooter::new(format!(
            "Showing the latest {HISTORY_LIMIT} of {total}"
        )));
    }
    ctx.send(poise::CreateReply::default().embed(embed)).await?;
    Ok(())
}

/// View, edit or delete a case
#[poise::command(
    slash_command,
    guild_only,
    subcommands("view", "edit", "delete"),
    subcommand_required
)]
pub async fn case(_: Context<'_>) -> Result<(), Error> {
    Ok(())
}

/// Show one case in full
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
async fn view(ctx: Context<'_>, #[description = "Case number"] id: i64) -> Result<(), Error> {
    let case = find(ctx, id).await?;
    let mut embed = serenity::CreateEmbed::new()
        .title(format!("{} | Case {id}", case.action))
        .color(BLUE)
        .field("Member", format!("<@{}>", case.user()), true)
        .field("Staff", format!("<@{}>", case.moderator()), true)
        .field("When", format!("<t:{}:f>", case.created_at), true)
        .field("Reason", &case.reason, false);
    if let Some(secs) = case.duration_secs {
        embed = embed.field("Duration", duration::format(secs as u64), true);
    }
    ctx.send(poise::CreateReply::default().embed(embed)).await?;
    Ok(())
}

/// Change a case's reason
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
async fn edit(
    ctx: Context<'_>,
    #[description = "Case number"] id: i64,
    #[description = "New reason"]
    #[max_length = 400]
    reason: String,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let case = find(ctx, id).await?;
    if case.moderator() != ctx.author().id && author_standing(ctx).await?.rank < Rank::Senior {
        return Err(notice("You can only edit your own cases."));
    }
    ctx.data().db.set_case_reason(id, &reason).await?;
    let embed = modlog::entry(ctx, &format!("Case {id} edited"), BLUE)
        .field("Old reason", &case.reason, false)
        .field("New reason", reason, false);
    modlog::post_and_reply(ctx, embed, format!("Updated case {id}.")).await
}

/// Delete a case, such as a warning given by mistake
#[poise::command(slash_command, guild_only, ephemeral, check = "senior")]
async fn delete(ctx: Context<'_>, #[description = "Case number"] id: i64) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let case = find(ctx, id).await?;
    if case.user() == ctx.author().id && author_standing(ctx).await?.rank != Rank::Owner {
        return Err(notice("You can't delete a case about yourself."));
    }
    ctx.data().db.delete_case(id).await?;
    let embed = modlog::entry(ctx, &format!("Case {id} deleted"), BLUE)
        .field("Member", format!("<@{}>", case.user()), true)
        .field("Action", &case.action, true)
        .field("Reason", &case.reason, false);
    modlog::post_and_reply(ctx, embed, format!("Deleted case {id}.")).await
}
