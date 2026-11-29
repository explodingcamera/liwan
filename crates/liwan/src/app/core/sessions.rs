use crate::app::{SqlitePool, models};
use crate::utils::timestamp::SqlTimestamp;
use anyhow::Result;
use jiff::{SignedDuration, Timestamp};
use rusqlite::OptionalExtension;
use std::collections::HashSet;

#[derive(Clone)]
pub struct LiwanSessions {
    pool: SqlitePool,
}

/// Metadata for an active session, including its private server-side token.
pub(crate) struct ActiveSession {
    pub token: String,
    pub last_used_at: Option<Timestamp>,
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
        stmt.execute((
            session_id,
            username,
            SqlTimestamp(expires_at),
            SqlTimestamp(Timestamp::now()),
            country,
            city,
            device,
        ))?;
        Ok(())
    }

    /// Get the user associated with a session ID, if the session is still valid
    /// Returns `None` if the session is expired
    pub fn get(&self, session_id: &str) -> Result<Option<models::User>> {
        let conn = self.pool.get()?;
        let now = Timestamp::now();

        let user = conn
            .query_row(
                "select u.username, u.role, s.last_used_at from sessions s join users u on lower(u.username) = lower(s.username) where s.id = ? and s.expires_at > ?",
                (session_id, SqlTimestamp(now)),
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, Option<SqlTimestamp>>(2)?)),
            )
            .optional()?;
        let Some((username, role, last_used_at)) = user else { return Ok(None) };
        let cutoff = now - SignedDuration::from_mins(5);
        if last_used_at.is_none_or(|last| last.0 < cutoff)
            && let Err(error) = conn.execute(
                "update sessions set last_used_at = ?1 where id = ?2 and (last_used_at is null or last_used_at < ?3)",
                (SqlTimestamp(now), session_id, SqlTimestamp(cutoff)),
            )
        {
            tracing::warn!(%error, "Failed to record session activity");
        }

        let mut teams = conn.prepare_cached(
            "select t.all_projects, t.all_entities, t.permissions_json,
                (select json_group_array(project_id) from team_projects where team_id = t.id),
                (select json_group_array(entity_id) from team_entities where team_id = t.id)
             from teams t join team_users tu on tu.team_id = t.id where tu.username = ?",
        )?;
        let rows = teams.query_map([&username], |row| {
            Ok((
                row.get::<_, bool>(0)?,
                row.get::<_, bool>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
            ))
        })?;
        let mut projects = HashSet::new();
        let mut entities = HashSet::new();
        let mut all_projects = false;
        let mut all_entities = false;
        let mut permissions = HashSet::new();
        for row in rows {
            let (team_all_projects, team_all_entities, granted, project_ids, entity_ids) = row?;
            if serde_json::from_str::<HashSet<models::AccessPermission>>(&granted)?
                .contains(&models::AccessPermission::ProjectRead)
            {
                permissions.insert(models::AccessPermission::ProjectRead);
                all_projects |= team_all_projects;
                if !team_all_projects {
                    projects.extend(serde_json::from_str::<Vec<String>>(&project_ids)?);
                }
            }
            all_entities |= team_all_entities;
            if !team_all_entities {
                entities.extend(serde_json::from_str::<Vec<String>>(&entity_ids)?);
            }
        }

        Ok(Some(models::User {
            username,
            role: role.try_into().unwrap_or_default(),
            access: models::Access {
                projects: if all_projects {
                    models::AccessScope::All
                } else {
                    models::AccessScope::Selected(projects.into_iter().collect())
                },
                entities: if all_entities {
                    models::AccessScope::All
                } else {
                    models::AccessScope::Selected(entities.into_iter().collect())
                },
                permissions,
            },
        }))
    }

    /// List a user's active sessions, with the current session first.
    pub(crate) fn list_active(&self, username: &str, current_id: &str) -> Result<Vec<ActiveSession>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare_cached(
            "select id, last_used_at, country, city, device, id = ?1 as is_current from sessions
             where lower(username) = lower(?2) and expires_at > ?3
             order by is_current desc, last_used_at desc, expires_at desc, id",
        )?;
        let rows = stmt.query_map(rusqlite::params![current_id, username, SqlTimestamp(Timestamp::now())], |row| {
            Ok(ActiveSession {
                token: row.get(0)?,
                last_used_at: row.get::<_, Option<SqlTimestamp>>(1)?.map(|time| time.0),
                country: row.get(2)?,
                city: row.get(3)?,
                device: row.get(4)?,
                current: row.get(5)?,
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
        stmt.execute(rusqlite::named_params! { ":expires_at": SqlTimestamp(Timestamp::now()), ":id": session_id })?;
        Ok(())
    }
}
