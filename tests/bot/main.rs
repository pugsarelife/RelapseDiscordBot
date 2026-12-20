//! Runs the real bot on a fake Discord and uses every command the way people do.

mod channels;
mod discord;
mod moderation;
mod security;
mod setup;
mod ticket_staff;
mod tickets;

use discord::*;
use serde_json::{Value, json};

/// Chooses the mod log and staff, and sets up jail and mutes. Noah is a moderator, and Sam
/// and Tess are senior staff.
async fn set_up(d: &Discord) -> Value {
    let panel = d.run(OWNER, HELP, "setup server", &[]).await;
    for (menu, pick) in [
        ("Mod log channel", LOG),
        ("Moderator roles", HELPERS),
        ("Senior staff roles", SUPPORT),
    ] {
        d.pick(OWNER, &panel, menu, &[pick]).await;
        d.wait(menu, |d| {
            text(&d.now(&panel).unwrap()).contains(&pick.to_string())
        })
        .await;
    }
    d.click(OWNER, &panel, "Set up jail and mutes").await;
    d.find(OWNER, HELP, "Jail and mutes are ready.").await;
    d.wait("the button changes", |d| {
        let now = d.now(&panel).unwrap();
        buttons(&now).contains(&"Repair jail and mutes".to_owned())
    })
    .await;
    panel
}

/// Runs a command and checks that its answer has these words.
async fn says(
    d: &Discord,
    person: u64,
    channel: u64,
    command: &str,
    options: &[(&str, Value)],
    words: &str,
) -> Value {
    let answer = d.run(person, channel, command, options).await;
    let found = text(&answer);
    assert!(
        found.contains(words),
        "/{command}: {found:?}, not {words:?}"
    );
    answer
}

#[tokio::test]
async fn every_command_is_tested() {
    let d = Discord::start("commands").await;
    says(&d, MAYA, HELP, "ping", &[], "Pong!").await;

    let tests = [
        include_str!("main.rs"),
        include_str!("channels.rs"),
        include_str!("moderation.rs"),
        include_str!("security.rs"),
        include_str!("setup.rs"),
        include_str!("ticket_staff.rs"),
        include_str!("tickets.rs"),
    ]
    .concat();
    let mut missing = d.commands();
    assert!(missing.len() > 50);
    missing.retain(|command| !tests.contains(&format!("\"{command}\"")));
    assert!(missing.is_empty(), "no test runs these: {missing:?}");
    d.finish();
}

#[tokio::test]
async fn members_cant_use_staff_commands() {
    let d = Discord::start("members").await;
    set_up(&d).await;
    let maya = || ("member", json!(MAYA));
    for (person, command, options, words) in [
        (
            MAYA,
            "warn",
            vec![maya(), ("reason", json!("x"))],
            "Only staff",
        ),
        (
            MAYA,
            "purge messages",
            vec![("amount", json!(1))],
            "Only staff",
        ),
        (MAYA, "lock", vec![], "Only staff"),
        (MAYA, "snipe", vec![], "Only staff"),
        (MAYA, "tickets stats", vec![], "Only ticket staff"),
        (MAYA, "setup server", vec![], "Only administrators"),
        (NOAH, "kick", vec![maya()], "Only senior staff"),
        (NOAH, "lockdown start", vec![], "Only senior staff"),
        (SAM, "nuke now", vec![], "Only administrators"),
        (SAM, "unbanall", vec![], "Only administrators"),
        (SAM, "setup server", vec![], "Only administrators"),
    ] {
        says(&d, person, HELP, command, &options, words).await;
    }
    assert!(d.member(MAYA).is_some());
    d.finish();
}
