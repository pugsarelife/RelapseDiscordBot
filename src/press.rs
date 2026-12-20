//! A button press, menu choice or submitted form. Their IDs hold everything needed to
//! handle them, so they keep working after a restart.

use poise::serenity_prelude as serenity;
use serenity::{
    ActionRowComponent, ButtonStyle, ComponentInteraction, ComponentInteractionDataKind as Picked,
    CreateActionRow, CreateButton, CreateEmbed, CreateInteractionResponse as Response,
    CreateInteractionResponseMessage, CreateSelectMenu, CreateSelectMenuKind as Menu,
    CreateSelectMenuOption, EditInteractionResponse, ModalInteraction,
};

use crate::{Data, Error};

pub enum Source<'a> {
    Component(&'a ComponentInteraction),
    Modal(&'a ModalInteraction),
}

pub struct Press<'a> {
    pub ctx: &'a serenity::Context,
    pub data: &'a Data,
    pub source: Source<'a>,
}

pub type View = (CreateEmbed, Vec<CreateActionRow>);

impl<'a> Press<'a> {
    pub fn id(&self) -> &'a str {
        match &self.source {
            Source::Component(press) => &press.data.custom_id,
            Source::Modal(modal) => &modal.data.custom_id,
        }
    }

    pub fn is_modal(&self) -> bool {
        matches!(self.source, Source::Modal(_))
    }

    pub fn user(&self) -> &'a serenity::User {
        match &self.source {
            Source::Component(press) => &press.user,
            Source::Modal(modal) => &modal.user,
        }
    }

    /// `None` in direct messages.
    pub fn member(&self) -> Option<&'a serenity::Member> {
        match &self.source {
            Source::Component(press) => press.member.as_ref(),
            Source::Modal(modal) => modal.member.as_ref(),
        }
    }

    /// What was picked in a menu, as text. Users, roles and channels are given by ID.
    pub fn picked(&self) -> Vec<String> {
        let Source::Component(press) = &self.source else {
            return Vec::new();
        };
        match &press.data.kind {
            Picked::StringSelect { values } => values.clone(),
            Picked::UserSelect { values } => values.iter().map(ToString::to_string).collect(),
            Picked::RoleSelect { values } => values.iter().map(ToString::to_string).collect(),
            Picked::ChannelSelect { values } => values.iter().map(ToString::to_string).collect(),
            Picked::MentionableSelect { values } => {
                values.iter().map(|id| id.get().to_string()).collect()
            }
            _ => Vec::new(),
        }
    }

    /// What was typed into a form field.
    pub fn typed(&self, id: &str) -> Option<&'a str> {
        let Source::Modal(modal) = &self.source else {
            return None;
        };
        let mut inputs = modal.data.components.iter().flat_map(|row| &row.components);
        inputs.find_map(|input| match input {
            ActionRowComponent::InputText(text) if text.custom_id == id => text.value.as_deref(),
            _ => None,
        })
    }

    pub async fn respond(&self, response: Response) -> Result<(), Error> {
        match &self.source {
            Source::Component(press) => press.create_response(self.ctx, response).await?,
            Source::Modal(modal) => modal.create_response(self.ctx, response).await?,
        }
        Ok(())
    }

    /// Replaces the message the button is on.
    pub async fn update(&self, (embed, rows): View) -> Result<(), Error> {
        let message = CreateInteractionResponseMessage::new()
            .content("")
            .embed(embed)
            .components(rows);
        self.respond(Response::UpdateMessage(message)).await
    }

    /// Answers with a message only they can see.
    pub async fn say(&self, text: impl Into<String>) -> Result<(), Error> {
        let message = private().content(text);
        self.respond(Response::Message(message)).await
    }

    pub async fn show(&self, (embed, rows): View) -> Result<(), Error> {
        let message = private().embed(embed).components(rows);
        self.respond(Response::Message(message)).await
    }

    /// Promises an answer that only they can see, for work that takes a while.
    pub async fn defer(&self) -> Result<(), Error> {
        self.respond(Response::Defer(private())).await
    }

    /// Fills in the answer promised by `defer`.
    pub async fn finish(&self, text: impl Into<String>) -> Result<(), Error> {
        let edit = EditInteractionResponse::new().content(text);
        match &self.source {
            Source::Component(press) => press.edit_response(self.ctx, edit).await?,
            Source::Modal(modal) => modal.edit_response(self.ctx, edit).await?,
        };
        Ok(())
    }

    /// Changes the message again after `update`.
    pub async fn edit(&self, (embed, rows): View) -> Result<(), Error> {
        let edit = EditInteractionResponse::new().embed(embed).components(rows);
        match &self.source {
            Source::Component(press) => press.edit_response(self.ctx, edit).await?,
            Source::Modal(modal) => modal.edit_response(self.ctx, edit).await?,
        };
        Ok(())
    }

    /// Answers with a filled-in ticket message that only they can see.
    pub async fn show_message(&self, text: &str, embed: Option<CreateEmbed>) -> Result<(), Error> {
        let mut message = private().content(text);
        if let Some(embed) = embed {
            message = message.embed(embed);
        }
        self.respond(Response::Message(message)).await
    }

    /// Sends another message after the answer.
    pub async fn follow_up(&self, text: &str, rows: Vec<CreateActionRow>) -> Result<(), Error> {
        let message = serenity::CreateInteractionResponseFollowup::new()
            .content(text)
            .components(rows)
            .ephemeral(true);
        match &self.source {
            Source::Component(press) => press.create_followup(self.ctx, message).await?,
            Source::Modal(modal) => modal.create_followup(self.ctx, message).await?,
        };
        Ok(())
    }

    /// Tells them something went wrong, whether or not there was an answer already.
    pub async fn fail(&self, text: &str) -> Result<(), Error> {
        if self.say(text).await.is_ok() {
            return Ok(());
        }
        self.follow_up(text, Vec::new()).await
    }

    /// Opens a form with the given inputs.
    pub async fn ask(
        &self,
        id: String,
        title: &str,
        inputs: Vec<serenity::CreateInputText>,
    ) -> Result<(), Error> {
        let title: String = title.chars().take(45).collect();
        let rows = inputs.into_iter().map(CreateActionRow::InputText).collect();
        let modal = serenity::CreateModal::new(id, title).components(rows);
        self.respond(Response::Modal(modal)).await
    }
}

fn private() -> CreateInteractionResponseMessage {
    CreateInteractionResponseMessage::new()
        .ephemeral(true)
        .allowed_mentions(serenity::CreateAllowedMentions::new())
}

pub fn button(id: impl Into<String>, label: &str) -> CreateButton {
    CreateButton::new(id)
        .label(label)
        .style(ButtonStyle::Secondary)
}

pub fn menu(
    id: String,
    placeholder: &str,
    options: Vec<CreateSelectMenuOption>,
) -> CreateActionRow {
    let menu = CreateSelectMenu::new(id, Menu::String { options });
    CreateActionRow::SelectMenu(menu.placeholder(placeholder))
}

pub fn short(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let start: String = text.chars().take(max - 1).collect();
    format!("{start}…")
}
