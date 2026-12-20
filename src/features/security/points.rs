//! Points that members collect by breaking the rules, and what happens when they have many.

use poise::serenity_prelude as serenity;
use serenity::UserId;
use tracing::warn;

use super::checks::Step;
use super::rules::{Module, Rule};
use crate::db::Db;
use crate::features::moderation::{Action, Sentence, fetch_member, punish};
use crate::notice::Notice;
use crate::ranks::{Rank, rank};
use crate::settings::Settings;
use crate::{Data, Error, duration};

/// Points a member got at once.
#[derive(sqlx::FromRow)]
pub struct Hit {
    pub amount: i64,
    pub source: String,
    pub created_at: i64,
}

impl Db {
    async fn add_points(
        &self,
        user: UserId,
        amount: u64,
        source: &str,
        now: i64,
    ) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO filter_points (user_id, amount, source, created_at) VALUES (?, ?, ?, ?)",
        )
        .bind(user.get() as i64)
        .bind(amount as i64)
        .bind(source)
        .bind(now)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// What a member got since a time, newest first.
    pub async fn points(&self, user: UserId, since: i64) -> anyhow::Result<Vec<Hit>> {
        Ok(sqlx::query_as(
            "SELECT amount, source, created_at FROM filter_points
             WHERE user_id = ? AND created_at >= ? ORDER BY id DESC",
        )
        .bind(user.get() as i64)
        .bind(since)
        .fetch_all(self.pool())
        .await?)
    }

    /// Takes a member's newest points away, or all of them. Returns how many are gone.
    pub async fn clear_points(&self, user: UserId, amount: Option<u64>) -> anyhow::Result<u64> {
        let mut left = amount.map_or(i64::MAX, |amount| amount as i64);
        let mut tx = self.pool().begin().await?;
        let hits: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT id, amount FROM filter_points WHERE user_id = ? ORDER BY id DESC",
        )
        .bind(user.get() as i64)
        .fetch_all(&mut *tx)
        .await?;
        let mut gone = 0;
        for (id, amount) in hits {
            let take = amount.min(left);
            sqlx::query("UPDATE filter_points SET amount = amount - ? WHERE id = ?")
                .bind(take)
                .bind(id)
                .execute(&mut *tx)
                .await?;
            left -= take;
            gone += take as u64;
        }
        sqlx::query("DELETE FROM filter_points WHERE amount <= 0")
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(gone)
    }
}

/// The time from which points still count.
pub fn since(rule: &Rule) -> i64 {
    let expire = rule.secs("expire");
    expire.map_or(0, |secs| duration::now() - secs as i64)
}

fn steps(rule: &Rule) -> Vec<Step> {
    let mut steps: Vec<_> = rule.lines("steps").filter_map(Step::parse).collect();
    steps.sort_by_key(|step| step.points);
    steps
}

/// The step for going from `before` points to `after`. Someone who has the most points
/// there are gets the last step again.
fn reached(steps: &[Step], before: u64, after: u64, most: u64) -> Option<&Step> {
    let mut passed = steps.iter().rev().filter(|step| step.points <= after);
    let last = passed.next()?;
    (last.points > before || after >= most).then_some(last)
}

/// Adds points and punishes the member if they reached a step. `given` is what they already
/// got for it. Returns what to tell them.
pub async fn add(
    ctx: &serenity::Context,
    data: &Data,
    settings: &Settings,
    user: &serenity::User,
    amount: u64,
    source: &str,
    given: Sentence,
) -> Result<Option<String>, Error> {
    if amount == 0 {
        return Ok(None);
    }
    let rule = Rule::load(settings, Module::Points);
    let most = rule.number("most");
    let now = duration::now();
    data.db.add_points(user.id, amount, source, now).await?;
    let hits = data.db.points(user.id, since(&rule)).await?;
    let total: i64 = hits.iter().map(|hit| hit.amount).sum();
    let after = (total as u64).min(most);
    let before = (total as u64 - amount).min(most);

    let steps = steps(&rule);
    // Someone who was removed can't be warned, timed out or removed again.
    let is_possible = |step: &&Step| given < Sentence::Kick || step.sentence > given;
    if let Some(step) = reached(&steps, before, after, most).filter(is_possible) {
        let reason = step.reason.clone();
        let reason = reason.unwrap_or_else(|| format!("Reached {} points", step.points));
        report(punish(ctx, data, user, step.sentence, step.secs, &reason, false).await);
    }
    if !rule.is_on("tell") {
        return Ok(None);
    }
    let mut text = format!("You have {after} point(s).");
    if let Some(next) = steps.iter().find(|step| step.points > after) {
        text.push_str(&format!(
            " At {}: {}",
            next.points,
            next.sentence.title().to_lowercase()
        ));
        if let Some(secs) = next.secs {
            text.push_str(&format!(" for {}", duration::format(secs)));
        }
        text.push('.');
    }
    Ok(Some(text))
}

/// Adds points for something staff did with a command.
pub async fn on_command(
    ctx: &serenity::Context,
    data: &Data,
    action: Action,
    user: &serenity::User,
) -> Result<(), Error> {
    let name = match action {
        Action::Warn => "warn",
        Action::Timeout => "timeout",
        Action::Mute | Action::ImageMute | Action::ReactionMute => "mute",
        Action::Jail => "jail",
        _ => return Ok(()),
    };
    for_staff_action(ctx, data, name, user).await
}

pub async fn for_staff_action(
    ctx: &serenity::Context,
    data: &Data,
    name: &str,
    user: &serenity::User,
) -> Result<(), Error> {
    let settings = data.db.settings().await?;
    let rule = Rule::load(&settings, Module::Points);
    let amount = rule.lines("staff").find_map(|line| {
        let points = line.strip_prefix(name)?.trim();
        points.parse::<u64>().ok()
    });
    let Some(amount) = amount.filter(|_| !user.bot) else {
        return Ok(());
    };
    let Some(member) = fetch_member(ctx, data, user.id).await? else {
        return Ok(());
    };
    let is_member = ctx
        .cache
        .guild(data.guild_id)
        .is_some_and(|guild| rank(&guild, &settings, user.id, &member.roles) == Rank::Member);
    if !is_member {
        return Ok(());
    }
    let source = format!("{}{} by staff", name[..1].to_uppercase(), &name[1..]);
    let told = add(
        ctx,
        data,
        &settings,
        user,
        amount,
        &source,
        Sentence::Nothing,
    )
    .await?;
    if let Some(text) = told {
        let message = serenity::CreateMessage::new().content(text);
        if let Err(err) = user.direct_message(ctx, message).await {
            // Many people have DMs turned off.
            tracing::debug!(?err, "failed to tell a member their points");
        }
    }
    Ok(())
}

/// What the punishment ladder looks like, for the panel.
pub fn ladder(rule: &Rule) -> String {
    let steps = steps(rule);
    if steps.is_empty() {
        return "Nothing happens yet. Points are only counted.".to_owned();
    }
    let most = rule.number("most");
    let lines = steps.iter().map(|step| {
        let mut line = format!("{}: {}", step.points, step.sentence.title());
        if let Some(secs) = step.secs {
            line.push_str(&format!(" for {}", duration::format(secs)));
        }
        if step.points > most {
            line.push_str(" (never, because it's over the most points)");
        }
        line
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// Logs a failure, for punishments that nobody is waiting for.
pub fn report(result: Result<(), Error>) {
    // A notice is expected, such as when they're already in jail.
    if let Err(err) = result
        && !err.is::<Notice>()
    {
        warn!(?err, "failed to punish a member");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::memory;

    fn ladder_of(lines: &[&str]) -> Vec<Step> {
        lines
            .iter()
            .map(|line| Step::parse(line).unwrap())
            .collect()
    }

    #[test]
    fn each_step_happens_once_until_the_most_points() {
        let steps = ladder_of(&["5 timeout 15m", "10 kick", "20 ban"]);
        let at = |before, after| reached(&steps, before, after, 25).map(|step| step.sentence);
        assert_eq!(at(0, 4), None);
        assert_eq!(at(4, 5), Some(Sentence::Timeout));
        assert_eq!(at(5, 6), None);
        assert_eq!(at(3, 12), Some(Sentence::Kick));
        assert_eq!(at(22, 24), None);
        assert_eq!(at(25, 25), Some(Sentence::Ban));
        assert!(reached(&[], 0, 25, 25).is_none());
    }

    #[tokio::test]
    async fn points_expire_and_can_be_taken_away() {
        let db = memory().await;
        let user = UserId::new(1);
        for (amount, at) in [(3, 100), (2, 200), (4, 300)] {
            db.add_points(user, amount, "Caps", at).await.unwrap();
        }
        let total = async |since| {
            let hits = db.points(user, since).await.unwrap();
            hits.iter().map(|hit| hit.amount).sum::<i64>()
        };
        assert_eq!((total(0).await, total(200).await), (9, 6));
        assert_eq!(db.clear_points(user, Some(5)).await.unwrap(), 5);
        assert_eq!((total(0).await, total(200).await), (4, 1));
        assert_eq!(db.clear_points(user, None).await.unwrap(), 4);
        assert_eq!(total(0).await, 0);
    }
}
