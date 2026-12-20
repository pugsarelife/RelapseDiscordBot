use std::path::Path;

use anyhow::Context as _;
use poise::serenity_prelude::{ChannelId, Permissions, RoleId, UserId};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePool, SqlitePoolOptions};

use crate::settings::Settings;

pub struct Db(SqlitePool);

#[derive(Debug, sqlx::FromRow)]
pub struct Case {
    pub id: i64,
    user_id: i64,
    moderator_id: i64,
    pub action: String,
    pub reason: String,
    pub duration_secs: Option<i64>,
    pub created_at: i64,
    /// A link to the file, which is kept in the mod log.
    pub proof: Option<String>,
}

impl Case {
    pub fn user(&self) -> UserId {
        UserId::new(self.user_id as u64)
    }

    pub fn moderator(&self) -> UserId {
        UserId::new(self.moderator_id as u64)
    }
}

/// A punishment that's still in force.
#[derive(Clone, Debug, PartialEq, sqlx::FromRow)]
pub struct Punishment {
    user_id: i64,
    pub kind: String,
    pub ends_at: Option<i64>,
    pub data: String,
}

impl Punishment {
    pub fn user(&self) -> UserId {
        UserId::new(self.user_id as u64)
    }
}

/// A channel that's regularly replaced with an empty copy.
#[derive(Debug, sqlx::FromRow)]
pub struct ScheduledNuke {
    channel_id: i64,
    pub every_secs: i64,
    pub next_at: i64,
    pub message: String,
    archive_id: Option<i64>,
}

impl ScheduledNuke {
    pub fn channel(&self) -> ChannelId {
        ChannelId::new(self.channel_id as u64)
    }

    pub fn archive(&self) -> Option<ChannelId> {
        self.archive_id.map(|id| ChannelId::new(id as u64))
    }
}

/// The send permissions a role had in a channel before it was locked.
#[derive(Debug, PartialEq)]
pub struct Lock {
    pub role: RoleId,
    pub allow: Permissions,
    pub deny: Permissions,
}

impl Db {
    /// For features that keep their queries in their own module.
    pub fn pool(&self) -> &SqlitePool {
        &self.0
    }

    pub async fn open(path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true);
        Self::connect(options).await
    }

    async fn connect(options: SqliteConnectOptions) -> anyhow::Result<Self> {
        // SQLite allows one writer at a time, and one server never needs more.
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .idle_timeout(None)
            .max_lifetime(None)
            .connect_with(options)
            .await
            .context("failed to open the database")?;
        sqlx::migrate!()
            .run(&pool)
            .await
            .context("failed to migrate the database")?;
        Ok(Self(pool))
    }

    pub async fn settings(&self) -> anyhow::Result<Settings> {
        let rows = sqlx::query_as::<_, (String, String)>("SELECT key, value FROM settings")
            .fetch_all(&self.0)
            .await?;
        Ok(Settings::from_rows(rows))
    }

    pub async fn set(&self, key: &str, value: &str) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO settings (key, value) VALUES (?, ?)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        )
        .bind(key)
        .bind(value)
        .execute(&self.0)
        .await?;
        Ok(())
    }

    pub async fn add_case(
        &self,
        user: UserId,
        moderator: UserId,
        action: &str,
        reason: &str,
        duration_secs: Option<u64>,
    ) -> anyhow::Result<i64> {
        let id = sqlx::query_scalar(
            "INSERT INTO cases (user_id, moderator_id, action, reason, duration_secs)
             VALUES (?, ?, ?, ?, ?) RETURNING id",
        )
        .bind(user.get() as i64)
        .bind(moderator.get() as i64)
        .bind(action)
        .bind(reason)
        .bind(duration_secs.map(|secs| secs as i64))
        .fetch_one(&self.0)
        .await?;
        Ok(id)
    }

    pub async fn case(&self, id: i64) -> anyhow::Result<Option<Case>> {
        Ok(sqlx::query_as("SELECT * FROM cases WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.0)
            .await?)
    }

    /// The newest cases for a user, and how many there are in total.
    pub async fn history(&self, user: UserId, limit: i64) -> anyhow::Result<(Vec<Case>, i64)> {
        let user = user.get() as i64;
        let cases =
            sqlx::query_as("SELECT * FROM cases WHERE user_id = ? ORDER BY id DESC LIMIT ?")
                .bind(user)
                .bind(limit)
                .fetch_all(&self.0)
                .await?;
        let total = sqlx::query_scalar("SELECT COUNT(*) FROM cases WHERE user_id = ?")
            .bind(user)
            .fetch_one(&self.0)
            .await?;
        Ok((cases, total))
    }

    pub async fn set_case_reason(&self, id: i64, reason: &str) -> anyhow::Result<()> {
        sqlx::query("UPDATE cases SET reason = ? WHERE id = ?")
            .bind(reason)
            .bind(id)
            .execute(&self.0)
            .await?;
        Ok(())
    }

    pub async fn delete_case(&self, id: i64) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM cases WHERE id = ?")
            .bind(id)
            .execute(&self.0)
            .await?;
        Ok(())
    }

    /// Deletes every case about a user and returns how many there were.
    pub async fn delete_cases(&self, user: UserId) -> anyhow::Result<u64> {
        let result = sqlx::query("DELETE FROM cases WHERE user_id = ?")
            .bind(user.get() as i64)
            .execute(&self.0)
            .await?;
        Ok(result.rows_affected())
    }

    pub async fn set_case_proof(&self, id: i64, link: &str) -> anyhow::Result<()> {
        sqlx::query("UPDATE cases SET proof = ? WHERE id = ?")
            .bind(link)
            .bind(id)
            .execute(&self.0)
            .await?;
        Ok(())
    }

    pub async fn recent_bans(&self, limit: i64) -> anyhow::Result<Vec<Case>> {
        Ok(sqlx::query_as(
            "SELECT * FROM cases WHERE action IN ('Ban', 'Softban', 'Hardban')
             ORDER BY id DESC LIMIT ?",
        )
        .bind(limit)
        .fetch_all(&self.0)
        .await?)
    }

    /// Saves a punishment as being in force, replacing any earlier one of its kind.
    pub async fn start(
        &self,
        user: UserId,
        kind: &str,
        ends_at: Option<i64>,
        data: &str,
    ) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT OR REPLACE INTO punishments (user_id, kind, ends_at, data)
             VALUES (?, ?, ?, ?)",
        )
        .bind(user.get() as i64)
        .bind(kind)
        .bind(ends_at)
        .bind(data)
        .execute(&self.0)
        .await?;
        Ok(())
    }

    pub async fn end(&self, user: UserId, kind: &str) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM punishments WHERE user_id = ? AND kind = ?")
            .bind(user.get() as i64)
            .bind(kind)
            .execute(&self.0)
            .await?;
        Ok(())
    }

    pub async fn active(&self, user: UserId, kind: &str) -> anyhow::Result<Option<Punishment>> {
        Ok(
            sqlx::query_as("SELECT * FROM punishments WHERE user_id = ? AND kind = ?")
                .bind(user.get() as i64)
                .bind(kind)
                .fetch_optional(&self.0)
                .await?,
        )
    }

    pub async fn active_for(&self, user: UserId) -> anyhow::Result<Vec<Punishment>> {
        Ok(
            sqlx::query_as("SELECT * FROM punishments WHERE user_id = ?")
                .bind(user.get() as i64)
                .fetch_all(&self.0)
                .await?,
        )
    }

    /// Everything in force, soonest to end first.
    pub async fn all_active(&self) -> anyhow::Result<Vec<Punishment>> {
        Ok(
            sqlx::query_as("SELECT * FROM punishments ORDER BY ends_at IS NULL, ends_at, user_id")
                .fetch_all(&self.0)
                .await?,
        )
    }

    pub async fn due(&self, now: i64) -> anyhow::Result<Vec<Punishment>> {
        Ok(
            sqlx::query_as("SELECT * FROM punishments WHERE ends_at <= ? ORDER BY ends_at")
                .bind(now)
                .fetch_all(&self.0)
                .await?,
        )
    }

    /// Moves a punishment's end, unless it has been changed in the meantime.
    pub async fn postpone(&self, punishment: &Punishment, ends_at: i64) -> anyhow::Result<()> {
        sqlx::query(
            "UPDATE punishments SET ends_at = ? WHERE user_id = ? AND kind = ? AND ends_at = ?",
        )
        .bind(ends_at)
        .bind(punishment.user_id)
        .bind(&punishment.kind)
        .bind(punishment.ends_at)
        .execute(&self.0)
        .await?;
        Ok(())
    }

    pub async fn schedule_nuke(
        &self,
        channel: ChannelId,
        every_secs: u64,
        next_at: i64,
        message: &str,
        archive: Option<ChannelId>,
    ) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT OR REPLACE INTO scheduled_nukes
             (channel_id, every_secs, next_at, message, archive_id) VALUES (?, ?, ?, ?, ?)",
        )
        .bind(channel.get() as i64)
        .bind(every_secs as i64)
        .bind(next_at)
        .bind(message)
        .bind(archive.map(|id| id.get() as i64))
        .execute(&self.0)
        .await?;
        Ok(())
    }

    pub async fn nukes(&self) -> anyhow::Result<Vec<ScheduledNuke>> {
        Ok(
            sqlx::query_as("SELECT * FROM scheduled_nukes ORDER BY next_at")
                .fetch_all(&self.0)
                .await?,
        )
    }

    pub async fn cancel_nuke(&self, channel: ChannelId) -> anyhow::Result<bool> {
        let result = sqlx::query("DELETE FROM scheduled_nukes WHERE channel_id = ?")
            .bind(channel.get() as i64)
            .execute(&self.0)
            .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Keeps a schedule going after its channel was replaced.
    pub async fn move_nuke(&self, old: ChannelId, new: ChannelId) -> anyhow::Result<()> {
        sqlx::query("UPDATE scheduled_nukes SET channel_id = ? WHERE channel_id = ?")
            .bind(new.get() as i64)
            .bind(old.get() as i64)
            .execute(&self.0)
            .await?;
        Ok(())
    }

    pub async fn delay_nuke(&self, channel: ChannelId, next_at: i64) -> anyhow::Result<()> {
        sqlx::query("UPDATE scheduled_nukes SET next_at = ? WHERE channel_id = ?")
            .bind(next_at)
            .bind(channel.get() as i64)
            .execute(&self.0)
            .await?;
        Ok(())
    }

    /// Returns whether the thread is watched now.
    pub async fn toggle_watched(&self, thread: ChannelId) -> anyhow::Result<bool> {
        let id = thread.get() as i64;
        let removed = sqlx::query("DELETE FROM watched_threads WHERE thread_id = ?")
            .bind(id)
            .execute(&self.0)
            .await?;
        if removed.rows_affected() > 0 {
            return Ok(false);
        }
        sqlx::query("INSERT INTO watched_threads (thread_id) VALUES (?)")
            .bind(id)
            .execute(&self.0)
            .await?;
        Ok(true)
    }

    pub async fn watched(&self) -> anyhow::Result<Vec<ChannelId>> {
        let ids: Vec<i64> = sqlx::query_scalar("SELECT thread_id FROM watched_threads")
            .fetch_all(&self.0)
            .await?;
        Ok(ids
            .into_iter()
            .map(|id| ChannelId::new(id as u64))
            .collect())
    }

    /// Returns false if the channel is already locked.
    pub async fn add_lock(
        &self,
        channel: ChannelId,
        lock: &Lock,
        bulk: bool,
    ) -> anyhow::Result<bool> {
        let result = sqlx::query(
            "INSERT INTO locked_channels (channel_id, role_id, allow, deny, bulk)
             VALUES (?, ?, ?, ?, ?) ON CONFLICT DO NOTHING",
        )
        .bind(channel.get() as i64)
        .bind(lock.role.get() as i64)
        .bind(lock.allow.bits() as i64)
        .bind(lock.deny.bits() as i64)
        .bind(bulk)
        .execute(&self.0)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    pub async fn lock(&self, channel: ChannelId) -> anyhow::Result<Option<Lock>> {
        let row = sqlx::query_as::<_, (i64, i64, i64)>(
            "SELECT role_id, allow, deny FROM locked_channels WHERE channel_id = ?",
        )
        .bind(channel.get() as i64)
        .fetch_optional(&self.0)
        .await?;
        Ok(row.map(|(role, allow, deny)| Lock {
            role: RoleId::new(role as u64),
            allow: Permissions::from_bits_truncate(allow as u64),
            deny: Permissions::from_bits_truncate(deny as u64),
        }))
    }

    /// The channels locked by a server-wide lockdown.
    pub async fn bulk_locks(&self) -> anyhow::Result<Vec<ChannelId>> {
        let ids: Vec<i64> =
            sqlx::query_scalar("SELECT channel_id FROM locked_channels WHERE bulk = 1")
                .fetch_all(&self.0)
                .await?;
        Ok(ids
            .into_iter()
            .map(|id| ChannelId::new(id as u64))
            .collect())
    }

    pub async fn remove_lock(&self, channel: ChannelId) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM locked_channels WHERE channel_id = ?")
            .bind(channel.get() as i64)
            .execute(&self.0)
            .await?;
        Ok(())
    }
}

/// A new empty database, for tests.
#[cfg(test)]
pub async fn memory() -> Db {
    Db::connect(SqliteConnectOptions::new().in_memory(true))
        .await
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn settings_are_replaced_not_duplicated() {
        let db = memory().await;
        db.set("moderator_roles", "1 2").await.unwrap();
        db.set("moderator_roles", "3").await.unwrap();
        let settings = db.settings().await.unwrap();
        assert_eq!(settings.roles("moderator_roles"), [RoleId::new(3)]);
        assert!(settings.role("jail_role").is_none());
    }

    #[tokio::test]
    async fn cases_are_listed_newest_first_and_ids_are_not_reused() {
        let db = memory().await;
        // A real snowflake, to catch truncation.
        let user = UserId::new(1_584_066_226_668_437_506);
        let moderator = UserId::new(2);
        for reason in ["first", "second", "third"] {
            db.add_case(user, moderator, "Warn", reason, None)
                .await
                .unwrap();
        }
        db.add_case(moderator, user, "Ban", "other", Some(60))
            .await
            .unwrap();

        let (cases, total) = db.history(user, 2).await.unwrap();
        assert_eq!(total, 3);
        assert_eq!(
            cases.iter().map(|c| c.reason.as_str()).collect::<Vec<_>>(),
            ["third", "second"]
        );
        assert_eq!(cases[0].user(), user);

        db.set_case_reason(1, "edited").await.unwrap();
        assert_eq!(db.case(1).await.unwrap().unwrap().reason, "edited");

        db.delete_case(4).await.unwrap();
        assert!(db.case(4).await.unwrap().is_none());
        let next = db.add_case(user, moderator, "Warn", "x", None).await;
        assert_eq!(next.unwrap(), 5);
    }

    #[tokio::test]
    async fn locking_twice_keeps_the_original_permissions() {
        let db = memory().await;
        let channel = ChannelId::new(1);
        let original = Lock {
            role: RoleId::new(2),
            allow: Permissions::SEND_MESSAGES,
            deny: Permissions::empty(),
        };
        let second = Lock {
            role: RoleId::new(2),
            allow: Permissions::empty(),
            deny: Permissions::SEND_MESSAGES,
        };
        assert!(db.add_lock(channel, &original, true).await.unwrap());
        assert!(!db.add_lock(channel, &second, false).await.unwrap());
        assert_eq!(db.lock(channel).await.unwrap().unwrap(), original);
        assert_eq!(db.bulk_locks().await.unwrap(), [channel]);
        db.remove_lock(channel).await.unwrap();
        assert!(db.lock(channel).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn only_timed_punishments_come_due() {
        let db = memory().await;
        let (early, late, forever) = (UserId::new(1), UserId::new(2), UserId::new(3));
        db.start(early, "jail", Some(100), "10 20").await.unwrap();
        db.start(late, "jail", Some(200), "").await.unwrap();
        db.start(forever, "jail", None, "").await.unwrap();

        let due = db.due(150).await.unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!((due[0].user(), due[0].data.as_str()), (early, "10 20"));

        // Extended by staff after it was looked up: the retry must not shorten it.
        db.start(early, "jail", Some(900), "10 20").await.unwrap();
        db.postpone(&due[0], 160).await.unwrap();
        let active = db.active(early, "jail").await.unwrap().unwrap();
        assert_eq!(active.ends_at, Some(900));

        db.end(early, "jail").await.unwrap();
        assert!(db.active(early, "jail").await.unwrap().is_none());
        assert_eq!(db.all_active().await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn clearing_cases_leaves_other_users_alone() {
        let db = memory().await;
        let (one, two) = (UserId::new(1), UserId::new(2));
        db.add_case(one, two, "Ban", "a", None).await.unwrap();
        db.add_case(one, two, "Note", "b", None).await.unwrap();
        let kept = db.add_case(two, one, "Softban", "c", None).await.unwrap();
        db.set_case_proof(kept, "link").await.unwrap();

        assert_eq!(db.recent_bans(10).await.unwrap().len(), 2);
        assert_eq!(db.delete_cases(one).await.unwrap(), 2);
        let bans = db.recent_bans(10).await.unwrap();
        assert_eq!(bans.len(), 1);
        assert_eq!(bans[0].proof.as_deref(), Some("link"));
    }

    #[tokio::test]
    async fn a_schedule_follows_its_channel_and_leaves_others_alone() {
        let db = memory().await;
        let (old, new, other) = (ChannelId::new(1), ChannelId::new(2), ChannelId::new(3));
        // Due at the same moment, which must not tie them together.
        db.schedule_nuke(old, 60, 100, "hi", Some(other))
            .await
            .unwrap();
        db.schedule_nuke(other, 60, 100, "", None).await.unwrap();

        db.move_nuke(old, new).await.unwrap();
        db.delay_nuke(new, 160).await.unwrap();
        let nukes = db.nukes().await.unwrap();
        let due: Vec<_> = nukes.iter().map(|n| (n.channel(), n.next_at)).collect();
        assert_eq!(due, [(other, 100), (new, 160)]);
        assert_eq!(nukes[1].archive(), Some(other));

        assert!(db.cancel_nuke(new).await.unwrap());
        assert!(!db.cancel_nuke(new).await.unwrap());
    }
}
