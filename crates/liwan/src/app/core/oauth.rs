use anyhow::Result;
use jiff::Timestamp;
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use url::Url;

use super::LiwanUsers;
use crate::app::SqlitePool;
use crate::app::models::{AccessScope, Project};
use crate::utils::hash::session_token;
use crate::utils::validate::can_enumerate_project;

const ACCESS_TOKEN_PREFIX: &str = "liw_s_";
const REFRESH_TOKEN_PREFIX: &str = "liw_r_";
pub(crate) const ACCESS_TOKEN_SECONDS: i64 = 900;

/// Stores OAuth grants for MCP.
#[derive(Clone)]
pub struct LiwanOAuth {
    pool: SqlitePool,
    resource: Url,
    allowed_client_ids: Option<Vec<String>>,
}

/// Validated client details for the consent screen.
pub(crate) struct PendingConsent<'a> {
    pub client_id: &'a str,
    pub name: &'a str,
    pub redirect_uri: &'a str,
    pub challenge: &'a str,
    pub state: Option<&'a str>,
}

/// Redirect details after the consent decision.
pub(crate) struct ConsentDecision {
    pub redirect_uri: Url,
    pub state: Option<String>,
    pub code: Option<String>,
}

/// An authorization code or refresh token supplied by a client.
pub(crate) enum TokenGrant {
    Code { code: String, redirect_uri: String, challenge: String },
    Refresh(String),
}

/// Newly issued secrets. Only their hashes are persisted.
pub(crate) struct OAuthTokens {
    pub access_token: String,
    pub refresh_token: String,
}

/// An active connection without token secrets.
pub(crate) struct OAuthConnection {
    pub id: String,
    pub name: String,
    pub projects: AccessScope,
    pub expires_at: Timestamp,
    pub last_used_at: Option<Timestamp>,
}

impl LiwanOAuth {
    /// Set up the OAuth store with an optional client allowlist.
    pub(in crate::app) fn new(pool: SqlitePool, resource: Url, allowed_client_ids: Option<Vec<String>>) -> Self {
        Self { pool, resource, allowed_client_ids }
    }

    /// Return the canonical OAuth resource URL.
    pub(crate) fn resource(&self) -> &str {
        self.resource.as_str()
    }

    /// Check the operator's client allowlist.
    pub(crate) fn allows_client(&self, id: &str) -> bool {
        self.allowed_client_ids.as_ref().is_none_or(|ids| ids.iter().any(|entry| entry == id))
    }

    /// Save a pending request and return a one-time consent token.
    pub(crate) fn prepare(&self, username: &str, request: PendingConsent<'_>) -> Result<String> {
        let consent = session_token();
        let mut conn = self.pool.get()?;
        let tx = conn.transaction()?;
        tx.execute("delete from oauth_connections where expires <= unixepoch()", [])?;
        tx.execute(
            "insert into oauth_connections
             (id, username, name, client_id, redirect_uri, resource, challenge, state, projects, permission, consent_hash, expires)
             values (?, ?, ?, ?, ?, ?, ?, ?, '\"all\"', 'project:read', ?, unixepoch()+600)",
            params![
                session_token(), username, request.name, request.client_id, request.redirect_uri,
                self.resource(), request.challenge, request.state, hash(&consent),
            ],
        )?;
        tx.commit()?;
        Ok(consent)
    }

    /// Consume the consent token. Approval issues an authorization code.
    pub(crate) fn decide(
        &self,
        username: &str,
        consent: &str,
        projects: Option<AccessScope>,
    ) -> Result<Option<ConsentDecision>> {
        let mut conn = self.pool.get()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let pending = tx
            .query_row(
                "select id, client_id, redirect_uri, state from oauth_connections
             where username = ? and consent_hash = ? and resource = ? and expires > unixepoch()",
                params![username, hash(consent), self.resource()],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get(3)?)),
            )
            .optional()?;
        let Some((id, client_id, uri, state)) = pending else { return Ok(None) };
        if !self.allows_client(&client_id) {
            return Ok(None);
        }
        let redirect_uri = Url::parse(&uri)?;
        let code = if let Some(mut projects) = projects {
            if let AccessScope::Selected(ids) = &mut projects {
                ids.sort();
                ids.dedup();
                if ids.is_empty() {
                    return Ok(None);
                }
                let role = tx.query_row("select role from users where username = ?", [username], |row| row.get(0))?;
                let user = LiwanUsers::resolve_access(&tx, username.to_owned(), role)?;
                let mut stmt =
                    tx.prepare("select id, visibility from projects where id in (select value from json_each(?))")?;
                let mut rows = stmt.query([serde_json::to_string(ids)?])?;
                let mut visible = 0;
                while let Some(row) = rows.next()? {
                    let project =
                        Project { id: row.get(0)?, visibility: row.get(1)?, display_name: String::new(), secret: None };
                    visible += usize::from(can_enumerate_project(&project, Some(&user)));
                }
                if visible != ids.len() {
                    return Ok(None);
                }
            }
            let code = session_token();
            tx.execute(
                "update oauth_connections set projects = ?, code_hash = ?, consent_hash = null,
                     expires = unixepoch()+120 where id = ?",
                params![serde_json::to_string(&projects)?, hash(&code), id],
            )?;
            Some(code)
        } else {
            tx.execute("delete from oauth_connections where id = ?", [id])?;
            None
        };
        tx.commit()?;
        Ok(Some(ConsentDecision { redirect_uri, state, code }))
    }

    /// Consume a code or rotate a refresh token in a single update.
    pub(crate) fn exchange(&self, client_id: &str, grant: TokenGrant) -> Result<Option<OAuthTokens>> {
        if !self.allows_client(client_id) {
            return Ok(None);
        }
        let access_token = format!("{ACCESS_TOKEN_PREFIX}{}", session_token());
        let refresh_token = format!("{REFRESH_TOKEN_PREFIX}{}", session_token());
        let access_hash = hash(&access_token);
        let refresh_hash = hash(&refresh_token);
        let conn = self.pool.get()?;
        let changed = match grant {
            TokenGrant::Code { code, redirect_uri, challenge } => conn.execute(
                "update oauth_connections
                 set access_hash = ?, refresh_hash = ?, access_expires = unixepoch()+?, expires = unixepoch()+2592000,
                     code_hash = null, challenge = null, redirect_uri = null, state = null
                 where code_hash = ? and client_id = ? and resource = ? and redirect_uri = ? and challenge = ?
                     and expires > unixepoch()",
                params![
                    access_hash,
                    refresh_hash,
                    ACCESS_TOKEN_SECONDS,
                    hash(&code),
                    client_id,
                    self.resource(),
                    redirect_uri,
                    challenge
                ],
            )?,
            TokenGrant::Refresh(token) => conn.execute(
                "update oauth_connections set access_hash = ?, refresh_hash = ?, access_expires = unixepoch()+?
                 where refresh_hash = ? and client_id = ? and resource = ? and expires > unixepoch()",
                params![access_hash, refresh_hash, ACCESS_TOKEN_SECONDS, hash(&token), client_id, self.resource()],
            )?,
        };
        Ok((changed == 1).then_some(OAuthTokens { access_token, refresh_token }))
    }

    /// List active connections without exposing token hashes.
    pub(crate) fn list(&self, username: &str) -> Result<Vec<OAuthConnection>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare(
            "select id, name, projects, expires, last_used from oauth_connections
             where username = ? and client_id is not null and access_hash is not null
                 and expires > unixepoch() order by name, id",
        )?;
        let rows = stmt.query_map([username], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get::<_, String>(2)?, row.get(3)?, row.get::<_, Option<i64>>(4)?))
        })?;
        rows.map(|row| {
            let (id, name, projects, expires, last_used) = row?;
            Ok(OAuthConnection {
                id,
                name,
                projects: serde_json::from_str(&projects)?,
                expires_at: Timestamp::from_second(expires)?,
                last_used_at: last_used.map(Timestamp::from_second).transpose()?,
            })
        })
        .collect()
    }

    /// Revoke the account's connection by ID, or all its connections if no ID is given.
    pub(crate) fn revoke(&self, username: &str, id: Option<&str>) -> Result<()> {
        let conn = self.pool.get()?;
        if let Some(id) = id {
            conn.execute("delete from oauth_connections where username = ? and id = ?", (username, id))?;
        } else {
            conn.execute("delete from oauth_connections where username = ?", [username])?;
        }
        Ok(())
    }
}

fn hash(secret: &str) -> String {
    blake3::hash(secret.as_bytes()).to_hex().to_string()
}
