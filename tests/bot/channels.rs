//! Purges, locks, channel tools, snipes and nukes.

use serde_json::{Value, json};

use crate::discord::*;
use crate::tickets::{opened, panel};
use crate::{says, set_up};

fn at(channel: u64) -> [(&'static str, Value); 1] {
    [("channel", json!(channel))]
}

#[tokio::test]
async fn purges_delete_only_what_was_asked() {
    let d = Discord::start("purge").await;
    set_up(&d).await;
    let purge = "purge messages";
    let place = d.add_channel("general");
    let old = d.say(MAYA, place, "old");
    d.backdate(&old, 15);
    let pinned = d.say(MAYA, place, "pinned");
    let link = [("message", d.link(&pinned))];
    says(&d, NOAH, place, "channel pin", &link, "Pinned.").await;
    let all = || ("amount", json!(100));
    says(&d, NOAH, place, purge, &[all()], "nothing to delete").await;

    let words = [
        "hello",
        "https://example.com",
        "discord.gg/abc",
        "Hello there",
    ];
    let sent = words.map(|words| d.say(MAYA, place, words));
    let other = d.say(TESS, place, "hello from tess");
    let is_gone = |message: &Value| d.now(message).is_none();
    let only = |kind: &str| [all(), ("type", json!(kind))];
    let one = "Deleted 1 message.";
    says(&d, NOAH, place, purge, &only("With server invites"), one).await;
    assert!(is_gone(&sent[2]));
    says(&d, NOAH, place, purge, &only("With links"), one).await;
    assert!(is_gone(&sent[1]));
    for kind in ["From bots", "With files or images", "With embeds"] {
        says(&d, NOAH, place, purge, &only(kind), "nothing to delete").await;
    }
    let hello = [all(), ("user", json!(MAYA)), ("contains", json!("HELLO"))];
    says(&d, NOAH, place, purge, &hello, "Deleted 2 messages.").await;
    assert!(is_gone(&sent[0]) && is_gone(&sent[3]) && !is_gone(&other));
    d.say(MAYA, place, "newer");
    d.say(MAYA, place, "newest");
    let after = [all(), ("after", d.link(&other))];
    says(&d, NOAH, HELP, purge, &after, "in another channel").await;
    says(&d, NOAH, place, purge, &after, "Deleted 2 messages.").await;
    says(&d, NOAH, place, purge, &[("amount", json!(1))], one).await;
    assert!(is_gone(&other) && !is_gone(&old) && !is_gone(&pinned));

    d.react(&pinned, "👍");
    let reactions = "purge reactions";
    says(&d, NOAH, place, reactions, &[all()], "on 1 message(s)").await;
    assert_eq!(d.now(&pinned).unwrap()["reactions"], json!([]));
    d.finish();
}

#[tokio::test]
async fn locks_and_lockdowns_open_again() {
    let d = Discord::start("locks").await;
    set_up(&d).await;
    let reason = [("reason", json!("Raid"))];
    says(&d, NOAH, HELP, "lock", &reason, "Locked <#5002>.").await;
    // Everyone sees that it's locked, and why.
    d.find(MAYA, HELP, "Reason: Raid").await;
    assert!(!d.can(MAYA, SEND, HELP) && d.can(MAYA, VIEW, HELP));
    says(&d, NOAH, LOG, "lock", &at(HELP), "already locked").await;
    says(&d, NOAH, LOG, "unlock", &at(HELP), "Unlocked <#5002>.").await;
    assert!(d.can(MAYA, SEND, HELP));
    says(&d, NOAH, HELP, "unlock", &[], "wasn't locked").await;

    // A lockdown skips ignored channels, and leaves earlier locks alone when it ends.
    let news = d.add_channel("news");
    says(&d, NOAH, news, "lock", &[], "Locked").await;
    says(&d, SAM, HELP, "lockdown end", &[], "isn't locked down").await;
    says(
        &d,
        OWNER,
        HELP,
        "lockdown ignore",
        &at(LOG),
        "will now skip",
    )
    .await;
    let reply = "Locked 3 channel(s). 0 failed.";
    says(&d, SAM, HELP, "lockdown start", &reason, reply).await;
    for (channel, open) in [(HELP, false), (TALK, false), (news, false), (LOG, true)] {
        assert_eq!(d.can(MAYA, SEND, channel), open, "{channel}");
    }
    says(&d, SAM, HELP, "lockdown end", &[], "Unlocked 3 channel(s).").await;
    assert!(d.can(MAYA, SEND, HELP) && !d.can(MAYA, SEND, news));
    says(
        &d,
        OWNER,
        HELP,
        "lockdown ignore",
        &at(LOG),
        "no longer skip",
    )
    .await;
    d.finish();
}

#[tokio::test]
async fn channels_can_be_hidden_and_slowed_down() {
    let d = Discord::start("hide").await;
    set_up(&d).await;
    says(&d, NOAH, HELP, "hide", &[], "hidden from @everyone").await;
    assert!(!d.can(MAYA, VIEW, HELP) && d.can(BOT, VIEW, HELP));
    says(&d, OWNER, HELP, "unhide", &[], "no longer hidden").await;
    assert!(d.can(MAYA, VIEW, HELP));
    for (kind, target, person) in [("member", MAYA, MAYA), ("role", SUPPORT, TESS)] {
        let options = [("channel", json!(HELP)), (kind, json!(target))];
        says(&d, NOAH, LOG, "hide", &options, "is now hidden from").await;
        assert!(!d.can(person, VIEW, HELP) && d.can(NOAH, VIEW, HELP));
        says(&d, NOAH, LOG, "unhide", &options, "no longer hidden").await;
        assert!(d.can(person, VIEW, HELP));
    }
    let both = [("member", json!(MAYA)), ("role", json!(SUPPORT))];
    says(&d, NOAH, HELP, "hide", &both, "not both").await;
    let bot = [("member", json!(BOT))];
    says(&d, NOAH, HELP, "hide", &bot, "I need to see the channel").await;

    for (delay, secs, shown) in [("10s", 10, "is 10 seconds."), ("off", 0, "is off.")] {
        let delay = [("delay", json!(delay))];
        says(&d, NOAH, HELP, "slowmode", &delay, shown).await;
        assert_eq!(d.channel(HELP)["rate_limit_per_user"], secs);
    }
    let long = [("delay", json!("7h"))];
    says(&d, NOAH, HELP, "slowmode", &long, "up to 6 hours").await;
    d.finish();
}

#[tokio::test]
async fn deleted_things_can_be_sniped() {
    let d = Discord::start("snipe").await;
    set_up(&d).await;
    let kinds = ["Deleted message", "Edited message", "Removed reaction"];
    for kind in kinds {
        let kind = [("type", json!(kind))];
        says(&d, NOAH, HELP, "snipe", &kind, "nothing to show").await;
    }
    let message = d.say(MAYA, HELP, "first words");
    d.rewrite(&message, "second words");
    d.react(&message, "👍");
    d.unreact(TESS, &message, "👍");
    d.erase(&message);
    for (kind, words, who) in [
        (kinds[0], "second words", "<@3004>"),
        (kinds[1], "first words", "<@3004>"),
        (kinds[2], "👍 on https://", "<@3003>"),
    ] {
        let options = [("type", json!(kind))];
        let mut answer = String::new();
        // The bot may still be reading about it.
        for _ in 0..100 {
            answer = text(&d.run(NOAH, HELP, "snipe", &options).await);
            if answer.contains(words) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(answer.contains(words) && answer.contains(who), "{answer}");
    }
    d.finish();
}

#[tokio::test]
async fn channel_tools_change_the_channel() {
    let d = Discord::start("tools").await;
    set_up(&d).await;
    let topic = |words: &str| [("text", json!(words))];
    let command = "channel topic";
    says(
        &d,
        NOAH,
        HELP,
        command,
        &topic("Ask here"),
        "Topic changed.",
    )
    .await;
    assert_eq!(d.channel(HELP)["topic"], "Ask here");
    says(&d, NOAH, HELP, "channel info", &[], "Ask here").await;
    says(&d, NOAH, HELP, command, &[], "Topic changed.").await;
    says(&d, NOAH, HELP, command, &topic("x"), "two name or topic").await;

    for (command, permission) in [("channel files", ATTACH), ("channel talk", SEND)] {
        says(&d, NOAH, HELP, command, &[], "can't do this anymore").await;
        assert!(!d.can(MAYA, permission, HELP) && d.can(MAYA, VIEW, HELP));
        says(&d, NOAH, HELP, command, &[], "no longer blocked").await;
        assert!(d.can(MAYA, permission, HELP));
    }

    let place = d.add_channel("general");
    says(&d, NOAH, HELP, "channel talk", &[], "can't do this").await;
    let copy = [("from", json!(HELP)), ("to", json!(place))];
    let sure = says(&d, OWNER, HELP, "channel copyperms", &copy, "Replace every").await;
    d.click(OWNER, &sure, "Replace permissions").await;
    d.find(OWNER, HELP, "Permissions copied.").await;
    assert!(!d.can(MAYA, SEND, place));

    let empty = d.add_channel("empty");
    for command in ["channel firstmessage", "channel pin"] {
        says(&d, NOAH, empty, command, &[], "There are no messages").await;
    }
    let first = d.say(OWNER, empty, "first");
    let last = d.say(OWNER, empty, "last");
    let link = d.link(&first);
    let link = link.as_str().unwrap();
    says(&d, MAYA, empty, "channel firstmessage", &[], link).await;
    says(&d, NOAH, empty, "channel pin", &[], "Pinned.").await;
    assert_eq!(d.now(&last).unwrap()["pinned"], true);
    let message = [("message", d.link(&last))];
    says(&d, NOAH, HELP, "channel unpin", &message, "Unpinned.").await;
    assert_eq!(d.now(&last).unwrap()["pinned"], false);
    d.finish();
}

#[tokio::test]
async fn polls_are_posted() {
    let d = Discord::start("polls").await;
    set_up(&d).await;
    let poll = |answers: &str, length: &str| {
        [
            ("question", json!("Which day?")),
            ("answers", json!(answers)),
            ("for", json!(length)),
            ("multiple", json!(true)),
        ]
    };
    let command = "channel poll";
    says(
        &d,
        NOAH,
        HELP,
        command,
        &poll("Monday", "1d"),
        "2 to 10 answers",
    )
    .await;
    let long = "1 hour to 32 days";
    says(&d, NOAH, HELP, command, &poll("Mon | Tue", "40d"), long).await;
    says(
        &d,
        NOAH,
        HELP,
        command,
        &poll("Mon | Tue |", "90m"),
        "Poll started.",
    )
    .await;
    let posted = d.latest(HELP, |message| message["poll"].is_object());
    assert_eq!(posted["poll"]["duration"], 2);
    assert_eq!(posted["poll"]["allow_multiselect"], true);
    assert_eq!(posted["poll"]["answers"].as_array().unwrap().len(), 2);

    let question = [("question", json!("Pizza?"))];
    says(&d, NOAH, HELP, "channel quickpoll", &question, "Posted.").await;
    let posted = d.find(MAYA, HELP, "Pizza?").await;
    assert_eq!(posted["reactions"][0]["emoji"]["name"], "👍");
    assert_eq!(posted["reactions"].as_array().unwrap().len(), 2);
    d.finish();
}

#[tokio::test]
async fn age_restriction_turns_itself_off() {
    let d = Discord::start("nsfw").await;
    set_up(&d).await;
    says(&d, OWNER, HELP, "channel nsfw", &[], "for 30 seconds").await;
    assert_eq!(d.channel(HELP)["nsfw"], true);
    says(
        &d,
        OWNER,
        HELP,
        "channel nsfw",
        &[],
        "already age-restricted",
    )
    .await;
    d.wait("it's off again", |d| d.channel(HELP)["nsfw"] == false)
        .await;
    d.finish();
}

#[tokio::test]
async fn threads_can_be_managed() {
    let d = Discord::start("manage-threads").await;
    set_up(&d).await;
    let thread = d.add_thread(TESS, HELP, "Ideas");
    let maya = [("member", json!(MAYA))];
    let add = "channel thread add";
    says(&d, NOAH, HELP, add, &maya, "Use this in a thread").await;
    says(&d, NOAH, thread, add, &maya, "Added").await;
    assert!(d.is_in_thread(MAYA, thread));
    let there = [("member", json!(MAYA)), ("thread", json!(thread))];
    says(&d, NOAH, HELP, "channel thread remove", &there, "Removed").await;
    assert!(!d.is_in_thread(MAYA, thread));
    let name = [("name", json!("Plans"))];
    says(&d, NOAH, thread, "channel thread rename", &name, "Renamed").await;
    assert_eq!(d.channel(thread)["name"], "Plans");

    let state = |d: &Discord, key: &str| d.channel(thread)["thread_metadata"][key].clone();
    let (watch, watchlist) = ("channel thread watch", "channel thread watchlist");
    says(&d, NOAH, HELP, watchlist, &[], "No threads").await;
    says(&d, NOAH, thread, watch, &[], "will be reopened").await;
    says(&d, NOAH, HELP, watchlist, &[], &format!("<#{thread}>")).await;
    d.archive(thread);
    d.wait("it's open again", |d| state(d, "archived") == false)
        .await;

    // One that staff locked stays closed.
    says(&d, NOAH, thread, "channel thread lock", &[], "is locked").await;
    assert_eq!(state(&d, "locked"), true);
    d.archive(thread);
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(state(&d, "archived"), true);
    says(
        &d,
        NOAH,
        thread,
        "channel thread unlock",
        &[],
        "is unlocked",
    )
    .await;
    assert!(state(&d, "locked") == false && state(&d, "archived") == false);
    says(&d, NOAH, thread, watch, &[], "no longer kept open").await;
    d.finish();
}

#[tokio::test]
async fn nuked_channels_come_back_empty() {
    let d = Discord::start("nuke").await;
    set_up(&d).await;
    let posted = panel(&d, "Buttons", &[("Other", &[])]).await;
    let ticket = opened(&d.click(MAYA, &posted, "Other").await);
    says(&d, OWNER, ticket, "nuke now", &[], "Tickets can't be nuked").await;
    says(&d, OWNER, LOG, "nuke now", &[], "can't be nuked").await;
    says(&d, NOAH, HELP, "channel talk", &[], "can't do this").await;

    let sure = d.run(OWNER, HELP, "nuke now", &[]).await;
    d.click(OWNER, &sure, "Cancel").await;
    d.find(OWNER, HELP, "Cancelled.").await;
    let sure = d.run(OWNER, HELP, "nuke now", &[]).await;
    d.click(OWNER, &sure, "Delete everything").await;
    d.gone(HELP).await;
    d.find(SAM, LOG, "Channel nuked").await;
    let new = d.find_channel("help").unwrap();
    assert!(!d.can(MAYA, SEND, new), "permissions are kept");

    // The ticket panel moves along and still works.
    let posted = d.find(MAYA, new, "Open a ticket").await;
    let again = d.click(MAYA, &posted, "Other").await;
    assert_eq!(text(&again), "You already have an open ticket.");
    d.finish();
}

#[tokio::test]
async fn nukes_can_be_scheduled() {
    let mut d = Discord::start("nuke-schedule").await;
    set_up(&d).await;
    let place = d.add_channel("bot-spam");
    let pins = d.add_channel("pins");
    says(&d, OWNER, HELP, "nuke list", &[], "No channels").await;
    says(
        &d,
        OWNER,
        HELP,
        "nuke cancel",
        &at(place),
        "isn't scheduled",
    )
    .await;
    let plan = |channel: u64, every: &str| {
        [
            ("channel", json!(channel)),
            ("every", json!(every)),
            ("message", json!("All clean!")),
            ("archive", json!(pins)),
        ]
    };
    let schedule = "nuke schedule";
    let short = "shortest interval";
    says(&d, OWNER, HELP, schedule, &plan(place, "30m"), short).await;
    says(
        &d,
        OWNER,
        HELP,
        schedule,
        &plan(LOG, "1d"),
        "can't be nuked",
    )
    .await;
    let same = "a different channel";
    says(&d, OWNER, HELP, schedule, &plan(pins, "1d"), same).await;
    let sure = d.run(OWNER, HELP, schedule, &plan(place, "1d")).await;
    d.click(OWNER, &sure, "Schedule it").await;
    d.find(OWNER, HELP, "will be cleared").await;
    says(&d, OWNER, HELP, "nuke list", &[], "every 1 day").await;
    says(&d, OWNER, HELP, "nuke preview", &at(place), "All clean!").await;

    d.say(MAYA, place, "spam");
    for words in ["rule one", "rule two"] {
        let message = [("message", d.link(&d.say(MAYA, place, words)))];
        says(&d, NOAH, place, "channel pin", &message, "Pinned.").await;
    }
    d.sql("UPDATE scheduled_nukes SET next_at = 1").await;
    d.restart_bot().await;
    d.gone(place).await;
    d.find(SAM, LOG, "Channel nuked on schedule").await;
    let new = d.find_channel("bot-spam").unwrap();
    d.find(MAYA, new, "All clean!").await;
    assert_eq!(d.count(new), 1);
    let one = d.find(MAYA, pins, "rule one").await;
    let two = d.find(MAYA, pins, "rule two").await;
    assert!(id(&one) < id(&two), "pins stay in order");

    // It goes on with the new channel.
    let mention = format!("<#{new}>");
    says(&d, OWNER, HELP, "nuke list", &[], &mention).await;
    says(
        &d,
        OWNER,
        HELP,
        "nuke cancel",
        &at(new),
        "no longer be cleared",
    )
    .await;
    says(&d, OWNER, HELP, "nuke list", &[], "No channels").await;
    d.finish();
}
