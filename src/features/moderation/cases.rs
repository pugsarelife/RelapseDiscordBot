use poise::serenity_prelude as serenity;

use crate::confirm::confirm;
use crate::db::Case;
use crate::modlog::{self, BLUE};
use crate::notice::notice;
use crate::ranks::{Rank, admin, author_standing, moderator, senior};
use crate::settings::MOD_LOG;
use crate::{Context, Error, duration};

const HISTORY_LIMIT: i64 = 10;
/// Discord's upload limit for bots in a server without boosts.
const MAX_PROOF_BYTES: u32 = 10 * 1024 * 1024;

async fn find(ctx: Context<'_>, id: i64) -> Result<Case, Error> {
    let case = ctx.data().db.case(id).await?;
    case.ok_or_else(|| notice(format!("There's no case {id}.")))
}

/// Checks that the author made this case, or is senior enough to change it anyway.
async fn check_may_edit(ctx: Context<'_>, case: &Case) -> Result<(), Error> {
    if case.moderator() != ctx.author().id && author_standing(ctx).await?.rank < Rank::Senior {
        return Err(notice("You can only change your own cases."));
    }
    Ok(())
}

/// Cuts text to a number of characters, so long reasons fit in one embed.
fn shorten(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    text.chars().take(max - 1).chain(['…']).collect()
}

fn list(cases: &[Case], with_member: bool) -> String {
    let lines: Vec<_> = cases
        .iter()
        .map(|case| {
            let member = match with_member {
                true => format!(" <@{}>", case.user()),
                false => String::new(),
            };
            format!(
                "**{} | {}**{member} <t:{}:R> by <@{}>\n{}",
                case.id,
                case.action,
                case.created_at,
                case.moderator(),
                shorten(&case.reason, 200),
            )
        })
        .collect();
    lines.join("\n\n")
}

/// Show a user's past cases and notes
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
    let mut embed = serenity::CreateEmbed::new()
        .title(format!("Cases for {}", user.name))
        .color(BLUE)
        .description(list(&cases, false));
    if total > HISTORY_LIMIT {
        embed = embed.footer(serenity::CreateEmbedFooter::new(format!(
            "Showing the latest {HISTORY_LIMIT} of {total}"
        )));
    }
    ctx.send(poise::CreateReply::default().embed(embed)).await?;
    Ok(())
}

/// List everyone who is jailed, muted, timed out, or temporarily or hard banned
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
pub async fn punished(ctx: Context<'_>) -> Result<(), Error> {
    let active = ctx.data().db.all_active().await?;
    let lines: Vec<_> = active
        .iter()
        .filter(|p| p.kind != "cell")
        .map(|punishment| {
            let kind = punishment.kind.replace('_', " ");
            let until = match punishment.ends_at {
                Some(at) => format!("ends <t:{at}:R>"),
                None => "until lifted".to_owned(),
            };
            format!("<@{}> **{kind}**, {until}", punishment.user())
        })
        .collect();
    if lines.is_empty() {
        ctx.say("Nobody is being punished right now.").await?;
        return Ok(());
    }
    const SHOWN: usize = 50;
    let mut text = lines[..lines.len().min(SHOWN)].join("\n");
    if lines.len() > SHOWN {
        text.push_str(&format!("\n-# And {} more.", lines.len() - SHOWN));
    }
    let embed = serenity::CreateEmbed::new()
        .title("Active punishments")
        .color(BLUE)
        .description(text);
    ctx.send(poise::CreateReply::default().embed(embed)).await?;
    Ok(())
}

/// View and manage cases
#[poise::command(
    slash_command,
    guild_only,
    subcommands("view", "edit", "proof", "delete", "clear", "bans"),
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
    if let Some(proof) = &case.proof {
        embed = embed.field("Proof", proof, true);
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
    check_may_edit(ctx, &case).await?;
    ctx.data().db.set_case_reason(id, &reason).await?;
    let embed = modlog::entry(ctx.author().id, &format!("Case {id} edited"), BLUE)
        .field("Old reason", &case.reason, false)
        .field("New reason", reason, false);
    modlog::post_and_reply(ctx, embed, format!("Updated case {id}.")).await
}

/// Attach a screenshot or file to a case
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
async fn proof(
    ctx: Context<'_>,
    #[description = "Case number"] id: i64,
    #[description = "Screenshot or file (10 MB at most)"] file: serenity::Attachment,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let case = find(ctx, id).await?;
    check_may_edit(ctx, &case).await?;
    if file.size > MAX_PROOF_BYTES {
        return Err(notice("That file is over 10 MB."));
    }
    let db = &ctx.data().db;
    let log = db.settings().await?.channel(MOD_LOG).ok_or_else(|| {
        notice("Proof is kept in the mod log, which isn't set. Choose one in `/setup server`.")
    })?;
    // Links to uploads in commands expire, so the file is posted again in the log.
    let copy = serenity::CreateAttachment::bytes(file.download().await?, file.filename);
    let embed = modlog::entry(ctx.author().id, &format!("Proof for case {id}"), BLUE).field(
        "Member",
        format!("<@{}>", case.user()),
        true,
    );
    let message = serenity::CreateMessage::new().embed(embed).add_file(copy);
    let message = log.send_message(ctx, message).await?;
    let link = message.id.link(log, Some(ctx.data().guild_id));
    db.set_case_proof(id, &link).await?;
    ctx.say(format!("Saved proof for case {id}: {link}"))
        .await?;
    Ok(())
}

/// Delete a case, such as a warning given by mistake
#[poise::command(slash_command, guild_only, ephemeral, check = "senior")]
async fn delete(ctx: Context<'_>, #[description = "Case number"] id: i64) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let case = find(ctx, id).await?;
    check_not_own(ctx, case.user()).await?;
    ctx.data().db.delete_case(id).await?;
    let embed = modlog::entry(ctx.author().id, &format!("Case {id} deleted"), BLUE)
        .field("Member", format!("<@{}>", case.user()), true)
        .field("Action", &case.action, true)
        .field("Reason", &case.reason, false);
    modlog::post_and_reply(ctx, embed, format!("Deleted case {id}.")).await
}

async fn check_not_own(ctx: Context<'_>, user: serenity::UserId) -> Result<(), Error> {
    if user == ctx.author().id && author_standing(ctx).await?.rank != Rank::Owner {
        return Err(notice("You can't delete cases about yourself."));
    }
    Ok(())
}

/// Delete every case and note about a user
#[poise::command(slash_command, guild_only, ephemeral, check = "admin")]
async fn clear(
    ctx: Context<'_>,
    #[description = "Whose cases to delete"] user: serenity::User,
) -> Result<(), Error> {
    check_not_own(ctx, user.id).await?;
    let db = &ctx.data().db;
    let (_, total) = db.history(user.id, 1).await?;
    if total == 0 {
        return Err(notice("That user has no cases."));
    }
    let question = format!(
        "Permanently delete all {total} case(s) about <@{}>? Punishments still in force stay in force.",
        user.id
    );
    if !confirm(ctx, &question, "Delete them").await? {
        return Ok(());
    }
    let count = db.delete_cases(user.id).await?;
    let embed = modlog::entry(ctx.author().id, "Cases cleared", BLUE)
        .field("Member", format!("<@{}>\n{}", user.id, user.name), true)
        .field("Deleted", count.to_string(), true);
    modlog::post_and_reply(ctx, embed, format!("Deleted {count} case(s).")).await
}

/// Show the most recent bans
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
async fn bans(ctx: Context<'_>) -> Result<(), Error> {
    let cases = ctx.data().db.recent_bans(HISTORY_LIMIT).await?;
    if cases.is_empty() {
        ctx.say("There are no bans on record.").await?;
        return Ok(());
    }
    let embed = serenity::CreateEmbed::new()
        .title("Recent bans")
        .color(BLUE)
        .description(list(&cases, true));
    ctx.send(poise::CreateReply::default().embed(embed)).await?;
    Ok(())
}
