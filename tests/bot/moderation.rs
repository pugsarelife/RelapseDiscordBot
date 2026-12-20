//! Punishments and cases.

use serde_json::{Value, json};

use crate::discord::*;
use crate::{says, set_up};

fn on(person: u64) -> [(&'static str, Value); 1] {
    [("member", json!(person))]
}

fn user(person: u64) -> [(&'static str, Value); 1] {
    [("user", json!(person))]
}

#[tokio::test]
async fn cases_are_kept_and_can_be_changed() {
    let d = Discord::start("cases").await;
    set_up(&d).await;
    let warn = |who: u64| [("member", json!(who)), ("reason", json!("Spam"))];
    says(&d, NOAH, HELP, "history", &user(MAYA), "has no cases").await;
    says(&d, NOAH, HELP, "warn", &warn(MAYA), "Warned <@3004>.").await;
    d.find_dm(MAYA, "You were warned in **Test server**.\nReason: Spam")
        .await;
    d.find(SAM, LOG, "Warn | Case 1").await;

    for (person, why) in [
        (NOAH, "You can't do that to yourself."),
        (BOT, "You can't do that to me."),
        (SAM, "same or a higher staff rank"),
        (OWNER, "The server owner can't be moderated."),
    ] {
        says(&d, NOAH, HELP, "warn", &warn(person), why).await;
    }

    d.turn_off_dms(MAYA);
    says(&d, SAM, HELP, "warn", &warn(MAYA), "I couldn't DM them").await;
    let note = [("member", json!(MAYA)), ("text", json!("Knows Tess"))];
    let answer = says(&d, NOAH, HELP, "note", &note, "Added a note about").await;
    assert!(!text(&answer).contains("DM"));
    let history = d.run(NOAH, HELP, "history", &user(MAYA)).await;
    for words in ["1 | Warn", "2 | Warn", "3 | Note", "Knows Tess"] {
        assert!(text(&history).contains(words), "{history}");
    }

    let reason = |case: u64| [("id", json!(case)), ("reason", json!("Ads"))];
    says(
        &d,
        NOAH,
        HELP,
        "case edit",
        &reason(2),
        "only change your own",
    )
    .await;
    says(&d, NOAH, HELP, "case edit", &reason(1), "Updated case 1.").await;
    says(
        &d,
        NOAH,
        HELP,
        "case edit",
        &reason(9),
        "There's no case 9.",
    )
    .await;
    let file = d.choose_file("proof.txt", b"the proof");
    let proof = [("id", json!(1)), ("file", file)];
    says(
        &d,
        SAM,
        HELP,
        "case proof",
        &proof,
        "Saved proof for case 1",
    )
    .await;
    let saved = d.find(SAM, LOG, "Proof for case 1").await;
    assert_eq!(d.file(&saved), "the proof");
    let case = d.run(NOAH, HELP, "case view", &[("id", json!(1))]).await;
    let link = d.link(&saved);
    assert!(text(&case).contains("Ads") && text(&case).contains(link.as_str().unwrap()));

    let second = [("id", json!(2))];
    says(&d, NOAH, HELP, "case delete", &second, "Only senior staff").await;
    says(&d, SAM, HELP, "case delete", &second, "Deleted case 2.").await;
    says(&d, SAM, HELP, "case view", &second, "There's no case 2.").await;

    let sure = d.run(OWNER, HELP, "case clear", &user(MAYA)).await;
    assert!(text(&sure).contains("all 2 case(s)"), "{sure}");
    d.click(OWNER, &sure, "Cancel").await;
    d.find(OWNER, HELP, "Cancelled.").await;
    says(&d, NOAH, HELP, "history", &user(MAYA), "1 | Warn").await;
    let sure = d.run(OWNER, HELP, "case clear", &user(MAYA)).await;
    d.click(OWNER, &sure, "Delete them").await;
    d.find(OWNER, HELP, "Deleted 2 case(s).").await;
    says(&d, NOAH, HELP, "history", &user(MAYA), "has no cases").await;
    d.finish();
}

#[tokio::test]
async fn timeouts_start_and_end() {
    let d = Discord::start("timeouts").await;
    set_up(&d).await;
    let time = |length: &str| [("member", json!(MAYA)), ("duration", json!(length))];
    for wrong in ["29d", "soon"] {
        says(&d, NOAH, HELP, "timeout", &time(wrong), "up to 28 days").await;
    }
    says(&d, NOAH, HELP, "untimeout", &on(MAYA), "isn't timed out").await;
    says(
        &d,
        NOAH,
        HELP,
        "timeout",
        &time("10m"),
        "Timed out <@3004>.",
    )
    .await;
    let until = |d: &Discord| d.member(MAYA).unwrap()["communication_disabled_until"].clone();
    assert!(until(&d).is_string());
    d.find_dm(MAYA, "timed out in **Test server** for 10 minutes")
        .await;
    says(&d, NOAH, HELP, "punished", &[], "<@3004> **timeout**").await;
    says(
        &d,
        NOAH,
        HELP,
        "untimeout",
        &on(MAYA),
        "Removed the timeout",
    )
    .await;
    assert!(until(&d).is_null());
    says(&d, NOAH, HELP, "punished", &[], "Nobody is being punished").await;
    d.finish();
}

#[tokio::test]
async fn kicks_and_bans_do_what_they_say() {
    let d = Discord::start("bans").await;
    set_up(&d).await;
    says(&d, SAM, HELP, "case bans", &[], "no bans on record").await;
    says(&d, SAM, HELP, "kick", &on(MAYA), "Kicked <@3004>.").await;
    assert!(d.member(MAYA).is_none());
    d.find_dm(MAYA, "You were kicked").await;
    says(&d, SAM, HELP, "kick", &on(MAYA), "isn't in the server").await;

    // Softbans remove messages but let people come back.
    d.join(MAYA);
    let spam = d.say(MAYA, HELP, "spam");
    let ban = |kind: &str| [("user", json!(MAYA)), ("type", json!(kind))];
    let soft = ban("Soft: kick and delete their messages");
    says(&d, SAM, HELP, "ban", &soft, "Softbanned <@3004>.").await;
    assert!(!d.is_banned(MAYA) && d.member(MAYA).is_none());
    assert!(d.now(&spam).is_none());
    says(&d, SAM, HELP, "ban", &soft, "isn't in the server").await;

    // Normal bans also work on people who left.
    says(&d, SAM, HELP, "ban", &user(MAYA), "Banned <@3004>.").await;
    assert!(d.is_banned(MAYA));
    says(&d, SAM, HELP, "unban", &user(MAYA), "Unbanned <@3004>.").await;
    says(&d, SAM, HELP, "unban", &user(MAYA), "isn't banned").await;

    // Hardbans come back when someone lifts them without the bot.
    let hard = ban("Hard: ban again if someone unbans them");
    says(
        &d,
        SAM,
        HELP,
        "ban",
        &hard,
        "Only administrators can hardban",
    )
    .await;
    says(&d, OWNER, HELP, "ban", &hard, "Hardbanned <@3004>.").await;
    says(&d, OWNER, HELP, "ban", &hard, "already hardbanned").await;
    d.unban(MAYA);
    d.wait("the ban is back", |d| d.is_banned(MAYA)).await;
    d.find(SAM, LOG, "Hardban enforced").await;
    says(&d, SAM, HELP, "unban", &user(MAYA), "lift a hardban").await;
    says(&d, OWNER, HELP, "unban", &user(MAYA), "Unbanned <@3004>.").await;
    assert!(!d.is_banned(MAYA));
    says(&d, SAM, HELP, "case bans", &[], "Hardban").await;
    d.finish();
}

#[tokio::test]
async fn everyone_can_be_unbanned_except_hardbans() {
    let d = Discord::start("unbanall").await;
    set_up(&d).await;
    let hard = json!("Hard: ban again if someone unbans them");
    let hard = [("user", json!(MAYA)), ("type", hard)];
    says(&d, OWNER, HELP, "ban", &hard, "Hardbanned").await;
    // More than one page of the ban list.
    d.ban_strangers(1100);

    let sure = d.run(OWNER, HELP, "unbanall", &[]).await;
    d.click(OWNER, &sure, "Unban everyone").await;
    let progress = d.find(OWNER, HELP, "This can take a while").await;
    d.click(OWNER, &progress, "Stop").await;
    d.wait("it stops", |d| {
        text(&d.now(&progress).unwrap()).starts_with("Unbanned")
    })
    .await;
    let left = d.bans();
    assert!(left > 1 && left < 1101, "{left} are left");

    let sure = d.run(OWNER, HELP, "unbanall", &[]).await;
    d.click(OWNER, &sure, "Unban everyone").await;
    let words = format!("Unbanned {} user(s). 0 failed.", left - 1);
    d.find(OWNER, HELP, &words).await;
    assert!(d.bans() == 1 && d.is_banned(MAYA));
    d.finish();
}

#[tokio::test]
async fn jail_takes_roles_and_gives_them_back() {
    let d = Discord::start("jail").await;
    let panel = set_up(&d).await;
    let jail = d.find_channel("jail").unwrap();
    says(&d, SAM, HELP, "unjail", &on(NOAH), "doesn't have this").await;
    says(&d, SAM, HELP, "jail", &on(NOAH), "Jailed <@3005>.").await;
    assert!(d.has_role(NOAH, "Jailed") && !d.has_role(NOAH, "Helpers"));
    assert!(!d.can(NOAH, VIEW, HELP) && d.can(NOAH, SEND, jail));
    assert!(!d.can(MAYA, VIEW, jail) && d.can(TESS, VIEW, jail));
    says(&d, SAM, HELP, "jail", &on(NOAH), "already has this").await;

    // Leaving doesn't help.
    d.leave(NOAH);
    d.join(NOAH);
    d.wait("they're jailed again", |d| d.has_role(NOAH, "Jailed"))
        .await;
    says(&d, SAM, HELP, "unjail", &on(NOAH), "Unjailed <@3005>.").await;
    assert!(d.has_role(NOAH, "Helpers") && d.can(NOAH, VIEW, HELP));

    d.click(OWNER, &panel, "Private jail cells: off").await;
    d.wait("cells are on", |d| {
        let now = d.now(&panel).unwrap();
        buttons(&now).contains(&"Private jail cells: on".to_owned())
    })
    .await;
    says(&d, NOAH, HELP, "jail", &on(MAYA), "Jailed <@3004>.").await;
    d.wait("a cell", |d| d.find_channel("Cell for maya").is_some())
        .await;
    let cell = d.find_channel("Cell for maya").unwrap();
    d.wait("they're in it", |d| d.is_in_thread(MAYA, cell))
        .await;
    assert!(!d.can(MAYA, SEND, jail) && d.can(TESS, VIEW, cell));
    d.leave(MAYA);
    d.join(MAYA);
    d.wait("they're back in it", |d| d.is_in_thread(MAYA, cell))
        .await;
    says(&d, NOAH, HELP, "unjail", &on(MAYA), "Unjailed <@3004>.").await;
    d.gone(cell).await;
    d.finish();
}

#[tokio::test]
async fn mutes_work_in_every_channel() {
    let d = Discord::start("mutes").await;
    set_up(&d).await;
    for (kind, permission, done) in [
        ("Text", SEND, "Muted"),
        ("Images", ATTACH, "Image muted"),
        ("Reactions", REACT, "Reaction muted"),
    ] {
        let options = [("member", json!(MAYA)), ("type", json!(kind))];
        says(
            &d,
            NOAH,
            HELP,
            "mute",
            &options,
            &format!("{done} <@3004>."),
        )
        .await;
        assert!(!d.can(MAYA, permission, HELP) && d.can(MAYA, VIEW, HELP));
        let new = d.add_channel(&format!("new-{permission}"));
        d.wait("mutes work in new channels", |d| {
            !d.can(MAYA, permission, new)
        })
        .await;
        says(&d, NOAH, HELP, "unmute", &options, "muted <@3004>.").await;
        assert!(d.can(MAYA, permission, HELP) && d.can(MAYA, permission, new));
    }
    d.finish();
}

#[tokio::test]
async fn punishments_end_on_time_even_while_offline() {
    let mut d = Discord::start("expiry").await;
    set_up(&d).await;
    let hour = |option: &'static str, who: u64| [(option, json!(who)), ("duration", json!("1h"))];
    says(&d, OWNER, HELP, "ban", &hour("user", TESS), "Banned").await;
    says(&d, OWNER, HELP, "jail", &hour("member", NOAH), "Jailed").await;
    says(&d, OWNER, HELP, "mute", &hour("member", MAYA), "Muted").await;
    says(
        &d,
        OWNER,
        HELP,
        "timeout",
        &hour("member", SAM),
        "Timed out",
    )
    .await;
    let all = text(&d.run(OWNER, HELP, "punished", &[]).await);
    for words in [
        "<@3003> **ban**",
        "<@3005> **jail**",
        "<@3004> **mute**",
        "timeout",
    ] {
        assert!(all.contains(words), "{all}");
    }
    d.restart_bot().await;
    says(&d, OWNER, HELP, "punished", &[], "**jail**").await;

    d.sql("UPDATE punishments SET ends_at = 1").await;
    d.restart_bot().await;
    d.wait("everything ends", |d| {
        !d.is_banned(TESS) && d.has_role(NOAH, "Helpers") && !d.has_role(MAYA, "Muted")
    })
    .await;
    for action in ["Unban |", "Unjail |", "Unmute |"] {
        let entry = d.find(SAM, LOG, action).await;
        assert!(text(&entry).contains("Time expired"), "{entry}");
    }
    says(&d, OWNER, HELP, "punished", &[], "Nobody is being punished").await;
    d.finish();
}

#[tokio::test]
async fn nicknames_can_be_set_and_forced() {
    let d = Discord::start("nicknames").await;
    set_up(&d).await;
    let nick = |d: &Discord| d.member(MAYA).unwrap()["nick"].clone();
    let name = |name: &str| [("member", json!(MAYA)), ("name", json!(name))];
    says(
        &d,
        NOAH,
        HELP,
        "nickname set",
        &name("May"),
        "Nickname changed",
    )
    .await;
    assert_eq!(nick(&d), "May");
    says(
        &d,
        NOAH,
        HELP,
        "nickname set",
        &on(MAYA),
        "Nickname changed",
    )
    .await;
    assert!(nick(&d).is_null());
    says(
        &d,
        NOAH,
        HELP,
        "nickname release",
        &on(MAYA),
        "isn't forced",
    )
    .await;

    says(
        &d,
        NOAH,
        HELP,
        "nickname force",
        &name(" Plain "),
        "Nickname forced",
    )
    .await;
    d.rename(MAYA, "Fancy");
    d.wait("the nickname is back", |d| nick(d) == "Plain").await;
    d.leave(MAYA);
    d.join(MAYA);
    d.wait("it's back after rejoining", |d| nick(d) == "Plain")
        .await;
    says(
        &d,
        NOAH,
        HELP,
        "nickname set",
        &name("May"),
        "nickname is forced",
    )
    .await;
    says(
        &d,
        NOAH,
        HELP,
        "nickname release",
        &on(MAYA),
        "Nickname released",
    )
    .await;
    d.rename(MAYA, "Fancy");
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(nick(&d), "Fancy");
    d.finish();
}

#[tokio::test]
async fn staff_roles_can_be_taken_away() {
    let d = Discord::start("stripstaff").await;
    set_up(&d).await;
    says(&d, OWNER, HELP, "stripstaff", &on(MAYA), "no staff roles").await;
    d.set_roles(NOAH, &[HELPERS, SUPPORT]);
    says(
        &d,
        OWNER,
        HELP,
        "stripstaff",
        &on(NOAH),
        "Removed the staff roles",
    )
    .await;
    assert!(!d.has_role(NOAH, "Helpers") && !d.has_role(NOAH, "Support"));

    // Staff roles don't come back after jail either.
    says(&d, OWNER, HELP, "jail", &on(SAM), "Jailed").await;
    says(
        &d,
        OWNER,
        HELP,
        "stripstaff",
        &on(SAM),
        "Removed the staff roles",
    )
    .await;
    assert!(d.has_role(SAM, "Jailed"));
    says(&d, OWNER, HELP, "unjail", &on(SAM), "Unjailed").await;
    assert!(!d.has_role(SAM, "Support"));
    d.finish();
}

#[tokio::test]
async fn members_can_be_moved_between_voice_channels() {
    let d = Discord::start("voice").await;
    set_up(&d).await;
    let to = ("channel", json!(VOICE));
    says(
        &d,
        NOAH,
        HELP,
        "drag",
        &on(MAYA),
        "Join a voice channel first",
    )
    .await;
    let moveall = [("to", json!(VOICE))];
    says(&d, NOAH, HELP, "channel moveall", &moveall, "Join a voice").await;

    d.join_voice(MAYA, TALK);
    let people = [("member", json!(MAYA)), ("member2", json!(TESS)), to];
    let answer = says(&d, NOAH, HELP, "drag", &people, "Moved <@3004> to").await;
    assert!(text(&answer).contains("couldn't move <@3003>"), "{answer}");
    assert_eq!(d.in_voice(MAYA), Some(VOICE));
    let absent = [("member", json!(TESS)), ("channel", json!(VOICE))];
    says(&d, NOAH, HELP, "drag", &absent, "I couldn't move <@3003>").await;

    d.join_voice(NOAH, TALK);
    says(
        &d,
        NOAH,
        HELP,
        "drag",
        &on(MAYA),
        "Moved <@3004> to <#5005>",
    )
    .await;
    says(
        &d,
        NOAH,
        HELP,
        "channel moveall",
        &moveall,
        "Moved 2 member(s)",
    )
    .await;
    assert_eq!(
        (d.in_voice(MAYA), d.in_voice(NOAH)),
        (Some(VOICE), Some(VOICE))
    );
    says(
        &d,
        NOAH,
        HELP,
        "channel moveall",
        &moveall,
        "already in that",
    )
    .await;
    d.finish();
}
