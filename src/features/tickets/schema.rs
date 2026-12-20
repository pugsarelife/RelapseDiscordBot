//! Every ticket setting. The editor in `menu.rs` and the defaults come from here, so a
//! new setting only needs a line in this file and the code that reads it.

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Kind {
    #[default]
    Global,
    Panel,
    Option,
    Form,
    Field,
    Profile,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Panel => "panel",
            Self::Option => "option",
            Self::Form => "form",
            Self::Field => "field",
            Self::Profile => "profile",
        }
    }

    pub fn parse(name: &str) -> Self {
        [
            Self::Panel,
            Self::Option,
            Self::Form,
            Self::Field,
            Self::Profile,
        ]
        .into_iter()
        .find(|kind| kind.name() == name)
        .unwrap_or_default()
    }

    /// The kind of item inside this one, and how many there can be.
    pub fn child(self) -> Option<(Self, usize)> {
        match self {
            Self::Panel => Some((Self::Option, 20)),
            Self::Form => Some((Self::Field, 5)),
            _ => None,
        }
    }

    pub fn groups(self) -> &'static [Group] {
        match self {
            Self::Global => GLOBAL,
            Self::Panel => PANEL,
            Self::Option => OPTION,
            Self::Form => FORM,
            Self::Field => FIELD,
            Self::Profile => PROFILE,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input {
    Toggle,
    /// Text on one line, with the most characters allowed.
    Line(u16),
    /// A ticket message, with variables.
    Message,
    Roles,
    Category,
    /// A text channel, or a thread in one.
    Log,
    TextChannel,
    /// The shortest and longest time allowed, in seconds. Empty turns it off.
    Time(u64, u64),
    Number(i64, i64),
    /// One of these values, each with a label.
    One(&'static [(&'static str, &'static str)]),
    /// Any of these values, each with a label.
    Many(&'static [(&'static str, &'static str)]),
    Emoji,
    /// A ticket button: label, emoji, color, whether to ask for a reason, whether to show.
    Button,
    Form,
    Hours,
    Timezone,
    /// A select field's choices, one per line.
    Choices,
}

#[derive(Debug)]
pub struct Setting {
    pub key: &'static str,
    pub name: &'static str,
    pub hint: &'static str,
    pub input: Input,
    pub default: &'static str,
}

pub struct Group {
    pub name: &'static str,
    pub settings: &'static [Setting],
}

const fn set(
    key: &'static str,
    name: &'static str,
    input: Input,
    default: &'static str,
    hint: &'static str,
) -> Setting {
    Setting {
        key,
        name,
        hint,
        input,
        default,
    }
}

/// The definition of a setting.
pub fn find(kind: Kind, key: &str) -> Option<&'static Setting> {
    let settings = kind.groups().iter().flat_map(|group| group.settings);
    settings.into_iter().find(|setting| setting.key == key)
}

pub const COLORS: &[(&str, &str)] = &[
    ("blue", "Blue"),
    ("gray", "Gray"),
    ("green", "Green"),
    ("red", "Red"),
];

const PERMISSIONS: &[(&str, &str)] = &[
    ("embed", "Show link previews"),
    ("attach", "Send files"),
    ("react", "Add reactions"),
    ("emoji", "Use emoji from other servers"),
    ("stickers", "Use stickers from other servers"),
    ("voice", "Send voice messages"),
];

const MINUTE: u64 = 60;
const DAYS_30: u64 = 30 * 24 * 60 * MINUTE;
const TIMER: Input = Input::Time(MINUTE, DAYS_30);

const GLOBAL: &[Group] = &[Group {
    name: "Server-wide",
    settings: &[
        set(
            "staff",
            "Ticket staff",
            Input::Roles,
            "",
            "Handle tickets of options without support roles. Empty means your moderators and senior staff.",
        ),
        set(
            "timezone",
            "Time zone",
            Input::Timezone,
            "UTC",
            "For open hours and stats, such as `America/New_York` or `Europe/Berlin`.",
        ),
        set(
            "profiles",
            "Staff profiles",
            Input::Toggle,
            "on",
            "Lets staff use their own claim message, name and category.",
        ),
    ],
}];

pub const DROPDOWN: &str = "dropdown";

const PANEL: &[Group] = &[
    Group {
        name: "Panel",
        settings: &[
            set(
                "channel",
                "Channel",
                Input::TextChannel,
                "",
                "Where members open tickets. Press Post panel after choosing it.",
            ),
            set(
                "mode",
                "Style",
                Input::One(&[("buttons", "Buttons"), (DROPDOWN, "Dropdown")]),
                "buttons",
                "How options are shown.",
            ),
            set(
                "placeholder",
                "Dropdown text",
                Input::Line(150),
                "Choose a topic",
                "Shown on the dropdown before something is picked.",
            ),
            set(
                "message",
                "Panel message",
                Input::Message,
                "{title: Open a ticket}Choose what you need help with and our staff will be with you soon.",
                "What members see above the options.",
            ),
        ],
    },
    Group {
        name: "Tickets",
        settings: &[
            set(
                "category",
                "Category",
                Input::Category,
                "",
                "Where tickets open, unless the option has its own.",
            ),
            set(
                "overflow",
                "Overflow category",
                Input::Category,
                "",
                "Used when the category is full. Discord allows 50 channels in each.",
            ),
            set(
                "ticket_name",
                "Channel name",
                Input::Line(100),
                "ticket-{ticket.case}",
                "Can use variables, like `{ticket.author.name}`.",
            ),
            set(
                "padding",
                "Number length",
                Input::Number(0, 6),
                "0",
                "With 3, ticket 7 becomes 007.",
            ),
            set(
                "limit",
                "Open at once",
                Input::Number(1, 10),
                "1",
                "How many tickets one member can have open on this panel.",
            ),
            set(
                "staff_bypass",
                "Staff ignore the limit",
                Input::Toggle,
                "off",
                "",
            ),
            set(
                "claims",
                "Claiming",
                Input::Toggle,
                "on",
                "Lets one staff member take over a ticket.",
            ),
            set("pin", "Pin the first message", Input::Toggle, "off", ""),
            set(
                "delete_delay",
                "Delete delay",
                Input::Time(0, 5 * MINUTE),
                "5",
                "How long a deleted ticket stays visible.",
            ),
        ],
    },
    Group {
        name: "Log",
        settings: &[
            set(
                "log",
                "Log channel",
                Input::Log,
                "",
                "Closed tickets are posted here with their transcript.",
            ),
            set("log_message", "Log message", Input::Message, LOG, ""),
            set(
                "log_pings",
                "Log message can ping roles",
                Input::Toggle,
                "off",
                "",
            ),
        ],
    },
];

const LOG: &str = "{title: Ticket {ticket.case}}**Type:** {ticket.opened_label}
**Opened by:** {ticket.author.mention} {ticket.opened_at}
{if {ticket.claimer.id}}**Claimed by:** {ticket.claimer.mention}
{/if}{if {ticket.closed_at.raw}}**Closed by:** {ticket.closer.mention} {ticket.closed_at}
**Reason:** {ticket.reason.closed}
**Open for:** {ticket.duration}
{/if}{if {ticket.deleted_at.raw}}**Deleted by:** {ticket.deleter.mention} {ticket.deleted_at}
**Reason:** {ticket.reason.deleted}
{/if}**Rating:** {ticket.rating}{if {ticket.rating.comment}}
**Comment:** {ticket.rating.comment}{/if}{if {ticket.notes}}
**Notes:**
{ticket.notes}{/if}";

const OPTION: &[Group] = &[
    Group {
        name: "Look",
        settings: &[
            set("emoji", "Emoji", Input::Emoji, "", ""),
            set(
                "color",
                "Button color",
                Input::One(COLORS),
                "blue",
                "Used when the panel shows buttons.",
            ),
            set(
                "description",
                "Dropdown description",
                Input::Line(100),
                "",
                "Used when the panel shows a dropdown.",
            ),
            set(
                "enabled",
                "Available",
                Input::Toggle,
                "on",
                "When off, members can see the option but not use it.",
            ),
        ],
    },
    Group {
        name: "Where tickets open",
        settings: &[
            set(
                "category",
                "Category",
                Input::Category,
                "",
                "Empty uses the panel's.",
            ),
            set(
                "claim_category",
                "Category when claimed",
                Input::Category,
                "",
                "",
            ),
            set(
                "close_category",
                "Category when closed",
                Input::Category,
                "",
                "",
            ),
            set(
                "ticket_name",
                "Channel name",
                Input::Line(100),
                "",
                "Empty uses the panel's.",
            ),
            set(
                "claim_name",
                "Name when claimed",
                Input::Line(100),
                "",
                "Such as `{ticket.claimer.name}-{ticket.case}`. Empty keeps the name.",
            ),
            set(
                "close_name",
                "Name when closed",
                Input::Line(100),
                "",
                "Such as `closed-{ticket.case}`. Empty keeps the name.",
            ),
            set(
                "threads",
                "Use private threads",
                Input::Toggle,
                "off",
                "Opens tickets as threads in one channel. Categories and channel permissions don't apply.",
            ),
            set(
                "thread_channel",
                "Thread channel",
                Input::TextChannel,
                "",
                "Where the threads are made.",
            ),
        ],
    },
    Group {
        name: "People",
        settings: &[
            set(
                "support",
                "Support roles",
                Input::Roles,
                "",
                "Handle these tickets. Empty means the server's ticket staff.",
            ),
            set(
                "trainees",
                "Trainee roles",
                Input::Roles,
                "",
                "Can see these tickets, with only the rights you turn on.",
            ),
            set(
                "required",
                "Required roles",
                Input::Roles,
                "",
                "Who can open these tickets. Empty means everyone.",
            ),
            set(
                "require_all",
                "Every required role is needed",
                Input::Toggle,
                "off",
                "When off, any one of them is enough.",
            ),
            set(
                "creator_perms",
                "The creator can also",
                Input::Many(PERMISSIONS),
                "embed attach",
                "",
            ),
            set(
                "support_perms",
                "Support can also",
                Input::Many(PERMISSIONS),
                "embed attach",
                "",
            ),
            set(
                "trainee_perms",
                "Trainees can also",
                Input::Many(PERMISSIONS),
                "",
                "",
            ),
            set(
                "form",
                "Form",
                Input::Form,
                "",
                "Questions to answer first. Make forms with `/tickets forms`.",
            ),
        ],
    },
    Group {
        name: "Claiming and trainees",
        settings: &[
            set(
                "claim_visible",
                "Support still sees claimed tickets",
                Input::Toggle,
                "off",
                "",
            ),
            set(
                "claim_speak",
                "Support can write in claimed tickets",
                Input::Toggle,
                "off",
                "Needs the setting above.",
            ),
            set(
                "takeover",
                "Support can take over from trainees",
                Input::Toggle,
                "off",
                "",
            ),
            set("trainee_claim", "Trainees can claim", Input::Toggle, "off", ""),
            set("trainee_close", "Trainees can close", Input::Toggle, "off", ""),
            set("trainee_speak", "Trainees can write", Input::Toggle, "off", ""),
            set(
                "trainee_visible",
                "Trainees still see claimed tickets",
                Input::Toggle,
                "on",
                "",
            ),
        ],
    },
    Group {
        name: "Closing",
        settings: &[
            set(
                "creator_can_close",
                "The creator can close",
                Input::Toggle,
                "on",
                "",
            ),
            set(
                "creator_visible",
                "The creator still sees it when closed",
                Input::Toggle,
                "off",
                "They can read it but not write.",
            ),
            set(
                "keep_greeting",
                "Keep the first message when closed",
                Input::Toggle,
                "on",
                "When off, it's replaced by the close message.",
            ),
            set(
                "close_on_leave",
                "Close when the creator leaves",
                Input::Toggle,
                "off",
                "",
            ),
            set(
                "dm_transcript",
                "Send the creator the transcript",
                Input::Toggle,
                "off",
                "Sent as a direct message when the ticket closes.",
            ),
            set(
                "rating",
                "Ask for a rating",
                Input::Toggle,
                "off",
                "Sent as a direct message the first time a ticket closes.",
            ),
            set("rating_emoji", "Rating emoji", Input::Emoji, "⭐", ""),
            set(
                "rating_color",
                "Rating button color",
                Input::One(COLORS),
                "gray",
                "",
            ),
        ],
    },
    Group {
        name: "Timers",
        settings: &[
            set(
                "inactivity",
                "Remind the creator after",
                TIMER,
                "",
                "Counts from the last message, while staff wait for the creator.",
            ),
            set(
                "auto_close",
                "Close automatically after",
                TIMER,
                "",
                "Counts from the last message, while staff wait for the creator.",
            ),
            set(
                "auto_delete",
                "Delete after closing",
                Input::Time(0, DAYS_30),
                "",
                "Use `0s` to delete right away.",
            ),
            set(
                "auto_delete_auto",
                "Also delete automatically closed tickets",
                Input::Toggle,
                "off",
                "",
            ),
            set(
                "delete_cancel",
                "A new message stops the delete timer",
                Input::Toggle,
                "off",
                "",
            ),
            set(
                "staff_reply",
                "Alert staff after",
                Input::Time(2 * MINUTE, DAYS_30),
                "",
                "When the creator has waited this long for a reply.",
            ),
            set(
                "staff_reply_once",
                "Alert only once per ticket",
                Input::Toggle,
                "off",
                "",
            ),
            set(
                "hours",
                "Open hours",
                Input::Hours,
                "",
                "A line each, like `Mon-Fri 9:00-17:00`. Empty means always open.",
            ),
            set(
                "hours_strict",
                "Don't open tickets outside open hours",
                Input::Toggle,
                "off",
                "When off, they open with a notice.",
            ),
        ],
    },
    Group {
        name: "Messages",
        settings: &[
            set("greeting", "Greeting", Input::Message, GREETING, ""),
            set(
                "greeting_dm",
                "Greeting DM",
                Input::Message,
                "",
                "Empty sends nothing.",
            ),
            set(
                "claim",
                "Claimed",
                Input::Message,
                "{ticket.claimer.mention} will help you with this ticket.",
                "",
            ),
            set(
                "move",
                "Moved",
                Input::Message,
                "This ticket was moved to **{ticket.option.label}**.{if {ticket.reason.migrated}}
**Reason:** {ticket.reason.migrated}{/if}",
                "",
            ),
            set("close", "Closed", Input::Message, CLOSE, ""),
            set(
                "close_dm",
                "Closed DM",
                Input::Message,
                "",
                "Empty sends nothing.",
            ),
            set(
                "close_request",
                "Close request",
                Input::Message,
                "{title: Can we close this ticket?}{ticket.requester.mention} asked to close it.{if {ticket.reason.requested}}
**Reason:** {ticket.reason.requested}{/if}{if {ticket.closes_at.raw}}
-# It closes {ticket.closes_at} unless you reply.{/if}",
                "",
            ),
            set(
                "reopen",
                "Reopened",
                Input::Message,
                "{title: Ticket reopened}{ticket.reopener.mention} reopened this ticket.{if {ticket.reason.reopened}}
**Reason:** {ticket.reason.reopened}{/if}",
                "",
            ),
            set(
                "reopen_dm",
                "Reopened DM",
                Input::Message,
                "",
                "Empty sends nothing.",
            ),
            set(
                "rating_message",
                "Rating",
                Input::Message,
                "{title: How did we do?}Rate the help you got in ticket {ticket.case} in **{server.name}**.",
                "",
            ),
            set(
                "required_message",
                "Missing a required role",
                Input::Message,
                "You need {if {ticket.option.required_roles.mode} == All}all{else}one{/if} of these roles to open this ticket: {ticket.option.required_roles.mentions}",
                "",
            ),
            set(
                "inactivity_message",
                "Reminder for the creator",
                Input::Message,
                "{text: {ticket.author.mention}}Do you still need help? We haven't heard from you since {ticket.active_at}.",
                "",
            ),
            set(
                "auto_close_message",
                "Closed automatically",
                Input::Message,
                CLOSE,
                "",
            ),
            set(
                "auto_delete_message",
                "Delete timer started",
                Input::Message,
                "This ticket will be deleted {ticket.auto_delete_at}.",
                "",
            ),
            set(
                "staff_reply_message",
                "Alert for staff",
                Input::Message,
                "{text: {ticket.staff_alert.mentions}}{title: Waiting for a reply}{ticket.author.mention} has been waiting since {ticket.awaiting_staff_since}.",
                "",
            ),
            set(
                "hours_message",
                "Outside open hours",
                Input::Message,
                "{title: We're closed right now}We'll be back {ticket.hours.opens}.
-# Open hours: {ticket.hours}",
                "",
            ),
            set(
                "role_pings",
                "Messages that can ping roles",
                Input::Many(&[
                    ("greeting", "Greeting"),
                    ("claim", "Claimed"),
                    ("move", "Moved"),
                    ("close", "Closed"),
                    ("reopen", "Reopened"),
                    ("inactivity_message", "Reminder for the creator"),
                    ("auto_close_message", "Closed automatically"),
                    ("staff_reply_message", "Alert for staff"),
                    ("hours_message", "Outside open hours"),
                ]),
                "greeting staff_reply_message",
                "",
            ),
        ],
    },
    Group {
        name: "Ticket buttons",
        settings: &[
            set(
                "button_close",
                "Close",
                Input::Button,
                "Close|🔒|red|yes|yes",
                "",
            ),
            set(
                "button_claim",
                "Claim",
                Input::Button,
                "Claim|🙋|green|no|yes",
                "",
            ),
            set(
                "button_reopen",
                "Reopen",
                Input::Button,
                "Reopen|🔓|green|no|yes",
                "",
            ),
            set(
                "button_delete",
                "Delete",
                Input::Button,
                "Delete|🗑️|red|no|yes",
                "It always asks to confirm.",
            ),
            set(
                "button_keep",
                "Keep open",
                Input::Button,
                "Keep open||gray|no|yes",
                "Shown when staff ask to close a ticket.",
            ),
            set(
                "button_move",
                "Move",
                Input::Button,
                "Move||gray|no|no",
                "Hidden until you show it.",
            ),
            set(
                "button_access",
                "Access",
                Input::Button,
                "Access||gray|no|no",
                "Hidden until you show it.",
            ),
        ],
    },
];

const GREETING: &str = "{text: {ticket.author.mention} {ticket.staff.mentions}}{title: {ticket.option.label}}Thanks for opening a ticket. Tell us what you need and our staff will reply soon.{if {ticket.form.answers}}

{ticket.form.answers}{/if}";

const CLOSE: &str = "{title: Ticket closed}{if {ticket.closed_automatically}}This ticket was closed automatically.{else}{ticket.closer.mention} closed this ticket.{/if}{if {ticket.reason.closed}}
**Reason:** {ticket.reason.closed}{/if}";

const FORM: &[Group] = &[Group {
    name: "Form",
    settings: &[
        set(
            "title",
            "Title",
            Input::Line(45),
            "",
            "Shown above the questions. Empty uses the form's name.",
        ),
        set(
            "enabled",
            "Available",
            Input::Toggle,
            "on",
            "When off, options with this form can't be used.",
        ),
    ],
}];

/// Fields answered in a menu instead of by typing.
pub const PICKERS: &[&str] = &["checkbox", "select", "role", "user", "channel"];

const FIELD: &[Group] = &[Group {
    name: "Question",
    settings: &[
        set(
            "type",
            "Answer type",
            Input::One(&[
                ("short", "Short text"),
                ("long", "Long text"),
                ("checkbox", "Yes or no"),
                ("select", "Pick from a list"),
                ("role", "Pick roles"),
                ("user", "Pick members"),
                ("channel", "Pick channels"),
                ("display", "Only show text"),
            ]),
            "short",
            "",
        ),
        set("required", "Required", Input::Toggle, "on", ""),
        set(
            "placeholder",
            "Placeholder",
            Input::Line(100),
            "",
            "Shown before something is entered.",
        ),
        set(
            "min",
            "Fewest characters or picks",
            Input::Number(0, 4000),
            "0",
            "",
        ),
        set(
            "max",
            "Most characters or picks",
            Input::Number(0, 4000),
            "0",
            "0 means 1000 characters, or 1 pick.",
        ),
        set(
            "choices",
            "Choices",
            Input::Choices,
            "",
            "For picking from a list. Up to 25 lines, like `Billing | Payments and refunds`.",
        ),
        set(
            "text",
            "Text to show",
            Input::Message,
            "",
            "For a question that only shows text.",
        ),
        set(
            "key",
            "Variable name",
            Input::Line(30),
            "",
            "Used as `{ticket.form.field.NAME}`. Empty uses the question's number, from 1.",
        ),
    ],
}];

const PROFILE: &[Group] = &[Group {
    name: "When you claim a ticket",
    settings: &[
        set(
            "claim",
            "Message",
            Input::Message,
            "",
            "Replaces the option's claim message.",
        ),
        set(
            "claim_name",
            "Ticket name",
            Input::Line(100),
            "",
            "Such as `{ticket.claimer.name}-{ticket.case}`.",
        ),
        set("claim_category", "Category", Input::Category, "", ""),
    ],
}];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_editor_can_show_every_setting() {
        for kind in [
            Kind::Global,
            Kind::Panel,
            Kind::Option,
            Kind::Form,
            Kind::Field,
            Kind::Profile,
        ] {
            let mut keys = std::collections::HashSet::new();
            assert!(kind.groups().len() <= 25);
            for group in kind.groups() {
                // Discord shows at most 25 entries in a menu.
                assert!(group.settings.len() <= 25, "{}", group.name);
                for setting in group.settings {
                    assert!(keys.insert(setting.key), "{} twice", setting.key);
                    assert!(setting.hint.chars().count() <= 100 || kind == Kind::Global);
                }
            }
            assert_eq!(Kind::parse(kind.name()), kind);
        }
    }
}
