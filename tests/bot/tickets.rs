//! Tickets from start to end, the way people use them.

use serde_json::{Value, json};

use crate::discord::*;

/// A page of the editor, a setting on it and its new value.
pub type Change<'a> = (&'a str, &'a str, &'a str);

/// Opens a page of the editor and changes a setting. Returns the page.
pub async fn change(d: &Discord, card: &Value, page: &str, setting: &str, value: &str) -> Value {
    let mut card = card.clone();
    if !page.is_empty() {
        card = d.pick(OWNER, &card, "Page", &[page]).await;
    }
    let next = d.pick(OWNER, &card, "Change a setting", &[setting]).await;
    if value.is_empty() {
        // Switches change right away.
        next
    } else if next["title"].is_string() {
        let question: String = setting.chars().take(45).collect();
        d.submit(OWNER, &next, &[(&question, value)]).await
    } else {
        d.pick(OWNER, &next, setting, &[value]).await
    }
}

/// Makes a panel in #help, with the settings of its options. Returns the posted panel.
pub async fn panel(d: &Discord, style: &str, options: &[(&str, &[Change<'_>])]) -> Value {
    let menu = d.run(OWNER, HELP, "tickets menu", &[]).await;
    let form = d.click(OWNER, &menu, "New panel").await;
    let panel = d.submit(OWNER, &form, &[("Name", "Help")]).await;
    let panel = change(d, &panel, "Panel", "Channel", &HELP.to_string()).await;
    let panel = change(d, &panel, "Panel", "Style", style).await;
    let panel = change(d, &panel, "Tickets", "Category", &TICKETS.to_string()).await;
    let panel = change(d, &panel, "Tickets", "Delete delay", "0s").await;
    let panel = change(d, &panel, "Log", "Log channel", &LOG.to_string()).await;
    let mut panel = d.pick(OWNER, &panel, "Page", &["Panel"]).await;
    for (name, settings) in options {
        let form = d.click(OWNER, &panel, "Add option").await;
        let question = "Text on the button or dropdown";
        let mut option = d.submit(OWNER, &form, &[(question, name)]).await;
        let support = SUPPORT.to_string();
        option = change(d, &option, "People", "Support roles", &support).await;
        for (page, setting, value) in *settings {
            option = change(d, &option, page, setting, value).await;
        }
        panel = d.click(OWNER, &option, "Back").await;
    }
    let answer = d.click(OWNER, &panel, "Post panel").await;
    assert!(text(&answer).contains("up to date"), "{answer}");
    d.find(MAYA, HELP, "Open a ticket").await
}

/// The ticket channel in an answer like "Your ticket is open: <#123>".
pub fn opened(answer: &Value) -> u64 {
    let text = text(answer);
    let id = text
        .split("<#")
        .nth(1)
        .and_then(|rest| rest.split('>').next());
    id.and_then(|id| id.parse().ok())
        .unwrap_or_else(|| panic!("no ticket was opened: {text}"))
}

#[tokio::test]
async fn a_ticket_with_a_form_is_handled_and_rated() {
    let d = Discord::start("form").await;

    let menu = d.run(OWNER, HELP, "tickets forms", &[]).await;
    let name = d.click(OWNER, &menu, "New form").await;
    let mut form = d.submit(OWNER, &name, &[("Name", "Order")]).await;
    for (name, kind) in [
        ("Product", "Pick from a list"),
        ("What happened?", "Long text"),
    ] {
        let question = d.click(OWNER, &form, "Add question").await;
        let mut field = d.submit(OWNER, &question, &[("Question", name)]).await;
        field = change(&d, &field, "", "Answer type", kind).await;
        if name == "Product" {
            field = change(&d, &field, "", "Choices", "Bot | Our bot\nWebsite").await;
        }
        form = d.click(OWNER, &field, "Back").await;
    }
    let settings = [
        ("People", "Form", "Order"),
        ("Closing", "Ask for a rating", ""),
    ];
    let posted = panel(&d, "Buttons", &[("Billing", &settings)]).await;

    // Maya answers the questions.
    let first = d.click(MAYA, &posted, "Billing").await;
    let refused = d.click(MAYA, &first, "Continue").await;
    assert!(text(&refused).contains("Answer **Product** first."));
    d.pick(MAYA, &first, "Product", &["Website"]).await;
    let questions = d.click(MAYA, &first, "Continue").await;
    let answers = [("What happened?", "It won't load <@3005>")];
    let ticket = opened(&d.submit(MAYA, &questions, &answers).await);

    let channel = d.channel(ticket);
    assert_eq!(channel["name"], "ticket-1");
    assert_eq!(number(&channel["parent_id"]), TICKETS);
    for (person, sees) in [(MAYA, true), (SAM, true), (TESS, true), (NOAH, false)] {
        assert_eq!(d.can(person, VIEW, ticket), sees, "{person}");
    }
    let greeting = d.find(MAYA, ticket, "Thanks for opening a ticket").await;
    assert!(text(&greeting).contains("Website") && text(&greeting).contains("It won't load"));
    assert_eq!(buttons(&greeting), ["Close", "Claim"]);
    assert_eq!(greeting["mentions"].as_array().map(Vec::len), Some(1));
    assert_eq!(greeting["mention_roles"], json!([SUPPORT.to_string()]));

    // Only staff can claim, and then the rest of them stop seeing it.
    let refused = d.click(MAYA, &greeting, "Claim").await;
    assert!(text(&refused).contains("can't claim"), "{refused}");
    d.click(SAM, &greeting, "Claim").await;
    d.find(MAYA, ticket, "will help you").await;
    assert!(d.can(SAM, SEND, ticket) && !d.can(TESS, VIEW, ticket));
    assert_eq!(buttons(&d.now(&greeting).unwrap()), ["Close"]);

    d.say(MAYA, ticket, "I <b>still</b> need help");
    d.say(SAM, ticket, "Fixed now");
    let reason = d.click(MAYA, &greeting, "Close").await;
    let closed = d.submit(MAYA, &reason, &[("Reason", "Solved")]).await;
    assert_eq!(text(&closed), "Ticket closed.");
    assert!(!d.can(MAYA, VIEW, ticket) && d.can(SAM, VIEW, ticket));

    let log = d.find(SAM, LOG, "Solved").await;
    let page = d.file(&log);
    assert!(page.contains("I &lt;b&gt;still&lt;/b&gt; need help") && page.contains("Fixed now"));

    // The rating is in a direct message, and ends up in the log.
    let ask = d.find_dm(MAYA, "How did we do?").await;
    let comment = d.click(MAYA, &ask, "4").await;
    let thanks = d
        .submit(MAYA, &comment, &[("Anything to add?", "Quick!")])
        .await;
    assert!(text(&thanks).contains("Thanks for your rating"));
    assert!(buttons(&thanks).is_empty());
    let rated = d.find(SAM, LOG, "Quick!").await;
    assert_eq!(id(&rated), id(&log), "the log message is updated");
    assert_eq!(d.file(&rated), page, "it keeps the transcript");

    let message = d.find(SAM, ticket, "closed this ticket").await;
    let sure = d.click(SAM, &message, "Delete").await;
    d.click(SAM, &sure, "Delete").await;
    d.gone(ticket).await;
    d.find(SAM, LOG, "**Deleted by:** <@3002>").await;
    d.finish();
}

#[tokio::test]
async fn people_only_get_what_they_are_allowed() {
    let d = Discord::start("allowed").await;
    let helpers = HELPERS.to_string();
    let vip = [("People", "Required roles", helpers.as_str())];
    let off = [("Look", "Available", "")];
    let options: [(&str, &[_]); 3] = [("Other", &[]), ("Helpers", &vip), ("Closed", &off)];
    let posted = panel(&d, "Buttons", &options).await;

    assert_eq!(buttons(&posted), ["Other", "Helpers"]);
    let refused = d.click(MAYA, &posted, "Helpers").await;
    assert!(text(&refused).contains("You need one of these roles"));
    let refused = d.run(MAYA, HELP, "tickets menu", &[]).await;
    assert!(text(&refused).contains("Only administrators"));

    let ticket = opened(&d.click(MAYA, &posted, "Other").await);
    let refused = d.click(MAYA, &posted, "Other").await;
    assert_eq!(text(&refused), "You already have an open ticket.");
    let refused = d.run(MAYA, ticket, "tickets delete", &[]).await;
    assert!(text(&refused).contains("can't delete"), "{refused}");

    // Noah is let in and out again.
    let noah = [("member", json!(NOAH))];
    d.run(SAM, ticket, "tickets allow", &noah).await;
    assert!(d.can(NOAH, SEND, ticket));
    d.run(SAM, ticket, "tickets deny", &noah).await;
    assert!(!d.can(NOAH, VIEW, ticket));

    d.run(OWNER, HELP, "tickets blacklist", &noah).await;
    let refused = d.click(NOAH, &posted, "Helpers").await;
    assert_eq!(text(&refused), "You can't open tickets in this server.");
    d.finish();
}

#[tokio::test]
async fn buttons_still_work_after_a_restart() {
    let mut d = Discord::start("restart").await;
    let archive = ARCHIVE.to_string();
    let settings = [
        (
            "Where tickets open",
            "Category when closed",
            archive.as_str(),
        ),
        (
            "Where tickets open",
            "Name when closed",
            "closed-{ticket.case}",
        ),
        ("Closing", "Ask for a rating", ""),
    ];
    let posted = panel(&d, "Buttons", &[("Other", &settings)]).await;
    d.turn_off_dms(MAYA);
    let ticket = opened(&d.click(MAYA, &posted, "Other").await);
    d.restart_bot().await;

    let greeting = d.find(MAYA, ticket, "Thanks for opening").await;
    let reason = d.click(SAM, &greeting, "Close").await;
    let closed = d.submit(SAM, &reason, &[]).await;
    assert_eq!(text(&closed), "Ticket closed.");
    let channel = d.channel(ticket);
    assert_eq!(number(&channel["parent_id"]), ARCHIVE);
    assert_eq!(channel["name"], "closed-1");
    assert!(buttons(&d.now(&greeting).unwrap()).is_empty());

    d.restart_bot().await;
    let message = d.find(SAM, ticket, "closed this ticket").await;
    d.click(SAM, &message, "Reopen").await;
    let reopened = d.find(MAYA, ticket, "Ticket reopened").await;
    assert_eq!(buttons(&reopened), ["Close", "Claim"]);
    assert_eq!(number(&d.channel(ticket)["parent_id"]), TICKETS);
    assert!(d.can(MAYA, SEND, ticket));
    d.finish();
}

#[tokio::test]
async fn the_creator_decides_on_a_close_request() {
    let d = Discord::start("request").await;
    let leave = [("Closing", "Close when the creator leaves", "")];
    let posted = panel(&d, "Buttons", &[("Other", &leave)]).await;
    let ticket = opened(&d.click(MAYA, &posted, "Other").await);

    let why = [("reason", json!("All done?"))];
    d.run(SAM, ticket, "tickets closerequest", &why).await;
    let request = d.find(MAYA, ticket, "All done?").await;
    let refused = d.click(SAM, &request, "Close").await;
    assert!(text(&refused).contains("Only the creator"));
    d.click(MAYA, &request, "Keep open").await;
    assert!(d.now(&request).is_none());

    // A new request replaces the old one.
    d.run(SAM, ticket, "tickets closerequest", &why).await;
    let old = d.find(MAYA, ticket, "All done?").await;
    d.run(SAM, ticket, "tickets closerequest", &why).await;
    assert!(d.now(&old).is_none());
    let request = d.find(MAYA, ticket, "All done?").await;
    d.click(MAYA, &request, "Close").await;
    d.find(SAM, LOG, "All done?").await;

    // Without an answer it closes by itself.
    let ticket = opened(&d.click(MAYA, &posted, "Other").await);
    let soon = [("time", json!("1s"))];
    d.run(SAM, ticket, "tickets closerequest", &soon).await;
    d.find(SAM, ticket, "closed automatically").await;

    // Someone who leaves has their ticket closed.
    let ticket = opened(&d.click(NOAH, &posted, "Other").await);
    d.leave(NOAH);
    d.find(SAM, ticket, "closed automatically").await;
    d.finish();
}

#[tokio::test]
async fn a_dropdown_ticket_can_move() {
    let d = Discord::start("dropdown").await;
    let archive = ARCHIVE.to_string();
    let billing = [("Where tickets open", "Category", archive.as_str())];
    let options: [(&str, &[_]); 2] = [("Other", &[]), ("Billing", &billing)];
    let posted = panel(&d, "Dropdown", &options).await;

    let topic = "Choose a topic";
    let ticket = opened(&d.pick(MAYA, &posted, topic, &["Other"]).await);
    let again = d.pick(MAYA, &posted, topic, &["Other"]).await;
    assert_eq!(text(&again), "You already have an open ticket.");

    let command = "tickets move";
    let found = d.suggestions(SAM, ticket, command, "option", "bill").await;
    assert_eq!(found.len(), 1);
    let to = [("option", found[0]["value"].clone())];
    d.run(SAM, ticket, command, &to).await;
    d.find(MAYA, ticket, "moved to **Billing**").await;
    assert_eq!(number(&d.channel(ticket)["parent_id"]), ARCHIVE);
    d.finish();
}

#[tokio::test]
async fn staff_can_move_and_share_with_buttons() {
    let d = Discord::start("buttons").await;
    let rating = [("Closing", "Ask for a rating", "")];
    let options: [(&str, &[_]); 2] = [("Other", &rating), ("Billing", &rating)];
    let posted = panel(&d, "Buttons", &options).await;

    // These two buttons are hidden until an administrator shows them.
    let menu = d.run(OWNER, HELP, "tickets menu", &[]).await;
    let card = d.pick(OWNER, &menu, "Open", &["Help"]).await;
    let mut card = d.pick(OWNER, &card, "Open an option", &["Other"]).await;
    for button in ["Move", "Access"] {
        card = d.pick(OWNER, &card, "Page", &["Ticket buttons"]).await;
        let form = d.pick(OWNER, &card, "Change a setting", &[button]).await;
        let shown = [("Show it: yes or no", "yes")];
        card = d.submit(OWNER, &form, &shown).await;
    }

    let ticket = opened(&d.click(MAYA, &posted, "Other").await);
    let greeting = d.find(MAYA, ticket, "Thanks for opening").await;
    assert_eq!(buttons(&greeting), ["Close", "Claim", "Move", "Access"]);
    let refused = d.click(MAYA, &greeting, "Access").await;
    assert_eq!(text(&refused), "You can't change this ticket.");

    let access = d.click(SAM, &greeting, "Access").await;
    d.pick(SAM, &access, "Members", &[NOAH]).await;
    assert!(d.can(NOAH, SEND, ticket));
    d.pick(SAM, &access, "Members", &[0; 0]).await;
    assert!(!d.can(NOAH, VIEW, ticket));
    d.pick(SAM, &access, "Roles", &[HELPERS]).await;
    assert!(d.can(NOAH, SEND, ticket));

    let menu = d.click(SAM, &greeting, "Move").await;
    d.pick(SAM, &menu, "Move to", &["Billing"]).await;
    d.find(MAYA, ticket, "moved to **Billing**").await;

    // Two people helped, so the creator is asked who did the most.
    d.say(SAM, ticket, "Hello");
    let reason = d.click(TESS, &greeting, "Close").await;
    d.submit(TESS, &reason, &[]).await;
    let ask = d.find_dm(MAYA, "How did we do?").await;
    let comment = d.click(MAYA, &ask, "5").await;
    let who = d.submit(MAYA, &comment, &[]).await;
    assert!(text(&who).contains("Who helped you most?"), "{who}");
    let thanks = d.pick(MAYA, &who, "Staff member", &["sam"]).await;
    assert_eq!(text(&thanks).trim(), "Thanks for your rating");
    d.finish();
}

#[tokio::test]
async fn tickets_can_be_private_threads() {
    let d = Discord::start("threads").await;
    let help = HELP.to_string();
    let settings = [
        ("Where tickets open", "Use private threads", ""),
        ("Where tickets open", "Thread channel", help.as_str()),
    ];
    let posted = panel(&d, "Buttons", &[("Other", &settings)]).await;
    let ticket = opened(&d.click(MAYA, &posted, "Other").await);
    assert_eq!(d.channel(ticket)["type"], 12);
    assert!(d.can(MAYA, VIEW, ticket) && d.can(SAM, VIEW, ticket));
    assert!(!d.can(NOAH, VIEW, ticket));

    let greeting = d.find(MAYA, ticket, "Thanks for opening").await;
    let reason = d.click(MAYA, &greeting, "Close").await;
    d.submit(MAYA, &reason, &[]).await;
    assert!(!d.can(MAYA, VIEW, ticket));
    assert_eq!(d.channel(ticket)["thread_metadata"]["locked"], true);
    assert!(!d.has_dms(MAYA));
    d.finish();
}
