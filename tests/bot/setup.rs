//! `/setup`

use serde_json::json;

use crate::discord::*;
use crate::{says, set_up};

#[tokio::test]
async fn the_panel_saves_what_is_chosen() {
    let mut d = Discord::start("setup").await;
    let panel = set_up(&d).await;
    let shows = |words: &'static str| {
        let panel = &panel;
        move |d: &Discord| text(&d.now(panel).unwrap()).contains(words)
    };
    d.find(SAM, LOG, "Staff actions will be posted here.").await;
    assert!(d.find_channel("jail").is_some());

    let role = "Lockdown role (empty for @everyone)";
    d.pick(OWNER, &panel, role, &[HELPERS]).await;
    d.wait("the lockdown role", shows("Lockdown role\n<@&4002>"))
        .await;
    d.pick(OWNER, &panel, role, &[0; 0]).await;
    d.wait("no lockdown role", shows("Lockdown role\n@everyone"))
        .await;
    // Everyone must never become staff.
    d.pick(OWNER, &panel, "Moderator roles", &[SERVER]).await;
    d.wait("no moderators", shows("purge, lock\nNot set")).await;
    d.pick(OWNER, &panel, "Mod log channel", &[0; 0]).await;
    d.wait("no mod log", shows("Mod log\nNot set")).await;
    d.click(OWNER, &panel, "Repair jail and mutes").await;

    // Two choices right after each other are both saved.
    tokio::join!(
        d.pick(OWNER, &panel, "Moderator roles", &[HELPERS]),
        d.pick(OWNER, &panel, "Mod log channel", &[HELP]),
    );
    d.wait("the moderators", shows("<@&4002>")).await;
    d.wait("the mod log", shows("Mod log\n<#5002>")).await;

    d.restart_bot().await;
    let panel = d.run(OWNER, HELP, "setup server", &[]).await;
    let now = text(&panel);
    assert!(
        now.contains("Mod log\n<#5002>") && now.contains("<@&4001>"),
        "{now}"
    );
    d.finish();
}

#[tokio::test]
async fn punishment_messages_can_be_changed() {
    let d = Discord::start("messages").await;
    set_up(&d).await;
    let warn = [("punishment", json!("Warn"))];
    let note = [("punishment", json!("Note"))];
    says(&d, OWNER, HELP, "setup messages", &note, "never sent").await;
    says(&d, OWNER, HELP, "setup preview", &warn, "Nothing is sent").await;

    let form = d.run(OWNER, HELP, "setup messages", &warn).await;
    let answers = [
        ("Direct message", "Careful, {reason}"),
        ("Message in the channel", "{user} was warned by {moderator}"),
    ];
    d.submit(OWNER, &form, &answers).await;
    d.find(OWNER, HELP, "Messages for warn saved.").await;
    let shown = d.run(OWNER, HELP, "setup preview", &warn).await;
    assert!(text(&shown).contains("Careful, Example reason"), "{shown}");

    let spam = [("member", json!(MAYA)), ("reason", json!("Spam"))];
    says(&d, NOAH, HELP, "warn", &spam, "Warned <@3004>.").await;
    d.find_dm(MAYA, "Careful, Spam").await;
    let public = d.find(MAYA, HELP, "<@3004> was warned by <@3005>").await;
    assert_eq!(public["mentions"].as_array().unwrap().len(), 1);
    d.finish();
}
