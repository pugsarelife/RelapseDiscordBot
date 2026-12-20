//! The rest of the ticket system: staff commands, timers, profiles and the editor.

use serde_json::{Value, json};

use crate::discord::*;
use crate::says;
use crate::tickets::{change, opened, panel};

async fn open(d: &Discord, posted: &Value, option: &str) -> u64 {
    opened(&d.click(MAYA, posted, option).await)
}

/// Opens the editor at an option.
async fn option_card(d: &Discord, option: &str) -> Value {
    let menu = d.run(OWNER, HELP, "tickets menu", &[]).await;
    let card = d.pick(OWNER, &menu, "Open", &["Help"]).await;
    d.pick(OWNER, &card, "Open an option", &[option]).await
}

fn name(name: &str) -> [(&'static str, Value); 1] {
    [("name", json!(name))]
}

fn why(words: &str) -> [(&'static str, Value); 1] {
    [("reason", json!(words))]
}

#[tokio::test]
async fn staff_work_on_tickets_with_commands() {
    let d = Discord::start("staff-commands").await;
    let posted = panel(&d, "Buttons", &[("Other", &[])]).await;
    says(&d, SAM, HELP, "tickets claim", &[], "Use this in a ticket").await;
    let ticket = open(&d, &posted, "Other").await;
    let first = || ("ticket", json!(1));

    says(
        &d,
        SAM,
        ticket,
        "tickets unclaim",
        &[],
        "Nobody has claimed",
    )
    .await;
    says(&d, MAYA, ticket, "tickets claim", &[], "can't claim").await;
    d.run(SAM, ticket, "tickets claim", &why("My area")).await;
    d.find(MAYA, ticket, "<@3002> will help you").await;
    assert!(!d.can(TESS, VIEW, ticket));
    says(&d, TESS, HELP, "tickets list", &[], "claimed by <@3002>").await;
    says(
        &d,
        SAM,
        ticket,
        "tickets unclaim",
        &[],
        "can be claimed again",
    )
    .await;
    assert!(d.can(TESS, VIEW, ticket));

    let rename = "tickets rename";
    says(&d, MAYA, ticket, rename, &name("mine"), "can't change").await;
    let template = name("{ticket.author.name}-1");
    says(&d, SAM, ticket, rename, &template, "Renamed").await;
    assert_eq!(d.channel(ticket)["name"], "maya-1");
    says(&d, SAM, ticket, rename, &name("urgent"), "Renamed").await;
    says(&d, SAM, ticket, rename, &name("again"), "every 10 minutes").await;

    let note = [("text", json!("Has a refund"))];
    let add = "tickets notes add";
    says(&d, MAYA, ticket, add, &note, "Only the staff").await;
    says(&d, SAM, ticket, add, &note, "Note added.").await;
    let about = [("member", json!(MAYA))];
    let list = "tickets notes list";
    says(&d, TESS, ticket, list, &[], "Has a refund").await;
    says(&d, TESS, HELP, list, &about, "Has a refund").await;
    says(&d, NOAH, HELP, list, &about, "No notes found").await;
    let note = [("note", json!(1)), first()];
    let remove = "tickets notes remove";
    says(&d, TESS, HELP, remove, &note, "your own notes").await;

    d.say(MAYA, ticket, "I was charged twice");
    d.say(SAM, ticket, "Looking into it");
    says(
        &d,
        TESS,
        ticket,
        "tickets close",
        &why("Done"),
        "Ticket closed.",
    )
    .await;
    let log = d.find(SAM, LOG, "**Reason:** Done").await;
    assert!(text(&log).contains("Has a refund"));
    let step = |step: &str| [("step", json!(step)), ("text", json!("Refunded")), first()];
    let reason = "tickets reason";
    says(&d, SAM, HELP, reason, &step("Moved"), "hasn't happened").await;
    says(&d, SAM, HELP, reason, &step("Closed"), "Reason changed.").await;
    let logged = || text(&d.now(&log).unwrap());
    assert!(logged().contains("**Reason:** Refunded"));
    says(&d, SAM, HELP, remove, &note, "Note removed.").await;
    assert!(!logged().contains("Has a refund"));
    let more = why("One more thing");
    says(&d, SAM, ticket, "tickets reopen", &more, "").await;
    d.find(MAYA, ticket, "One more thing").await;

    let transcript = "tickets transcript";
    let file = d.run(SAM, ticket, transcript, &[]).await;
    assert!(d.file(&file).contains("charged twice"));
    says(&d, MAYA, ticket, transcript, &[], "can't read").await;
    says(&d, SAM, ticket, "tickets delete", &[], "is being deleted").await;
    d.gone(ticket).await;
    d.find(SAM, LOG, "**Deleted by:** <@3002>").await;
    let file = d.run(SAM, HELP, transcript, &[first()]).await;
    assert!(d.file(&file).contains("Looking into it"));
    let deleted = [("state", json!("Deleted"))];
    says(&d, SAM, HELP, "tickets list", &deleted, "Ticket 1").await;
    says(&d, SAM, HELP, "tickets list", &[], "No tickets found").await;

    // Everything above is in the stats.
    let command = "tickets stats";
    let stats = says(&d, SAM, HELP, command, &[], "Reopened\n1").await;
    let staff = d.click(SAM, &stats, "Staff").await;
    let sam = "<@3002>: 1 claimed, 0 closed, 1 deleted";
    assert!(text(&staff).contains(sam), "{staff}");
    let options = d.click(SAM, &staff, "Options").await;
    assert!(text(&options).contains("**Other**: 1 opened"), "{options}");
    let tess = [("member", json!(TESS)), ("time", json!("today"))];
    says(&d, SAM, HELP, command, &tess, "Closed\n1").await;
    let wrong = [("time", json!("someday"))];
    says(&d, SAM, HELP, command, &wrong, "Use a time like").await;
    d.finish();
}

#[tokio::test]
async fn staff_can_have_their_own_profile() {
    let d = Discord::start("profiles").await;
    let posted = panel(&d, "Buttons", &[("Other", &[])]).await;
    let profiles = "tickets profiles";
    says(&d, OWNER, HELP, profiles, &[], "Nobody has a profile").await;
    let maya = [("member", json!(MAYA))];
    says(&d, OWNER, HELP, profiles, &maya, "aren't ticket staff").await;
    says(&d, MAYA, HELP, "tickets profile", &[], "Only ticket staff").await;

    let mut card = d.run(SAM, HELP, "tickets profile", &[]).await;
    for (setting, value) in [
        ("Message", "Sam is on it"),
        ("Ticket name", "sam-{ticket.case}"),
    ] {
        let form = d.pick(SAM, &card, "Change a setting", &[setting]).await;
        card = d.submit(SAM, &form, &[(setting, value)]).await;
    }
    let menu = d.pick(SAM, &card, "Change a setting", &["Category"]).await;
    let card = d.pick(SAM, &menu, "Category", &[ARCHIVE]).await;
    assert!(text(&card).contains("<#5004>"), "{card}");
    says(&d, OWNER, HELP, profiles, &[], "<@3002>").await;

    let ticket = open(&d, &posted, "Other").await;
    let greeting = d.find(MAYA, ticket, "Thanks for opening").await;
    d.click(SAM, &greeting, "Claim").await;
    d.find(MAYA, ticket, "Sam is on it").await;
    assert_eq!(d.channel(ticket)["name"], "sam-1");
    assert_eq!(number(&d.channel(ticket)["parent_id"]), ARCHIVE);

    let sam = [("member", json!(SAM))];
    let card = d.run(OWNER, HELP, profiles, &sam).await;
    let sure = d.click(OWNER, &card, "Reset profile").await;
    let gone = d.click(OWNER, &sure, "Remove").await;
    assert!(text(&gone).contains("Profile reset"));
    let settings = d.run(OWNER, HELP, "tickets settings", &[]).await;
    let off = change(&d, &settings, "", "Staff profiles", "").await;
    assert!(text(&off).contains("**Staff profiles:** Off"));
    says(&d, SAM, HELP, "tickets profile", &[], "turned off").await;
    d.finish();
}

#[tokio::test]
async fn trainees_only_do_what_they_may() {
    let d = Discord::start("trainees").await;
    let helpers = HELPERS.to_string();
    let claiming = "Claiming and trainees";
    let settings = [
        ("People", "Trainee roles", helpers.as_str()),
        (claiming, "Support can take over from trainees", ""),
        (claiming, "Support still sees claimed tickets", ""),
    ];
    let posted = panel(&d, "Buttons", &[("Other", &settings)]).await;
    let ticket = open(&d, &posted, "Other").await;
    assert!(d.can(NOAH, VIEW, ticket) && !d.can(NOAH, SEND, ticket));
    let greeting = d.find(NOAH, ticket, "Thanks for opening").await;
    let refused = d.click(NOAH, &greeting, "Claim").await;
    assert!(text(&refused).contains("can't claim"), "{refused}");

    let access = |who: u64| {
        [
            ("trainee", json!(who)),
            ("speak", json!(true)),
            ("claim", json!(true)),
            ("close", json!(false)),
        ]
    };
    let command = "tickets access";
    says(&d, NOAH, ticket, command, &access(NOAH), "can't change").await;
    says(&d, SAM, ticket, command, &access(TESS), "aren't a trainee").await;
    says(&d, SAM, ticket, command, &access(NOAH), "speak, claim").await;
    assert!(d.can(NOAH, SEND, ticket));
    d.click(NOAH, &greeting, "Claim").await;
    d.find(MAYA, ticket, "<@3005> will help you").await;
    d.click(SAM, &greeting, "Claim").await;
    d.find(MAYA, ticket, "<@3002> will help you").await;
    d.finish();
}

#[tokio::test]
async fn quiet_tickets_are_followed_up() {
    let d = Discord::start("timers").await;
    let settings = [
        ("Timers", "Remind the creator after", "1h"),
        ("Timers", "Close automatically after", "2h"),
        ("Timers", "Delete after closing", "1h"),
        ("Timers", "Also delete automatically closed tickets", ""),
        ("Timers", "A new message stops the delete timer", ""),
        ("Timers", "Alert staff after", "10m"),
    ];
    let posted = panel(&d, "Buttons", &[("Other", &settings)]).await;
    let ticket = open(&d, &posted, "Other").await;

    // Maya waits for staff, and then staff wait for Maya.
    d.sql("UPDATE tickets SET waiting_since = waiting_since - 601")
        .await;
    let alert = d.find(SAM, ticket, "Waiting for a reply").await;
    assert_eq!(alert["mention_roles"], json!([SUPPORT.to_string()]));
    d.say(SAM, ticket, "Is it fixed?");
    d.sql("UPDATE tickets SET active_at = active_at - 3601 WHERE waiting_since IS NULL")
        .await;
    d.find(MAYA, ticket, "Do you still need help?").await;
    d.sql("UPDATE tickets SET active_at = active_at - 3601 WHERE reminded = 1")
        .await;
    d.find(SAM, ticket, "closed automatically").await;
    d.find(SAM, ticket, "This ticket will be deleted").await;

    // A message stops the timer, and the next close starts it again.
    d.say(SAM, ticket, "Wait");
    d.find(SAM, ticket, "The delete timer was stopped.").await;
    d.run(SAM, ticket, "tickets reopen", &[]).await;
    d.run(SAM, ticket, "tickets close", &[]).await;
    d.sql("UPDATE tickets SET delete_at = 1 WHERE delete_at IS NOT NULL")
        .await;
    d.gone(ticket).await;
    d.find(SAM, LOG, "Deleted automatically.").await;
    d.finish();
}

#[tokio::test]
async fn open_hours_are_kept() {
    let d = Discord::start("hours").await;
    let settings = d.run(OWNER, HELP, "tickets settings", &[]).await;
    let wrong = change(&d, &settings, "", "Time zone", "Nowhere").await;
    assert!(text(&wrong).contains("don't know that time zone"));
    let right = change(&d, &settings, "", "Time zone", "Pacific/Auckland").await;
    assert!(text(&right).contains("Pacific/Auckland"));

    // Three days away from today, wherever that is.
    let today = jiff::Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::UTC)
        .weekday()
        .to_monday_zero_offset() as usize;
    let days = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    let hours = format!("{} 9:00-10:00", days[(today + 3) % 7]);
    let closed = ("Timers", "Open hours", hours.as_str());
    let strict = ("Timers", "Don't open tickets outside open hours", "");
    let always = ("Timers", "Open hours", "Daily 0:00-0:00");
    let options: [(&str, &[_]); 3] = [
        ("Any", &[always, strict]),
        ("Later", &[closed]),
        ("Strict", &[closed, strict]),
    ];
    let posted = panel(&d, "Buttons", &options).await;
    let refused = d.click(MAYA, &posted, "Strict").await;
    assert!(
        text(&refused).contains("We're closed right now"),
        "{refused}"
    );
    let ticket = open(&d, &posted, "Later").await;
    d.find(MAYA, ticket, "We're closed right now").await;
    says(&d, SAM, ticket, "tickets close", &[], "Ticket closed.").await;
    open(&d, &posted, "Any").await;
    d.finish();
}

#[tokio::test]
async fn every_kind_of_question_works() {
    let d = Discord::start("questions").await;
    let menu = d.run(OWNER, HELP, "tickets forms", &[]).await;
    let form = d.click(OWNER, &menu, "New form").await;
    let mut form = d.submit(OWNER, &form, &[("Name", "All")]).await;
    for (name, kind) in [
        ("Role?", "Pick roles"),
        ("Who?", "Pick members"),
        ("Where?", "Pick channels"),
        ("Sure?", "Yes or no"),
        ("Rules", "Only show text"),
    ] {
        let question = d.click(OWNER, &form, "Add question").await;
        let mut field = d.submit(OWNER, &question, &[("Question", name)]).await;
        field = change(&d, &field, "", "Answer type", kind).await;
        if name == "Rules" {
            field = change(&d, &field, "", "Text to show", "Be nice").await;
        }
        form = d.click(OWNER, &field, "Back").await;
    }
    let settings = [("People", "Form", "All")];
    let posted = panel(&d, "Buttons", &[("Other", &settings)]).await;
    let first = d.click(MAYA, &posted, "Other").await;
    assert!(text(&first).contains("Be nice"));
    for (menu, pick) in [("Role?", HELPERS), ("Who?", NOAH), ("Where?", HELP)] {
        d.pick(MAYA, &first, menu, &[pick]).await;
    }
    d.pick(MAYA, &first, "Sure?", &["Yes"]).await;
    let ticket = opened(&d.click(MAYA, &first, "Continue").await);
    let greeting = d.find(MAYA, ticket, "Thanks for opening").await;
    for words in ["<@&4002>", "<@3005>", "<#5002>", "Yes"] {
        assert!(text(&greeting).contains(words), "no {words} in {greeting}");
    }
    // Only Maya and the staff are pinged, not who Maya picked.
    assert_eq!(greeting["mentions"].as_array().unwrap().len(), 1);
    assert_eq!(greeting["mention_roles"], json!([SUPPORT.to_string()]));
    d.finish();
}

#[tokio::test]
async fn panels_can_be_edited() {
    let d = Discord::start("editor").await;
    let options: [(&str, &[_]); 3] = [("One", &[]), ("Two", &[]), ("Three", &[])];
    let posted = panel(&d, "Buttons", &options).await;
    let mut card = option_card(&d, "Three").await;
    for button in ["Move up", "Move up", "Move down"] {
        card = d.click(OWNER, &card, button).await;
    }
    let form = d.click(OWNER, &card, "Rename").await;
    let question = "Text on the button or dropdown";
    d.submit(OWNER, &form, &[(question, "Third")]).await;
    let mut card = option_card(&d, "One").await;
    for button in ["Remove", "Cancel", "Remove", "Remove"] {
        card = d.click(OWNER, &card, button).await;
    }

    let command = "tickets resend";
    let found = d.suggestions(OWNER, HELP, command, "panel", "he").await;
    let help = [("panel", found[0]["value"].clone())];
    says(&d, OWNER, HELP, command, &help, "up to date").await;
    assert_eq!(buttons(&d.now(&posted).unwrap()), ["Third", "Two"]);
    open(&d, &posted, "Two").await;

    // Removing the panel takes its message away.
    let menu = d.run(OWNER, HELP, "tickets menu", &[]).await;
    let card = d.pick(OWNER, &menu, "Open", &["Help"]).await;
    let sure = d.click(OWNER, &card, "Remove").await;
    let list = d.click(OWNER, &sure, "Remove").await;
    assert!(!text(&list).contains("**Help**"), "{list}");
    assert!(d.now(&posted).is_none());
    d.finish();
}

#[tokio::test]
async fn every_message_can_be_previewed() {
    let d = Discord::start("previews").await;
    panel(&d, "Buttons", &[("Other", &[])]).await;
    let card = option_card(&d, "Other").await;
    let mut card = d.pick(OWNER, &card, "Page", &["Messages"]).await;
    for setting in ["Greeting DM", "Closed DM", "Reopened DM"] {
        card = change(&d, &card, "", setting, "Hi {ticket.author.mention}").await;
    }
    let names = d.choices(&card, "Preview a message");
    assert!(names.len() > 12, "{names:?}");
    for name in names {
        let shown = d.pick(OWNER, &card, "Preview a message", &[&name]).await;
        let shown = text(&shown);
        assert!(!shown.trim().is_empty(), "{name} is empty");
        assert!(!shown.contains("{ticket"), "{name}: {shown}");
    }
    d.finish();
}

#[tokio::test]
async fn creators_get_direct_messages() {
    let d = Discord::start("ticket-dms").await;
    let settings = [
        ("Messages", "Greeting DM", "We got ticket {ticket.case}"),
        ("Messages", "Closed DM", "All done"),
        ("Messages", "Reopened DM", "Open again"),
        ("Closing", "Send the creator the transcript", ""),
    ];
    let posted = panel(&d, "Buttons", &[("Other", &settings)]).await;
    let ticket = open(&d, &posted, "Other").await;
    d.find_dm(MAYA, "We got ticket 1").await;
    d.say(MAYA, ticket, "Please help");
    d.run(SAM, ticket, "tickets close", &[]).await;
    d.find_dm(MAYA, "All done").await;
    let file = d.find_dm(MAYA, "Transcript of ticket 1").await;
    assert!(d.file(&file).contains("Please help"));
    d.run(SAM, ticket, "tickets reopen", &[]).await;
    d.find_dm(MAYA, "Open again").await;
    d.finish();
}

#[tokio::test]
async fn changes_made_by_hand_are_noticed() {
    let d = Discord::start("by-hand").await;
    let archive = ARCHIVE.to_string();
    let billing = [("Where tickets open", "Category", archive.as_str())];
    let options: [(&str, &[_]); 2] = [("Other", &[]), ("Billing", &billing)];
    let posted = panel(&d, "Buttons", &options).await;
    let ticket = open(&d, &posted, "Other").await;
    d.move_channel(ticket, ARCHIVE);
    d.find(MAYA, ticket, "moved to **Billing**").await;
    d.remove_channel(ticket);
    d.find(SAM, LOG, "Its channel was deleted.").await;
    d.finish();
}

#[tokio::test]
async fn ticket_threads_are_looked_after() {
    let d = Discord::start("thread-upkeep").await;
    let help = HELP.to_string();
    let settings = [
        ("Where tickets open", "Use private threads", ""),
        ("Where tickets open", "Thread channel", help.as_str()),
    ];
    let posted = panel(&d, "Buttons", &[("Other", &settings)]).await;
    let card = option_card(&d, "Other").await;
    let card = d.pick(OWNER, &card, "Page", &["Where tickets open"]).await;
    let embeds = card["embeds"].to_string();
    assert!(
        embeds.contains("The thread channel needs changes"),
        "{card}"
    );
    let done = d.click(OWNER, &card, "Fix permissions").await;
    assert!(text(&done).contains("Done."), "{done}");
    let card = option_card(&d, "Other").await;
    assert!(!text(&card).contains("needs changes"), "{card}");

    let ticket = open(&d, &posted, "Other").await;
    d.archive(ticket);
    d.wait("it's open again", |d| {
        d.channel(ticket)["thread_metadata"]["archived"] == false
    })
    .await;
    says(&d, SAM, ticket, "tickets close", &[], "Ticket closed.").await;
    d.run(SAM, ticket, "tickets reopen", &[]).await;
    d.find(MAYA, ticket, "Ticket reopened").await;
    assert_eq!(d.channel(ticket)["thread_metadata"]["locked"], false);
    d.finish();
}
