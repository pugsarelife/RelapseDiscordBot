use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use poise::serenity_prelude as serenity;
use serenity::ChannelId;

use crate::features::security;
use crate::modlog::BLUE;
use crate::notice::notice;
use crate::ranks::moderator;
use crate::{Context, Data, Error, duration};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, poise::ChoiceParameter)]
pub enum SnipeType {
    #[name = "Deleted message"]
    Deleted,
    #[name = "Edited message"]
    Edited,
    #[name = "Removed reaction"]
    Reaction,
}

#[derive(Clone)]
struct Snipe {
    author: serenity::UserId,
    text: String,
    at: i64,
}

/// The last thing deleted, edited or removed in each channel. Kept in memory only,
/// so deleted messages are never written to disk.
#[derive(Default)]
pub struct Snipes(Mutex<HashMap<(ChannelId, SnipeType), Snipe>>);

impl Snipes {
    fn save(&self, channel: ChannelId, kind: SnipeType, author: serenity::UserId, text: String) {
        let snipe = Snipe {
            author,
            text,
            at: duration::now(),
        };
        let mut snipes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        snipes.insert((channel, kind), snipe);
    }

    fn get(&self, channel: ChannelId, kind: SnipeType) -> Option<Snipe> {
        let snipes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        snipes.get(&(channel, kind)).cloned()
    }
}

/// The message's text, plus links to anything attached to it.
fn contents(message: &serenity::Message) -> String {
    let files = message.attachments.iter().map(|file| file.url.clone());
    let parts: Vec<_> = std::iter::once(message.content.clone())
        .chain(files)
        .filter(|part| !part.is_empty())
        .collect();
    parts.join("\n")
}

pub async fn on_delete(
    ctx: &serenity::Context,
    data: &Data,
    channel: ChannelId,
    id: serenity::MessageId,
) -> Result<(), Error> {
    let message = ctx.cache.message(channel, id).map(|m| m.clone());
    if let Some(message) = message
        && !message.author.bot
        && !security::hides(data, &message).await?
    {
        let text = contents(&message);
        data.snipes
            .save(channel, SnipeType::Deleted, message.author.id, text);
    }
    Ok(())
}

pub async fn on_edit(
    data: &Data,
    old: &serenity::Message,
    new: &serenity::MessageUpdateEvent,
) -> Result<(), Error> {
    // Discord also sends this when it adds a link preview, which isn't an edit.
    let edited = new
        .content
        .as_ref()
        .is_some_and(|text| *text != old.content);
    if edited && !old.author.bot && !security::hides(data, old).await? {
        data.snipes.save(
            old.channel_id,
            SnipeType::Edited,
            old.author.id,
            contents(old),
        );
    }
    Ok(())
}

pub fn on_reaction_remove(data: &Data, reaction: &serenity::Reaction) {
    if let Some(user) = reaction.user_id {
        let link = reaction
            .message_id
            .link(reaction.channel_id, reaction.guild_id);
        let text = format!("{} on {link}", reaction.emoji);
        data.snipes
            .save(reaction.channel_id, SnipeType::Reaction, user, text);
    }
}

/// Show the last deleted message, edited message or removed reaction here
#[poise::command(slash_command, guild_only, ephemeral, check = "moderator")]
pub async fn snipe(
    ctx: Context<'_>,
    #[description = "What to show (the last deleted message by default)"]
    #[rename = "type"]
    kind: Option<SnipeType>,
) -> Result<(), Error> {
    if !security::can_snipe(ctx.data()).await? {
        return Err(notice(
            "An administrator turned this off in `/filter config`.",
        ));
    }
    let kind = kind.unwrap_or(SnipeType::Deleted);
    let snipe = ctx
        .data()
        .snipes
        .get(ctx.channel_id(), kind)
        .ok_or_else(|| notice("There's nothing to show here since I last started."))?;
    let text: String = snipe.text.chars().take(4000).collect();
    let embed = serenity::CreateEmbed::new()
        .title(poise::ChoiceParameter::name(&kind))
        .color(BLUE)
        .description(text)
        .field("From", format!("<@{}>", snipe.author), true)
        .field("When", format!("<t:{}:R>", snipe.at), true);
    ctx.send(poise::CreateReply::default().embed(embed)).await?;
    Ok(())
}
