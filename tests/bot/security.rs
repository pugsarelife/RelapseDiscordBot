//! `/antinuke`, `/antiraid` and `/filter`

use serde_json::{Value, json};

use crate::discord::*;
use crate::{says, set_up};

const ADMINISTRATOR: u64 = 1 << 3;
const BAN_MEMBERS: u64 = 1 << 2;
const MANAGE_NICKNAMES: u64 = 1 << 27;

/// Discord's numbers for what people do.
const SERVER_UPDATE: u64 = 1;
const CHANNEL_DELETE: u64 = 12;
const KICK: u64 = 20;
const PRUNE: u64 = 21;
const BAN: u64 = 22;
const BOT_ADD: u64 = 28;
const ROLE_CREATE: u64 = 30;
const ROLE_UPDATE: u64 = 31;
const ROLE_DELETE: u64 = 32;
const WEBHOOK_CREATE: u64 = 50;
const EMOJI_DELETE: u64 = 62;

/// Opens a protection's page.
async fn page(d: &Discord, command: &str, name: &str) -> Value {
    let panel = d.run(OWNER, HELP, command, &[]).await;
    d.pick(OWNER, &panel, "Open", &[name]).await
}

/// Types a setting.
async fn fill(d: &Discord, page: &Value, setting: &str, value: &str) {
    let form = d.pick(OWNER, page, "Change a setting", &[setting]).await;
    d.submit(OWNER, &form, &[(setting, value)]).await;
}

/// Picks a setting from a menu.
async fn choose(d: &Discord, page: &Value, setting: &str, picks: &[impl ToString]) {
    d.pick(OWNER, page, "Change a setting", &[setting]).await;
    d.pick(OWNER, page, setting, picks).await;
}

/// Turns a protection on, with some typed settings.
async fn protect(d: &Discord, command: &str, name: &str, typed: &[(&str, &str)]) -> Value {
    let page = page(d, command, name).await;
    for (setting, value) in typed {
        fill(d, &page, setting, value).await;
    }
    let now = d.click(OWNER, &page, "Turn on").await;
    assert!(text(&now).contains("**This protection:** On"), "{now}");
    page
}

const NUKE: &str = "antinuke config";
const RAID: &str = "antiraid config";
const FILTER: &str = "filter config";

#[tokio::test]
async fn only_trusted_people_change_the_antinuke() {
    let mut d = Discord::start("antinuke_access").await;
    set_up(&d).await;
    let admins = d.add_role("Admins", ADMINISTRATOR);
    d.set_roles(SAM, &[admins]);

    // An administrator isn't enough.
    says(&d, SAM, HELP, NUKE, &[], "Only the server owner").await;
    let sam = [("user", json!(SAM))];
    says(&d, SAM, HELP, "antinuke admin add", &sam, "Only the server").await;
    says(
        &d,
        OWNER,
        HELP,
        "antinuke admin add",
        &sam,
        "now can change",
    )
    .await;
    says(&d, OWNER, HELP, "antinuke admin add", &sam, "already").await;
    let panel = says(&d, SAM, HELP, NUKE, &[], "**Mass bans:** off").await;

    // Panels keep working after a restart, and only for who may use them now.
    d.restart_bot().await;
    let page = d.pick(SAM, &panel, "Open", &["Mass bans"]).await;
    let form = d.pick(SAM, &page, "Change a setting", &["Bans"]).await;
    let wrong = d.submit(SAM, &form, &[("Bans", "0")]).await;
    assert!(text(&wrong).contains("a number from 1 to 100"), "{wrong}");
    let form = d.pick(SAM, &page, "Change a setting", &["Bans"]).await;
    let now = d.submit(SAM, &form, &[("Bans", "2")]).await;
    assert!(text(&now).contains("**Bans:** 2"), "{now}");
    d.find(OWNER, LOG, "Bans: 2").await;
    let now = d
        .pick(SAM, &page, "Change a setting", &["Count bot commands"])
        .await;
    assert!(text(&now).contains("**Count bot commands:** Off"), "{now}");

    says(&d, OWNER, HELP, "antinuke admin remove", &sam, "no longer").await;
    let refused = d.click(SAM, &page, "Turn on").await;
    assert!(text(&refused).contains("Only the server owner"));
    let now = d.run(OWNER, HELP, NUKE, &[]).await;
    assert!(text(&now).contains("**Mass bans:** off"));
    d.finish();
}

#[tokio::test]
async fn the_antinuke_stops_sprees() {
    let d = Discord::start("antinuke").await;
    set_up(&d).await;
    let noah = [("user", json!(NOAH))];
    let no = json!({});
    for (name, limit) in [
        ("Mass bans", "Bans"),
        ("Mass kicks", "Kicks"),
        ("Role deletes", "Deleted roles"),
        ("Channels", "Created or deleted channels"),
        ("Emoji deletes", "Deleted emojis"),
        ("Webhooks", "Created webhooks"),
    ] {
        protect(&d, NUKE, name, &[(limit, "3"), ("Within", "30s")]).await;
    }
    protect(&d, NUKE, "Custom invite link", &[]).await;

    // Two are fine, and so is anything the owner or a trusted person does.
    says(&d, OWNER, HELP, "antinuke whitelist add", &noah, "ignored").await;
    for _ in 0..4 {
        d.audit(OWNER, BAN, MAYA, no.clone());
        d.audit(NOAH, BAN, MAYA, no.clone());
    }
    d.audit(SAM, BAN, MAYA, no.clone());
    d.audit(SAM, BAN, MAYA, no.clone());
    d.audit(SAM, KICK, MAYA, no.clone());
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    assert!(d.has_role(SAM, "Support") && d.has_role(NOAH, "Helpers"));
    d.audit(SAM, BAN, MAYA, no.clone());
    d.wait("sam loses their role", |d| !d.has_role(SAM, "Support"))
        .await;
    d.find(OWNER, LOG, "Mass bans: they reached the limit of 3")
        .await;
    d.find_dm(OWNER, "Punishment: remove staff roles.").await;
    assert!(!d.has_dms(SAM));

    says(
        &d,
        OWNER,
        HELP,
        "antinuke whitelist remove",
        &noah,
        "no longer",
    )
    .await;
    let change = |key: &str| json!({ "changes": [{ "key": key, "new_value": "x" }] });
    for (name, action, more, times) in [
        (
            "Mass kicks",
            PRUNE,
            json!({ "options": { "members_removed": "40" } }),
            1,
        ),
        ("Role deletes", ROLE_DELETE, no.clone(), 3),
        ("Channels", CHANNEL_DELETE, no.clone(), 3),
        ("Emoji deletes", EMOJI_DELETE, no.clone(), 3),
        ("Webhooks", WEBHOOK_CREATE, no.clone(), 3),
        (
            "They changed the server's custom invite",
            SERVER_UPDATE,
            change("vanity_url_code"),
            1,
        ),
    ] {
        d.set_roles(SAM, &[SUPPORT]);
        // Ordinary changes to the server are fine.
        d.audit(SAM, SERVER_UPDATE, SERVER, change("name"));
        for _ in 0..times {
            d.audit(SAM, action, 5555, more.clone());
        }
        d.find(OWNER, LOG, name).await;
        d.wait(name, |d| !d.has_role(SAM, "Support")).await;
    }

    // Staff commands count too.
    let people = [
        d.add_user("a", false, true, false),
        MAYA,
        d.add_user("b", false, true, false),
    ];
    for person in people {
        let user = [("user", json!(person))];
        says(&d, TESS, HELP, "ban", &user, "Banned").await;
    }
    d.wait("tess loses their role", |d| !d.has_role(TESS, "Support"))
        .await;
    d.finish();
}

#[tokio::test]
async fn watched_permissions_and_bots() {
    let d = Discord::start("permissions").await;
    set_up(&d).await;
    let page = protect(&d, NUKE, "Watched permissions", &[]).await;
    let picks = ["Administrator", "Ban members"];
    choose(&d, &page, "Permissions", &picks).await;
    choose(&d, &page, "Punishment", &["Jail"]).await;
    let change = |old: u64, new: u64| {
        let (old, new) = (old.to_string(), new.to_string());
        json!({ "changes": [{ "key": "permissions", "old_value": old, "new_value": new }] })
    };

    // Only the watched part is undone.
    let role = d.add_role("Fans", BAN_MEMBERS | MANAGE_NICKNAMES | ADMINISTRATOR);
    d.audit(OWNER, ROLE_UPDATE, role, change(0, BAN_MEMBERS));
    let harmless = change(0, MANAGE_NICKNAMES);
    d.audit(SAM, ROLE_UPDATE, role, harmless);
    let now = BAN_MEMBERS | MANAGE_NICKNAMES | ADMINISTRATOR;
    d.audit(SAM, ROLE_UPDATE, role, change(ADMINISTRATOR, now));
    d.wait("the role is fixed", |d| {
        d.role_permissions(role) == ADMINISTRATOR | MANAGE_NICKNAMES
    })
    .await;
    d.find(OWNER, LOG, "I changed them back.").await;
    d.wait("sam is in jail", |d| d.has_role(SAM, "Jailed"))
        .await;
    let role = d.add_role("New", ADMINISTRATOR);
    let new = json!({ "changes": [{ "key": "permissions", "new_value": "8" }] });
    d.audit(TESS, ROLE_CREATE, role, new);
    d.wait("the new role is harmless", |d| {
        d.role_permissions(role) == 0
    })
    .await;

    // Bots have to be approved first.
    protect(&d, NUKE, "Bots that weren't approved", &[]).await;
    let (bad, good) = (
        d.add_user("bad", false, true, true),
        d.add_user("good", false, true, true),
    );
    let trust = [("user", json!(good))];
    says(&d, OWNER, HELP, "antinuke whitelist add", &trust, "ignored").await;
    d.join(good);
    d.join(bad);
    d.audit(NOAH, BOT_ADD, bad, json!({}));
    d.wait("the bot is gone", |d| d.member(bad).is_none()).await;
    d.find(OWNER, LOG, "a bot that isn't on the whitelist")
        .await;
    assert!(d.member(good).is_some() && d.has_role(NOAH, "Helpers"));
    d.finish();
}

#[tokio::test]
async fn raids_are_stopped() {
    let mut d = Discord::start("raid").await;
    set_up(&d).await;
    let page = protect(&d, RAID, "Mass joins", &[("Joins", "3"), ("Within", "1m")]).await;
    let lock = "Lock the server in raid mode";
    d.pick(OWNER, &page, "Change a setting", &[lock]).await;

    let add = |name: &str| d.add_user(name, false, true, false);
    let people = [add("r1"), add("r2"), add("r3"), add("r4")];
    let friend = add("friend");
    d.join(people[0]);
    d.join(people[1]);
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    assert!(d.member(people[0]).is_some());
    d.join(people[2]);
    let alert = d.find(OWNER, LOG, "The server is in raid mode").await;
    d.find_dm(OWNER, "Raid detected").await;
    for person in &people[..3] {
        d.wait("raiders are kicked", |d| d.member(*person).is_none())
            .await;
    }
    d.wait("the server is locked", |d| !d.can(MAYA, SEND, HELP))
        .await;

    // It goes on after a restart, except for people who were let in.
    d.restart_bot().await;
    let friend_option = [("user", json!(friend))];
    let add_friend = "antiraid whitelist add";
    says(&d, OWNER, HELP, add_friend, &friend_option, "can join once").await;
    d.join(friend);
    d.join(people[3]);
    d.wait("late raiders are kicked", |d| d.member(people[3]).is_none())
        .await;
    assert!(d.member(friend).is_some());
    let remove = "antiraid whitelist remove";
    says(
        &d,
        OWNER,
        HELP,
        remove,
        &friend_option,
        "is not on the list",
    )
    .await;

    let refused = d.click(OWNER, &alert, "End raid mode").await;
    assert!(
        text(&refused).contains("Raid mode ended. Unlocked"),
        "{refused}"
    );
    d.wait("the server is open", |d| d.can(MAYA, SEND, HELP))
        .await;
    let panel = d.run(OWNER, HELP, RAID, &[]).await;
    assert!(!buttons(&panel).contains(&"End raid mode".to_owned()));
    let again = d.click(OWNER, &alert, "End raid mode").await;
    assert!(text(&again).contains("isn't in raid mode"));
    d.finish();
}

#[tokio::test]
async fn suspicious_accounts_and_bait() {
    let d = Discord::start("accounts").await;
    set_up(&d).await;
    let page = protect(&d, RAID, "New accounts", &[("Days", "3")]).await;
    choose(&d, &page, "Punishment", &["Ban"]).await;
    protect(&d, RAID, "Default avatars", &[]).await;
    let young = d.add_user("young", true, true, false);
    let faceless = d.add_user("faceless", false, false, false);
    let fine = d.add_user("fine", false, true, false);
    for person in [young, faceless, fine] {
        d.join(person);
    }
    d.wait("the new account is banned", |d| d.is_banned(young))
        .await;
    d.wait("the faceless one is kicked", |d| {
        d.member(faceless).is_none()
    })
    .await;
    d.find_dm(young, "younger than 3 day(s)").await;
    assert!(d.member(fine).is_some() && !d.is_banned(faceless));

    let bait = d.add_channel("free-nitro");
    let page = protect(&d, RAID, "Honeypot", &[]).await;
    choose(&d, &page, "Bait channels", &[bait]).await;
    d.say(NOAH, bait, "Staff can test this.");
    let caught = d.say(fine, bait, "Free stuff!");
    d.wait("the spam bot is gone", |d| d.member(fine).is_none())
        .await;
    d.find(OWNER, LOG, "wrote in a honeypot channel").await;
    d.wait("the ban is lifted", |d| !d.is_banned(fine)).await;
    assert!(d.now(&caught).is_none() && d.member(NOAH).is_some());
    d.finish();
}

#[tokio::test]
async fn recent_members_can_be_removed_at_once() {
    let d = Discord::start("sweep").await;
    set_up(&d).await;
    let people: Vec<_> = ["x1", "x2", "x3"]
        .map(|name| d.add_user(name, false, true, false))
        .into();
    for person in &people {
        d.join(*person);
        d.joined_now(*person);
    }
    d.joined_now(NOAH);
    let options = |count: u64| {
        [
            ("within", json!("10m")),
            ("action", json!("Ban")),
            ("count", json!(count)),
        ]
    };
    let wrong = [("within", json!("soon")), ("action", json!("Kick"))];
    says(&d, OWNER, HELP, "antiraid raid", &wrong, "Use a time").await;
    let question = d.run(OWNER, HELP, "antiraid raid", &options(2)).await;
    // The answer was promised first, so the question comes after it.
    assert!(
        text(&question).contains("Ban **2** member(s)"),
        "{question}"
    );
    d.click(OWNER, &question, "Ban them").await;
    d.find(OWNER, HELP, "Banned 2 member(s). 0 failed.").await;
    assert_eq!(people.iter().filter(|p| d.is_banned(**p)).count(), 2);
    let question = d.run(OWNER, HELP, "antiraid raid", &options(9)).await;
    assert!(text(&question).contains("Ban **1** member(s)"));
    d.click(OWNER, &question, "Cancel").await;
    assert!(d.member(NOAH).is_some() && d.member(MAYA).is_some());
    d.finish();
}

#[tokio::test]
async fn filters_delete_what_they_should() {
    let d = Discord::start("filters").await;
    set_up(&d).await;
    for (name, typed) in [
        ("Capitals", vec![("Capital letters", "10")]),
        ("Emoji", vec![("Emojis", "3")]),
        (
            "Links",
            vec![("Allowed sites", "https://www.youtube.com/x")],
        ),
        ("Invites", vec![]),
        ("Spoilers", vec![]),
        ("Music files", vec![]),
        ("Words", vec![("Blocked words", "banana\nspam*")]),
    ] {
        protect(&d, FILTER, name, &typed).await;
    }
    let good = [
        d.say(MAYA, HELP, "Hello THERE, look: https://youtube.com/watch"),
        d.say(MAYA, HELP, "Join us at discord.gg/ours"),
        d.say(MAYA, HELP, "😀😀 bananas"),
        d.attach(MAYA, HELP, "", &[("voice-message.ogg", "hi")]),
        d.say(NOAH, HELP, "STAFF CAN SHOUT BANANA https://evil.com"),
    ];
    let bad = [
        d.say(MAYA, HELP, "I AM SHOUTING NOW"),
        d.say(MAYA, HELP, "😀😀😀"),
        d.say(MAYA, HELP, "https://evil.com"),
        d.say(MAYA, HELP, "discord.gg/theirs"),
        d.say(MAYA, HELP, "discord.gg/expired"),
        d.say(MAYA, HELP, "||boo||"),
        d.attach(MAYA, HELP, "", &[("song.mp3", "la la")]),
        d.say(MAYA, HELP, "a 𝓫𝓪𝓷𝓪𝓷𝓪!"),
        d.say(MAYA, HELP, "spammer"),
    ];
    for message in &bad {
        d.wait(&format!("{} is deleted", message["content"]), |d| {
            d.now(message).is_none()
        })
        .await;
    }
    // Changing a message doesn't get around it.
    let edited = d.say(MAYA, HELP, "nothing to see");
    d.rewrite(&edited, "banana");
    d.wait("the edited message is deleted", |d| {
        d.now(&edited).is_none()
    })
    .await;
    for message in &good {
        assert!(d.now(message).is_some(), "{}", message["content"]);
    }
    assert!(d.member(MAYA).is_some() && !d.has_dms(MAYA));

    // /snipe shows what was deleted, but not bad words.
    let shown = d.run(NOAH, HELP, "snipe", &[]).await;
    assert!(!text(&shown).contains("banana"), "{shown}");
    d.finish();
}

#[tokio::test]
async fn filters_can_differ_per_channel() {
    let d = Discord::start("channel_filters").await;
    set_up(&d).await;
    let loud = d.add_channel("loud");
    let caps = ("filter", json!("Capitals"));
    let here = ("channel", json!(loud));
    let on = |on: bool| ("on", json!(on));
    let set = "filter set";
    let limit = ("limit", json!(5));
    says(&d, SAM, HELP, set, &[caps.clone(), on(true)], "Only admin").await;
    let options = [
        caps.clone(),
        on(true),
        limit.clone(),
        ("punishment", json!("Warn")),
    ];
    says(&d, OWNER, HELP, set, &options, "5 capital letters, warn").await;
    let options = [caps.clone(), on(false), here.clone()];
    says(&d, OWNER, HELP, set, &options, "off").await;
    let options = [("filter", json!("Invites")), on(true), limit];
    says(&d, OWNER, HELP, set, &options, "no limit").await;

    let allowed = d.say(MAYA, loud, "SHOUTING");
    let refused = d.say(MAYA, HELP, "SHOUTING");
    d.wait("it's deleted", |d| d.now(&refused).is_none()).await;
    d.find_dm(MAYA, "Filter: capitals").await;
    d.find(OWNER, LOG, "Filter: capitals").await;
    assert!(d.now(&allowed).is_some());
    let shown = [("filter", json!("Capitals"))];
    let card = d.run(OWNER, HELP, FILTER, &shown).await;
    assert!(text(&card).contains(&format!("<#{loud}>: off")), "{card}");

    let options = [caps.clone(), here.clone()];
    says(&d, OWNER, HELP, "filter clear", &options, "the same").await;
    says(
        &d,
        OWNER,
        HELP,
        "filter clear",
        &[caps],
        "Nothing is different",
    )
    .await;
    let refused = d.say(MAYA, loud, "SHOUTING AGAIN");
    d.wait("it's deleted", |d| d.now(&refused).is_none()).await;

    // Exempt roles and skipped channels.
    let vip = d.add_role("VIP", 0);
    d.set_roles(MAYA, &[vip]);
    let page = page(&d, FILTER, "Capitals").await;
    choose(&d, &page, "Exempt roles", &[vip]).await;
    let allowed = d.say(MAYA, HELP, "VERY IMPORTANT");
    choose(&d, &page, "Exempt roles", &[0; 0]).await;
    choose(&d, &page, "Skipped channels", &[loud]).await;
    let also = d.say(MAYA, loud, "VERY LOUD");
    let refused = d.say(MAYA, HELP, "NOT ALLOWED");
    d.wait("it's deleted", |d| d.now(&refused).is_none()).await;
    assert!(d.now(&allowed).is_some() && d.now(&also).is_some());
    d.finish();
}

#[tokio::test]
async fn spam_scams_and_mass_mentions() {
    let d = Discord::start("spam").await;
    set_up(&d).await;
    let other = d.add_channel("general");
    let page = protect(&d, FILTER, "Spam", &[("Messages", "4"), ("Within", "30s")]).await;
    choose(&d, &page, "Punishment", &["Timeout"]).await;
    fill(&d, &page, "Punishment length", "5m").await;
    protect(&d, FILTER, "Scam images", &[]).await;
    protect(&d, FILTER, "Mass mentions", &[("Mentions", "3")]).await;

    let words = ["one", "two", "three"].map(|word| d.say(MAYA, HELP, word));
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    assert!(d.now(&words[0]).is_some());
    let last = [d.say(MAYA, other, "four"), d.say(MAYA, HELP, "five")];
    for message in words.iter().chain(&last) {
        d.wait("all spam is deleted", |d| d.now(message).is_none())
            .await;
    }
    let timeout = "communication_disabled_until";
    d.wait("maya is timed out", |d| {
        !d.member(MAYA).unwrap()[timeout].is_null()
    })
    .await;
    let history = [("user", json!(MAYA))];
    let cases = d.run(NOAH, HELP, "history", &history).await;
    assert_eq!(text(&cases).matches("Filter: spam").count(), 1, "{cases}");

    let add = |name: &str| {
        let person = d.add_user(name, false, true, false);
        d.join(person);
        person
    };
    // A burst that goes on is deleted, but only punished once.
    choose(&d, &page, "Punishment", &["Warn"]).await;
    let chatty = add("chatty");
    let burst: Vec<_> = (0..8).map(|_| d.say(chatty, HELP, "hey")).collect();
    for message in &burst {
        d.wait("the burst is deleted", |d| d.now(message).is_none())
            .await;
    }
    d.find_dm(chatty, "Filter: spam").await;
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    let history = [("user", json!(chatty))];
    let cases = d.run(NOAH, HELP, "history", &history).await;
    assert_eq!(text(&cases).matches("Filter: spam").count(), 1, "{cases}");

    let (hacked, artist, pinger) = (add("hacked"), add("artist"), add("pinger"));
    let first = d.attach(
        hacked,
        HELP,
        "",
        &[("1.png", "scam"), ("2.png", "more scam")],
    );
    d.attach(
        hacked,
        other,
        "",
        &[("b.png", "more scam"), ("a.png", "scam")],
    );
    d.attach(artist, HELP, "", &[("a.png", "a cat")]);
    d.attach(artist, other, "", &[("a.png", "a much bigger dog")]);
    d.wait("the hacked account is removed", |d| {
        d.member(hacked).is_none()
    })
    .await;
    assert!(d.now(&first).is_none());
    d.wait("it can come back", |d| !d.is_banned(hacked)).await;

    d.say(artist, HELP, "<@3002> <@3002> <@3003>");
    d.say(pinger, HELP, "<@3001> <@3002> <@3003>");
    d.wait("the pinger is banned", |d| d.is_banned(pinger))
        .await;
    assert!(d.member(artist).is_some());
    d.finish();
}

#[tokio::test]
async fn points_lead_to_punishments() {
    let d = Discord::start("points").await;
    set_up(&d).await;
    let maya = || ("member", json!(MAYA));
    let words = protect(&d, FILTER, "Words", &[("Blocked words", "banana")]).await;
    fill(&d, &words, "Points", "2").await;
    let page = page(&d, FILTER, "Points and escalation").await;
    let form = d
        .pick(OWNER, &page, "Change a setting", &["Escalation"])
        .await;
    let wrong = d.submit(OWNER, &form, &[("Escalation", "5 hug")]).await;
    assert!(text(&wrong).contains("I can't read `5 hug`"), "{wrong}");
    fill(&d, &page, "Escalation", "4 timeout 15m | Calm down\n7 kick").await;
    fill(&d, &page, "Points for staff actions", "warn 1\npurge 1").await;
    let now = d.now(&page).unwrap();
    assert!(
        text(&now).contains("4: Timeout for 15 minutes\n7: Kick"),
        "{now}"
    );

    d.say(MAYA, HELP, "banana");
    let told = d
        .find(
            MAYA,
            HELP,
            "You have 2 point(s). At 4: timeout for 15 minutes.",
        )
        .await;
    d.wait("the notice disappears", |d| d.now(&told).is_none())
        .await;
    d.say(MAYA, HELP, "banana");
    d.find_dm(MAYA, "Calm down").await;
    let points = "filter points member";
    says(&d, MAYA, HELP, points, &[maya()], "Only staff").await;
    let shown = says(&d, NOAH, HELP, points, &[maya()], "**4** point(s)").await;
    assert!(text(&shown).contains("**2** for Words"));

    // Staff actions count, but not against staff.
    let reason = ("reason", json!("Rude"));
    let noah = [("member", json!(NOAH)), reason.clone()];
    says(&d, SAM, HELP, "warn", &noah, "Warned").await;
    says(&d, SAM, HELP, "warn", &[maya(), reason], "Warned").await;
    d.find_dm(MAYA, "You have 5 point(s). At 7: kick.").await;
    d.say(MAYA, HELP, "clean me up");
    let purge = [("amount", json!(100)), ("user", json!(MAYA))];
    says(&d, SAM, HELP, "purge messages", &purge, "Deleted").await;
    d.find_dm(MAYA, "You have 6 point(s)").await;
    says(
        &d,
        NOAH,
        HELP,
        points,
        &[("member", json!(NOAH))],
        "**0** point",
    )
    .await;

    let clear = "filter points clear";
    says(&d, NOAH, HELP, clear, &[maya()], "Only senior").await;
    let some = [maya(), ("amount", json!(5))];
    says(&d, SAM, HELP, clear, &some, "Took 5 point(s)").await;
    says(&d, NOAH, HELP, points, &[maya()], "**1** point(s)").await;
    fill(&d, &words, "Points", "6").await;
    d.say(MAYA, HELP, "banana");
    d.wait("maya is kicked", |d| d.member(MAYA).is_none()).await;

    // Old points stop counting.
    fill(&d, &page, "Points expire after", "1d").await;
    d.sql("UPDATE filter_points SET created_at = created_at - 90000")
        .await;
    says(&d, NOAH, HELP, points, &[maya()], "**0** point(s)").await;
    d.finish();
}

#[tokio::test]
async fn words_can_be_changed_with_commands() {
    let d = Discord::start("words").await;
    set_up(&d).await;
    let (add, remove) = ("filter word add", "filter word remove");
    let word = |word: &str| ("word", json!(word));
    let list = |list: &str| ("list", json!(list));
    says(&d, SAM, HELP, add, &[word("plum")], "Only admin").await;
    says(&d, OWNER, HELP, add, &[word("plum*")], "added `plum*`").await;
    says(&d, OWNER, HELP, add, &[word("PLUM*")], "already").await;
    let allowed = [word("plumber"), list("Allowed words")];
    says(&d, OWNER, HELP, add, &allowed, "added").await;
    let pattern = [word("x{3,}"), list("Patterns")];
    says(&d, OWNER, HELP, add, &pattern, "added").await;
    let broken = [word("(x"), list("Patterns")];
    says(&d, OWNER, HELP, add, &broken, "isn't a pattern").await;

    let fine = d.say(MAYA, HELP, "Call a plumber");
    for bad in ["Plums", "xxxx"] {
        let bad = d.say(MAYA, HELP, bad);
        d.wait("it's deleted", |d| d.now(&bad).is_none()).await;
    }
    says(&d, OWNER, HELP, remove, &[word("plum*")], "removed").await;
    says(&d, OWNER, HELP, remove, &[word("plum*")], "isn't on any").await;
    let now_fine = d.say(MAYA, HELP, "Plums");
    let bad = d.say(MAYA, HELP, "xxxx");
    d.wait("it's deleted", |d| d.now(&bad).is_none()).await;
    assert!(d.now(&fine).is_some() && d.now(&now_fine).is_some());

    // Staff can be kept from bringing messages back.
    let gone = d.say(MAYA, HELP, "my secret");
    d.erase(&gone);
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    says(&d, NOAH, HELP, "snipe", &[], "my secret").await;
    let gone = d.say(MAYA, HELP, "discord.gg/theirs");
    d.erase(&gone);
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    says(&d, NOAH, HELP, "snipe", &[], "my secret").await;
    let page = page(&d, FILTER, "Snipe").await;
    let show = "Let staff use /snipe";
    d.pick(OWNER, &page, "Change a setting", &[show]).await;
    says(&d, NOAH, HELP, "snipe", &[], "turned this off").await;
    d.finish();
}

#[tokio::test]
async fn names_are_cleaned() {
    let d = Discord::start("names").await;
    set_up(&d).await;
    d.rename(MAYA, "!!! 𝓜𝓪𝔂𝓪");
    d.rename(NOAH, "!Noah");
    let clean = "filter names cleanup";
    says(&d, SAM, HELP, clean, &[], "Only admin").await;
    let question = d.run(OWNER, HELP, clean, &[]).await;
    d.click(OWNER, &question, "Clean names").await;
    d.find(OWNER, HELP, "Cleaned 1 name(s). 0 failed.").await;
    assert_eq!(
        (d.name(MAYA), d.name(NOAH)),
        (json!("Maya"), json!("!Noah"))
    );

    d.rename(MAYA, "#1");
    let page = d.run(OWNER, HELP, "filter names config", &[]).await;
    d.click(OWNER, &page, "Turn on").await;
    d.rename(MAYA, "★ Star");
    d.wait("the name is cleaned", |d| d.name(MAYA) == "Star")
        .await;
    let person = d.add_user("_hoisted", false, true, false);
    d.join(person);
    d.wait("the new name is cleaned", |d| d.name(person) == "hoisted")
        .await;
    d.finish();
}
