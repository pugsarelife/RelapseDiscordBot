//! Who may do what in a ticket, and who can see its channel.

use poise::serenity_prelude as serenity;
use serenity::{PermissionOverwrite, PermissionOverwriteType as Who, Permissions, RoleId, UserId};

use super::store::{Config, Item, Ticket};
use crate::ranks::{Rank, Standing};
use crate::settings::{MODERATORS, SENIORS, Settings};

/// The role someone has in a ticket. Earlier ones win when several apply.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Part {
    Support,
    Trainee,
    Staff,
    None,
}

/// The roles that handle an option's tickets.
#[derive(Debug, Default)]
pub struct Team {
    pub support: Vec<RoleId>,
    pub trainees: Vec<RoleId>,
    pub staff: Vec<RoleId>,
}

impl Team {
    pub fn of(config: &Config, settings: &Settings, option: Option<&Item>) -> Self {
        let mut staff = config.global.roles("staff");
        if staff.is_empty() {
            staff = settings.roles(MODERATORS);
            staff.extend(settings.roles(SENIORS));
        }
        let roles = |key| option.map(|option| option.roles(key)).unwrap_or_default();
        Self {
            support: roles("support"),
            trainees: roles("trainees"),
            staff,
        }
    }

    /// The support roles, or the server's ticket staff if the option has none.
    pub fn handlers(&self) -> &[RoleId] {
        if self.support.is_empty() {
            &self.staff
        } else {
            &self.support
        }
    }

    fn part(&self, roles: &[RoleId]) -> Part {
        let has = |list: &[RoleId]| list.iter().any(|role| roles.contains(role));
        if has(&self.support) {
            Part::Support
        } else if has(&self.trainees) {
            Part::Trainee
        } else if has(&self.staff) {
            Part::Staff
        } else {
            Part::None
        }
    }
}

/// Someone looking at a ticket.
#[derive(Clone, Copy, Debug)]
pub struct Viewer {
    pub id: UserId,
    pub is_admin: bool,
    pub part: Part,
    /// Whether the ticket's option has no support roles, so staff handle it.
    staff_handle: bool,
}

impl Viewer {
    pub fn new(team: &Team, standing: Standing, member: &serenity::Member) -> Self {
        Self {
            id: member.user.id,
            is_admin: standing.rank >= Rank::Admin,
            part: team.part(&member.roles),
            staff_handle: team.support.is_empty(),
        }
    }

    fn is_handler(&self) -> bool {
        self.part == Part::Support || (self.part == Part::Staff && self.staff_handle)
    }

    fn is_claimer(&self, ticket: &Ticket) -> bool {
        ticket.claimer() == Some(self.id)
    }

    fn trainee_may(&self, ticket: &Ticket, option: &Item, what: &str) -> bool {
        self.part == Part::Trainee
            && (option.is_on(&format!("trainee_{what}")) || ticket.trainee_can(self.id, what))
    }

    /// Whether they work on this kind of ticket at all.
    pub fn is_team(&self) -> bool {
        self.is_admin || self.part != Part::None
    }

    pub fn may_claim(&self, ticket: &Ticket, option: &Item) -> bool {
        let is_free = ticket.claimer().is_none()
            || (option.is_on("takeover") && ticket.claimed_by_trainee && self.is_handler());
        self.id != ticket.author()
            && !self.is_claimer(ticket)
            && is_free
            && (self.is_admin || self.is_handler() || self.trainee_may(ticket, option, "claim"))
    }

    pub fn may_close(&self, ticket: &Ticket, option: &Item) -> bool {
        (self.id == ticket.author() && option.is_on("creator_can_close"))
            || self.may_manage(ticket)
            || self.is_claimer(ticket)
            || (ticket.claimer().is_none() && self.trainee_may(ticket, option, "close"))
    }

    /// Delete, reopen, move, rename and change who has access.
    pub fn may_manage(&self, ticket: &Ticket) -> bool {
        self.is_admin
            || (self.is_claimer(ticket) && !ticket.claimed_by_trainee)
            || (ticket.claimer().is_none() && self.is_handler())
    }

    /// Staff notes, which the creator must never see, even as an administrator.
    pub fn may_read_notes(&self, ticket: &Ticket) -> bool {
        self.id != ticket.author() && (self.is_team() || self.is_claimer(ticket))
    }

    pub fn may_read_transcript(&self, ticket: &Ticket) -> bool {
        let is_staff = matches!(self.part, Part::Support | Part::Staff);
        self.id != ticket.author() && (self.is_admin || is_staff || self.is_claimer(ticket))
    }

    pub fn may_edit_reasons(&self, ticket: &Ticket) -> bool {
        let is_staff = matches!(self.part, Part::Support | Part::Staff);
        self.is_admin
            || self.is_claimer(ticket)
            || (is_staff && (ticket.claimer().is_none() || ticket.claimed_by_trainee))
    }
}

const VIEW: Permissions = Permissions::VIEW_CHANNEL.union(Permissions::READ_MESSAGE_HISTORY);
const TALK: Permissions = VIEW.union(Permissions::SEND_MESSAGES);

/// What the bot needs in a ticket channel. Only permissions it was invited with.
const BOT: Permissions = TALK
    .union(Permissions::EMBED_LINKS)
    .union(Permissions::ATTACH_FILES)
    .union(Permissions::MANAGE_CHANNELS)
    .union(Permissions::MANAGE_MESSAGES);

fn extra(option: &Item, key: &str) -> Permissions {
    let all = [
        ("embed", Permissions::EMBED_LINKS),
        ("attach", Permissions::ATTACH_FILES),
        ("react", Permissions::ADD_REACTIONS),
        ("emoji", Permissions::USE_EXTERNAL_EMOJIS),
        ("stickers", Permissions::USE_EXTERNAL_STICKERS),
        ("voice", Permissions::SEND_VOICE_MESSAGES),
    ];
    let chosen = all.into_iter().filter(|(name, _)| option.has(key, name));
    chosen.fold(Permissions::empty(), |sum, (_, permission)| {
        sum | permission
    })
}

/// The full set of permissions a ticket channel should have right now.
pub fn overwrites(
    ticket: &Ticket,
    option: &Item,
    team: &Team,
    everyone: RoleId,
    bot: UserId,
) -> Vec<PermissionOverwrite> {
    let mut all = vec![
        PermissionOverwrite {
            allow: Permissions::empty(),
            deny: Permissions::VIEW_CHANNEL,
            kind: Who::Role(everyone),
        },
        PermissionOverwrite {
            allow: BOT,
            deny: Permissions::empty(),
            kind: Who::Member(bot),
        },
    ];
    let mut add = |kind: Who, talks: bool, extra: Permissions| {
        let allow = if talks { TALK | extra } else { VIEW };
        let deny = if talks {
            Permissions::empty()
        } else {
            Permissions::SEND_MESSAGES
        };
        // Roles and members can be listed twice, and the first entry is the one that counts.
        if !all.iter().any(|overwrite| overwrite.kind == kind) {
            all.push(PermissionOverwrite { allow, deny, kind });
        }
    };

    let is_claimed = ticket.claimer().is_some();
    if ticket.is_open() {
        add(
            Who::Member(ticket.author()),
            true,
            extra(option, "creator_perms"),
        );
    }
    let support_perms = extra(option, "support_perms");
    if let Some(claimer) = ticket.claimer() {
        add(Who::Member(claimer), true, support_perms);
    }
    if ticket.is_open() {
        for user in ticket.allowed_users() {
            add(Who::Member(user), true, support_perms);
        }
    }
    let trainee_perms = extra(option, "trainee_perms");
    for (user, _) in ticket.trainee_list() {
        if ticket.trainee_can(user, "speak") {
            add(Who::Member(user), true, trainee_perms);
        }
    }
    // Last of the members, so staff who open a ticket keep their access when it closes.
    if !ticket.is_open() && option.is_on("creator_visible") {
        add(Who::Member(ticket.author()), false, Permissions::empty());
    }

    if !is_claimed || option.is_on("claim_visible") {
        let talks = !is_claimed || option.is_on("claim_speak");
        for role in team.handlers() {
            add(Who::Role(*role), talks, support_perms);
        }
    }
    if ticket.is_open() {
        for role in ticket.allowed_roles() {
            add(Who::Role(role), true, support_perms);
        }
    }
    if !is_claimed || option.is_on("trainee_visible") {
        for role in &team.trainees {
            let talks = option.is_on("trainee_speak");
            add(Who::Role(*role), talks, trainee_perms);
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{Db, memory};
    use crate::features::tickets::schema::Kind;
    use crate::features::tickets::store::NewTicket;

    const AUTHOR: UserId = UserId::new(1);
    const STAFF: UserId = UserId::new(2);
    const OTHER: UserId = UserId::new(3);
    const SUPPORT: RoleId = RoleId::new(10);
    const TRAINEE: RoleId = RoleId::new(11);
    const GLOBAL: RoleId = RoleId::new(12);

    fn team() -> Team {
        Team {
            support: vec![SUPPORT],
            trainees: vec![TRAINEE],
            staff: vec![GLOBAL],
        }
    }

    fn viewer(id: UserId, part: Part) -> Viewer {
        Viewer {
            id,
            is_admin: false,
            part,
            staff_handle: false,
        }
    }

    async fn option(db: &Db, on: &[&str]) -> Item {
        let id = db.add_ticket_item(Kind::Option, None, "x").await.unwrap();
        for key in on {
            db.set_ticket(id, key, Some("on")).await.unwrap();
        }
        let mut found = db.ticket_config().await.unwrap();
        found.take(id).unwrap()
    }

    async fn ticket(db: &Db, claimer: Option<(UserId, bool)>) -> Ticket {
        let new = NewTicket {
            panel_id: 1,
            option_id: 1,
            label: "",
            author: AUTHOR,
            answers: "[]",
            limit: 99,
            now: 0,
        };
        let id = db.open_ticket(new).await.unwrap().unwrap();
        let ticket = db.ticket(id).await.unwrap().unwrap();
        if let Some((user, trainee)) = claimer {
            db.claim_ticket(&ticket, Some(user), trainee).await.unwrap();
        }
        db.ticket(id).await.unwrap().unwrap()
    }

    fn can(ticket: &Ticket, option: &Item, who: Who) -> (bool, bool) {
        let all = overwrites(ticket, option, &team(), RoleId::new(99), UserId::new(98));
        let found = all.iter().find(|o| o.kind == who);
        found.map_or((false, false), |o| {
            (
                o.allow.contains(Permissions::VIEW_CHANNEL),
                o.allow.contains(Permissions::SEND_MESSAGES),
            )
        })
    }

    #[test]
    fn support_beats_trainee_beats_staff() {
        assert_eq!(team().part(&[TRAINEE, SUPPORT]), Part::Support);
        assert_eq!(team().part(&[GLOBAL, TRAINEE]), Part::Trainee);
        assert_eq!(team().part(&[GLOBAL]), Part::Staff);
    }

    #[tokio::test]
    async fn a_claimed_ticket_belongs_to_its_claimer() {
        let db = memory().await;
        let plain = option(&db, &[]).await;
        let open = ticket(&db, None).await;
        let claimed = ticket(&db, Some((STAFF, false))).await;

        assert!(viewer(OTHER, Part::Support).may_claim(&open, &plain));
        assert!(!viewer(OTHER, Part::Support).may_claim(&claimed, &plain));
        assert!(!viewer(OTHER, Part::Support).may_close(&claimed, &plain));
        assert!(viewer(STAFF, Part::Support).may_manage(&claimed));
        // Global staff don't handle options that have their own support roles.
        assert!(!viewer(OTHER, Part::Staff).may_claim(&open, &plain));

        assert_eq!(can(&open, &plain, Who::Role(SUPPORT)), (true, true));
        assert_eq!(can(&claimed, &plain, Who::Role(SUPPORT)), (false, false));
        assert_eq!(can(&claimed, &plain, Who::Member(STAFF)), (true, true));
        let visible = option(&db, &["claim_visible"]).await;
        assert_eq!(can(&claimed, &visible, Who::Role(SUPPORT)), (true, false));
    }

    #[tokio::test]
    async fn the_creator_never_acts_as_staff_on_their_own_ticket() {
        let db = memory().await;
        let plain = option(&db, &[]).await;
        let open = ticket(&db, None).await;
        let mut creator = viewer(AUTHOR, Part::Support);
        creator.is_admin = true;
        assert!(!creator.may_claim(&open, &plain));
        assert!(!creator.may_read_notes(&open));
        assert!(viewer(AUTHOR, Part::None).may_close(&open, &plain));
        assert!(!viewer(AUTHOR, Part::None).may_manage(&open));
    }

    #[tokio::test]
    async fn trainees_only_get_what_is_turned_on() {
        let db = memory().await;
        let plain = option(&db, &[]).await;
        let open = ticket(&db, None).await;
        let trainee = viewer(STAFF, Part::Trainee);
        assert!(!trainee.may_claim(&open, &plain) && !trainee.may_close(&open, &plain));
        assert_eq!(can(&open, &plain, Who::Role(TRAINEE)), (true, false));
        let more = option(&db, &["trainee_claim", "trainee_close", "takeover"]).await;
        assert!(trainee.may_claim(&open, &more) && trainee.may_close(&open, &more));

        let claimed = ticket(&db, Some((STAFF, true))).await;
        assert!(!trainee.may_manage(&claimed));
        assert!(viewer(OTHER, Part::Support).may_claim(&claimed, &more));
        assert!(!viewer(OTHER, Part::Trainee).may_claim(&claimed, &more));

        db.set_ticket_trainees(open.id, "2:speak,claim")
            .await
            .unwrap();
        let granted = db.ticket(open.id).await.unwrap().unwrap();
        assert!(trainee.may_claim(&granted, &plain) && !trainee.may_close(&granted, &plain));
        assert!(!viewer(OTHER, Part::Trainee).may_claim(&granted, &plain));
    }

    #[tokio::test]
    async fn closing_hides_the_ticket_from_everyone_but_staff() {
        let db = memory().await;
        let plain = option(&db, &[]).await;
        let id = ticket(&db, None).await.id;
        db.set_ticket_allowed(id, "u3 r20").await.unwrap();
        let open = db.ticket(id).await.unwrap().unwrap();
        assert_eq!(can(&open, &plain, Who::Member(AUTHOR)), (true, true));
        assert_eq!(can(&open, &plain, Who::Member(OTHER)), (true, true));

        db.close_ticket(id, false, None).await.unwrap();
        let closed = db.ticket(id).await.unwrap().unwrap();
        for who in [
            Who::Member(AUTHOR),
            Who::Member(OTHER),
            Who::Role(RoleId::new(20)),
        ] {
            assert_eq!(can(&closed, &plain, who), (false, false));
        }
        assert_eq!(can(&closed, &plain, Who::Role(SUPPORT)), (true, true));
        let visible = option(&db, &["creator_visible"]).await;
        assert_eq!(can(&closed, &visible, Who::Member(AUTHOR)), (true, false));
    }
}
