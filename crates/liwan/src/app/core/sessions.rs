use std::time::Duration;

use super::users::LiwanUsers;
use crate::app::{SqlitePool, models};
use anyhow::Result;
use jiff::{SignedDuration, Timestamp};
use rusqlite::OptionalExtension;

#[derive(Clone)]
pub struct LiwanSessions {
    pool: SqlitePool,
}

/// Metadata for an active session, including its private server-side token.
pub(crate) struct ActiveSession {
    pub token: String,
    pub last_used_at: Option<Timestamp>,
    pub expires_at: Timestamp,
    pub country: Option<String>,
    pub city: Option<String>,
    pub device: Option<String>,
    pub current: bool,
}

impl LiwanSessions {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    /// Create a new session
    pub fn create(
        &self,
        session_id: &str,
        username: &str,
        expires_at: Timestamp,
        country: Option<&str>,
        city: Option<&str>,
        device: Option<&str>,
    ) -> Result<()> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare_cached(
            "insert into sessions (id, username, expires_at, last_used_at, country, city, device)
             values (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        stmt.execute((session_id, username, expires_at, Timestamp::now(), country, city, device))?;
        Ok(())
    }

    /// Get the user associated with a session ID, if the session is still valid
    /// Returns `None` if the session is expired
    pub fn get(&self, session_id: &str) -> Result<Option<models::User>> {
        Ok(self.get_with_renewal(session_id, None)?.map(|(user, _)| user))
    }

    /// Look up an active session and optionally renew its expiration.
    pub(crate) fn get_with_renewal(
        &self,
        session_id: &str,
        duration: Option<Duration>,
    ) -> Result<Option<(models::User, bool)>> {
        let conn = self.pool.get()?;
        let now = Timestamp::now();

        let user = conn
            .query_row(
                "select u.username, u.role, s.last_used_at from sessions s join users u on lower(u.username) = lower(s.username) where s.id = ? and s.expires_at collate timestamp > ?",
                (session_id, now),
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, Option<Timestamp>>(2)?)),
            )
            .optional()?;
        let Some((username, role, last_used_at)) = user else { return Ok(None) };
        let cutoff = now - SignedDuration::from_mins(5);
        if last_used_at.is_none_or(|last| last < cutoff)
            && let Err(error) = conn.execute(
                "update sessions set last_used_at = ?1 where id = ?2 and (last_used_at is null or last_used_at collate timestamp < ?3)",
                (now, session_id, cutoff),
            )
        {
            tracing::warn!(%error, "Failed to record session activity");
        }

        let user = LiwanUsers::resolve_access(&conn, username, role)?;
        let renewed = if let Some(duration) = duration {
            let expires_at = now + duration;
            conn.execute(
                "update sessions set expires_at = ?1
                 where id = ?2 and expires_at collate timestamp > ?3 and expires_at collate timestamp <= ?4",
                (expires_at, session_id, now, expires_at - SignedDuration::from_mins(5)),
            )? > 0
        } else {
            false
        };
        Ok(Some((user, renewed)))
    }

    /// List a user's active sessions, with the current session first.
    pub(crate) fn list_active(&self, username: &str, current_id: &str) -> Result<Vec<ActiveSession>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare_cached(
            "select id, last_used_at, country, city, device, id = ?1 as is_current, expires_at from sessions
             where lower(username) = lower(?2) and expires_at collate timestamp > ?3
             order by is_current desc, last_used_at collate timestamp desc, expires_at collate timestamp desc, id",
        )?;
        let rows = stmt.query_map((current_id, username, Timestamp::now()), |row| {
            Ok(ActiveSession {
                token: row.get(0)?,
                last_used_at: row.get(1)?,
                country: row.get(2)?,
                city: row.get(3)?,
                device: row.get(4)?,
                current: row.get(5)?,
                expires_at: row.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Revoke an active session belonging to the user, except the current session.
    pub(crate) fn revoke_one(&self, username: &str, current_id: &str, public_id: &str) -> Result<bool> {
        let Some(session) = self
            .list_active(username, current_id)?
            .into_iter()
            .find(|session| !session.current && blake3::hash(session.token.as_bytes()).to_hex().as_str() == public_id)
        else {
            return Ok(false);
        };
        Ok(self.pool.get()?.execute(
            "delete from sessions where id = ?1 and lower(username) = lower(?2) and id != ?3",
            (session.token, username, current_id),
        )? > 0)
    }

    /// Revoke all sessions belonging to a user.
    pub fn revoke_user(&self, username: &str) -> Result<()> {
        self.pool.get()?.execute("delete from sessions where lower(username) = ?", [username.to_lowercase()])?;
        Ok(())
    }

    /// Expire a session
    pub fn delete(&self, session_id: &str) -> Result<()> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare_cached("update sessions set expires_at = :expires_at where id = :id")?;
        stmt.execute(rusqlite::named_params! { ":expires_at": Timestamp::now(), ":id": session_id })?;
        Ok(())
    }
}
