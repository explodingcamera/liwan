use crate::app::{SqlitePool, models};
use crate::utils::hash::{hash_password, verify_password};
use crate::utils::validate;
use anyhow::{Result, bail};
use rusqlite::OptionalExtension;
use std::collections::HashSet;

#[derive(Clone)]
pub struct LiwanUsers {
    pool: SqlitePool,
}

/// Account details for the user list.
pub struct ListedUser {
    pub username: String,
    pub display_name: String,
    pub role: models::UserRole,
}

impl LiwanUsers {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    /// Check whether a user's password is correct
    pub fn check_login(&self, username: &str, password: &str) -> Result<bool> {
        let username = username.to_lowercase();
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare("select password_hash from users where username = ?")?;
        let hash: Option<String> = stmt.query_row([username], |row| row.get(0))?;
        Ok(hash.is_some_and(|hash| verify_password(password, &hash).is_ok()))
    }

    /// Return the effective display name and whether the user has a local password.
    pub(crate) fn account_details(&self, username: &str) -> Result<(String, bool)> {
        Ok(self.pool.get()?.query_row(
            "select coalesce(display_name, provider_display_name, username), password_hash is not null
             from users where username = ?",
            [username],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?)
    }

    /// Set a display name, or clear it to use the account's default.
    pub(crate) fn set_display_name(&self, username: &str, display_name: Option<&str>) -> Result<()> {
        self.pool.get()?.execute("update users set display_name = ? where username = ?", (display_name, username))?;
        Ok(())
    }

    /// Get a user by username
    pub fn get(&self, username: &str) -> Result<models::User> {
        let username = username.to_lowercase();
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare("select username, role from users where username = ?")?;
        let user = stmt.query_row([username], |row| {
            Ok(models::User {
                username: row.get("username")?,
                role: row.get::<_, String>("role")?.try_into().unwrap_or_default(),
                access: models::Access::default(),
            })
        });
        user.map_err(|_| anyhow::anyhow!("user not found"))
    }

    /// Build a user with their current team grants.
    pub(crate) fn resolve_access(conn: &rusqlite::Connection, username: String, role: String) -> Result<models::User> {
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

        let access = models::Access {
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
        };
        Ok(models::User { username, role: role.try_into().unwrap_or_default(), access })
    }

    /// Get all users
    pub fn all(&self) -> Result<Vec<ListedUser>> {
        let conn = self.pool.get()?;
        let mut stmt =
            conn.prepare("select username, coalesce(display_name, provider_display_name, username), role from users")?;
        let users = stmt.query_map([], |row| {
            Ok(ListedUser {
                username: row.get(0)?,
                display_name: row.get(1)?,
                role: row.get::<_, String>(2)?.try_into().unwrap_or_default(),
            })
        })?;
        Ok(users.collect::<rusqlite::Result<_>>()?)
    }

    /// Create a new user
    pub fn create(&self, username: &str, password: &str, role: models::UserRole) -> Result<()> {
        if !validate::is_valid_username(username) {
            bail!("invalid username");
        }
        let username = username.to_lowercase();
        let password_hash = hash_password(password)?;
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare_cached(
            "insert into users (username, password_hash, role) values (:username, :password_hash, :role)",
        )?;
        stmt.execute(rusqlite::named_params! {
            ":username": username,
            ":password_hash": password_hash,
            ":role": role.to_string(),
        })?;
        Ok(())
    }

    /// Apply changes to a user's role and memberships atomically.
    pub fn patch(&self, username: &str, role: Option<models::UserRole>, team_ids: Option<&[String]>) -> Result<bool> {
        let mut conn = self.pool.get()?;
        let tx = conn.transaction()?;
        if tx.execute(
            "update users set role = coalesce(?1, role) where username = ?2",
            rusqlite::params![role.map(|role| role.to_string()), username],
        )? == 0
        {
            return Ok(false);
        }
        if let Some(team_ids) = team_ids {
            let team_ids_json = serde_json::to_string(team_ids)?;
            let missing: Option<String> = tx
                .query_row(
                    "select value from json_each(?) where value not in (select id from teams) limit 1",
                    [&team_ids_json],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(team_id) = missing {
                bail!("team not found: {team_id}");
            }
            tx.execute("delete from team_users where username = ?", [username])?;
            tx.execute(
                "insert into team_users (team_id, username) select distinct value, ? from json_each(?)",
                rusqlite::params![username, team_ids_json],
            )?;
        }
        tx.commit()?;
        Ok(true)
    }

    /// Update a password and revoke other sessions. CLI resets may omit the current password and session.
    pub fn update_password(
        &self,
        username: &str,
        password: &str,
        current_password: Option<&str>,
        session_id: Option<&str>,
    ) -> Result<bool> {
        let username = username.to_lowercase();
        let Some(previous_hash) = self
            .pool
            .get()?
            .query_row("select password_hash from users where username = ?", [&username], |row| {
                row.get::<_, Option<String>>(0)
            })
            .optional()?
        else {
            return Ok(false);
        };
        if let Some(current_password) = current_password
            && previous_hash.as_deref().is_none_or(|hash| verify_password(current_password, hash).is_err())
        {
            return Ok(false);
        }
        let password_hash = hash_password(password)?;
        let mut conn = self.pool.get()?;
        let tx = conn.transaction()?;
        if tx.execute(
            "update users set password_hash = ? where username = ? and password_hash is ?",
            rusqlite::params![password_hash, username, previous_hash],
        )? == 0
        {
            return Ok(false);
        }
        tx.execute(
            "delete from sessions where lower(username) = ? and id != ?",
            [&username, session_id.unwrap_or_default()],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Delete a user, unless they are the last administrator.
    pub fn delete(&self, username: &str) -> Result<bool> {
        let username = username.to_lowercase();
        let mut conn = self.pool.get()?;
        let transaction = conn.transaction()?;
        let deleted = transaction.execute(
            "delete from users where username = ?1 and
             (role != 'admin' or exists(select 1 from users where role = 'admin' and username != ?1))",
            [&username],
        )?;
        if deleted == 0 {
            return Ok(false);
        }
        transaction.execute("delete from sessions where lower(username) = ?", [&username])?;
        transaction.execute("delete from team_users where username = ?", [&username])?;
        transaction.commit()?;
        Ok(true)
    }
}
