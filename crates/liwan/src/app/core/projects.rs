use anyhow::{Result, bail};
use rusqlite::OptionalExtension;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::app::{SqlitePool, models};
use crate::utils::validate;

#[derive(Clone)]
pub struct LiwanProjects {
    pool: SqlitePool,
}

/// A saved sequence of steps belonging to one project.
#[derive(Serialize, JsonSchema)]
pub(crate) struct Funnel {
    pub id: i64,
    #[serde(flatten)]
    pub definition: FunnelDefinition,
}

/// Editable name and ordered steps of a funnel.
#[derive(Deserialize, Serialize, JsonSchema)]
pub(crate) struct FunnelDefinition {
    #[schemars(length(min = 1, max = 100))]
    pub name: String,
    #[schemars(length(min = 2, max = 8))]
    pub steps: Vec<FunnelStep>,
}

/// An exact match on a pageview path or custom event name.
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub(crate) enum FunnelStep {
    Pageview(String),
    Event(String),
}

impl FunnelDefinition {
    /// Validate the funnel and trim whitespace from its display name.
    pub(crate) fn validate(&mut self) -> Result<()> {
        self.name = self.name.trim().to_owned();
        if self.name.is_empty() || self.name.chars().count() > 100 {
            bail!("Funnel names must be between 1 and 100 characters");
        }
        if !(2..=8).contains(&self.steps.len()) {
            bail!("Funnels must have between 2 and 8 steps");
        }
        for step in &self.steps {
            match step {
                FunnelStep::Pageview(path) if path.starts_with('/') && path.len() <= 2048 => {}
                FunnelStep::Event(name) if !name.trim().is_empty() && name.len() <= 255 && name != "pageview" => {}
                FunnelStep::Pageview(_) => bail!("Page paths must start with / and be at most 2048 bytes"),
                FunnelStep::Event(_) => bail!("Enter a custom event name of at most 255 bytes"),
            }
        }
        Ok(())
    }
}

impl Funnel {
    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        let steps: String = row.get(2)?;
        let steps = serde_json::from_str(&steps).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Text, Box::new(error))
        })?;
        Ok(Self { id: row.get(0)?, definition: FunnelDefinition { name: row.get(1)?, steps } })
    }
}

impl LiwanProjects {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    /// List saved funnels in creation order.
    pub(crate) fn funnels(&self, project_id: &str) -> Result<Vec<Funnel>> {
        let conn = self.pool.get()?;
        let mut stmt =
            conn.prepare_cached("select id, name, steps_json from project_funnels where project_id = ? order by id")?;
        Ok(stmt.query_map([project_id], Funnel::from_row)?.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Load a single funnel within a project.
    pub(crate) fn funnel(&self, project_id: &str, id: i64) -> Result<Option<Funnel>> {
        let conn = self.pool.get()?;
        Ok(conn
            .query_row(
                "select id, name, steps_json from project_funnels where project_id = ? and id = ?",
                rusqlite::params![project_id, id],
                Funnel::from_row,
            )
            .optional()?)
    }

    /// Save a new funnel if the project exists.
    pub(crate) fn create_funnel(&self, project_id: &str, definition: &FunnelDefinition) -> Result<bool> {
        let conn = self.pool.get()?;
        let steps = serde_json::to_string(&definition.steps)?;
        Ok(conn.execute(
            "insert into project_funnels (project_id, name, steps_json) select id, ?2, ?3 from projects where id = ?1",
            rusqlite::params![project_id, definition.name, steps],
        )? != 0)
    }

    /// Update a saved funnel within its project.
    pub(crate) fn update_funnel(&self, project_id: &str, id: i64, definition: &FunnelDefinition) -> Result<bool> {
        let conn = self.pool.get()?;
        let steps = serde_json::to_string(&definition.steps)?;
        Ok(conn.execute(
            "update project_funnels set name = ?, steps_json = ? where project_id = ? and id = ?",
            rusqlite::params![definition.name, steps, project_id, id],
        )? != 0)
    }

    /// Delete one funnel from its project.
    pub(crate) fn delete_funnel(&self, project_id: &str, id: i64) -> Result<bool> {
        let conn = self.pool.get()?;
        Ok(conn.execute(
            "delete from project_funnels where project_id = ? and id = ?",
            rusqlite::params![project_id, id],
        )? != 0)
    }

    /// Apply project metadata and membership changes in one transaction.
    pub fn patch(
        &self,
        project_id: &str,
        display_name: Option<&str>,
        visibility: Option<models::ProjectVisibility>,
        secret: Option<Option<&str>>,
        entity_ids: Option<&[String]>,
    ) -> Result<bool> {
        let mut conn = self.pool.get()?;
        let tx = conn.transaction()?;
        if tx.execute(
            "update projects set display_name = coalesce(?1, display_name), visibility = coalesce(?2, visibility),
              secret = case when ?3 then ?4 else secret end where id = ?5",
            rusqlite::params![display_name, visibility, secret.is_some(), secret.flatten(), project_id],
        )? == 0
        {
            return Ok(false);
        }
        if let Some(entity_ids) = entity_ids {
            tx.execute("delete from project_entities where project_id = ?", rusqlite::params![project_id])?;
            let mut exists = tx.prepare_cached("select 1 from entities where id = ? limit 1")?;
            for entity_id in entity_ids {
                if !exists.exists([entity_id])? {
                    bail!("entity not found: {entity_id}");
                }
                tx.execute(
                    "insert into project_entities (project_id, entity_id) values (:project_id, :entity_id)",
                    rusqlite::named_params! { ":project_id": project_id, ":entity_id": entity_id },
                )?;
            }
        }
        tx.commit()?;
        Ok(true)
    }

    /// Get all entities associated with a project
    pub fn entities(&self, project_id: &str) -> Result<Vec<models::Entity>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare_cached(
            "select e.id, e.display_name from entities e join project_entities pe on e.id = pe.entity_id where pe.project_id = ?",
        )?;
        let entities = stmt.query_map(rusqlite::params![project_id], |row| {
            Ok(models::Entity { id: row.get("id")?, display_name: row.get("display_name")? })
        })?;
        Ok(entities.collect::<Result<Vec<models::Entity>, rusqlite::Error>>()?)
    }

    /// Get all entity IDs associated with a project
    pub fn entity_ids(&self, project_id: &str) -> Result<Vec<String>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare_cached("select entity_id from project_entities where project_id = ?")?;
        let entities = stmt.query_map(rusqlite::params![project_id], |row| row.get("entity_id"))?;
        Ok(entities.collect::<Result<Vec<String>, rusqlite::Error>>()?)
    }

    /// Get a project by ID
    pub fn get(&self, id: &str) -> Result<models::Project> {
        let conn = self.pool.get()?;
        let project = conn
            .prepare("select id, display_name, visibility, secret from projects where id = ?")?
            .query_row(rusqlite::params![id], |row| {
                Ok(models::Project {
                    id: row.get("id")?,
                    display_name: row.get("display_name")?,
                    visibility: row.get("visibility")?,
                    secret: row.get("secret")?,
                })
            })?;
        Ok(project)
    }

    /// Get all projects
    pub fn all(&self) -> Result<Vec<models::Project>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare("select id, display_name, visibility, secret from projects")?;
        let projects = stmt.query_map([], |row| {
            Ok(models::Project {
                id: row.get("id")?,
                display_name: row.get("display_name")?,
                visibility: row.get("visibility")?,
                secret: row.get("secret")?,
            })
        })?;

        Ok(projects.collect::<Result<Vec<models::Project>, rusqlite::Error>>()?)
    }

    /// Create a new project
    pub fn create(&self, project: &models::Project, initial_entities: &[String]) -> Result<models::Project> {
        if project.id.is_empty() || !validate::is_valid_id(&project.id) {
            bail!("invalid project ID");
        }
        let mut conn = self.pool.get()?;
        let tx = conn.transaction()?;
        tx.execute(
            "insert into projects (id, display_name, visibility, secret) values (:id, :display_name, :visibility, :secret)",
            rusqlite::named_params! {
                ":id": project.id,
                ":display_name": project.display_name,
                ":visibility": project.visibility,
                ":secret": project.secret,
            },
        )?;
        {
            let mut exists = tx.prepare_cached("select 1 from entities where id = ? limit 1")?;
            for entity_id in initial_entities {
                if !exists.exists([entity_id])? {
                    bail!("entity not found: {entity_id}");
                }
                tx.execute(
                    "insert into project_entities (project_id, entity_id) values (:project_id, :entity_id)",
                    rusqlite::named_params! { ":project_id": project.id, ":entity_id": entity_id },
                )?;
            }
        }
        tx.commit()?;
        Ok(project.clone())
    }

    /// Delete a project and its entity memberships
    pub fn delete(&self, id: &str) -> Result<()> {
        let mut conn = self.pool.get()?;
        let tx = conn.transaction()?;
        tx.execute("delete from project_settings where project_id = ?", rusqlite::params![id])?;
        tx.execute("delete from api_key_projects where project_id = ?", rusqlite::params![id])?;
        tx.execute("delete from team_projects where project_id = ?", [id])?;
        tx.execute(
            "update oauth_connections
             set projects = (select json_group_array(value) from json_each(projects) where value <> ?1)
             where json_type(projects) = 'array'
               and exists (select 1 from json_each(projects) where value = ?1)",
            [id],
        )?;
        tx.execute("delete from projects where id = ?", rusqlite::params![id])?;
        tx.execute("delete from project_entities where project_id = ?", rusqlite::params![id])?;
        tx.commit()?;
        Ok(())
    }
}
