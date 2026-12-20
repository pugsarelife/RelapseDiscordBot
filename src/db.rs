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
}

impl Case {
    pub fn user(&self) -> UserId {
        UserId::new(self.user_id as u64)
    }

    pub fn moderator(&self) -> UserId {
        UserId::new(self.moderator_id as u64)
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

    pub async fn save_jailed_roles(&self, user: UserId, roles: &[RoleId]) -> anyhow::Result<()> {
        sqlx::query("INSERT OR REPLACE INTO jailed (user_id, roles) VALUES (?, ?)")
            .bind(user.get() as i64)
            .bind(crate::settings::join_roles(roles))
            .execute(&self.0)
            .await?;
        Ok(())
    }

    pub async fn jailed_roles(&self, user: UserId) -> anyhow::Result<Vec<RoleId>> {
        let roles: Option<String> =
            sqlx::query_scalar("SELECT roles FROM jailed WHERE user_id = ?")
                .bind(user.get() as i64)
                .fetch_optional(&self.0)
                .await?;
        Ok(crate::settings::parse_ids(&roles.unwrap_or_default()))
    }

    pub async fn clear_jailed_roles(&self, user: UserId) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM jailed WHERE user_id = ?")
            .bind(user.get() as i64)
            .execute(&self.0)
            .await?;
        Ok(())
    }

    /// Returns false if the channel is already locked.
    pub async fn add_lock(&self, channel: ChannelId, lock: &Lock) -> anyhow::Result<bool> {
        let result = sqlx::query(
            "INSERT INTO locked_channels (channel_id, role_id, allow, deny)
             VALUES (?, ?, ?, ?) ON CONFLICT DO NOTHING",
        )
        .bind(channel.get() as i64)
        .bind(lock.role.get() as i64)
        .bind(lock.allow.bits() as i64)
        .bind(lock.deny.bits() as i64)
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

    pub async fn remove_lock(&self, channel: ChannelId) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM locked_channels WHERE channel_id = ?")
            .bind(channel.get() as i64)
            .execute(&self.0)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn memory() -> Db {
        Db::connect(SqliteConnectOptions::new().in_memory(true))
            .await
            .unwrap()
    }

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
        assert!(db.add_lock(channel, &original).await.unwrap());
        assert!(!db.add_lock(channel, &second).await.unwrap());
        assert_eq!(db.lock(channel).await.unwrap().unwrap(), original);
        db.remove_lock(channel).await.unwrap();
        assert!(db.lock(channel).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn jailed_roles_survive_a_round_trip() {
        let db = memory().await;
        let user = UserId::new(1);
        let roles = [RoleId::new(10), RoleId::new(20)];
        db.save_jailed_roles(user, &roles).await.unwrap();
        assert_eq!(db.jailed_roles(user).await.unwrap(), roles);
        db.clear_jailed_roles(user).await.unwrap();
        assert!(db.jailed_roles(user).await.unwrap().is_empty());
    }
}
