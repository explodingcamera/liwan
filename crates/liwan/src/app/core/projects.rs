use anyhow::{Result, bail};

use crate::app::{SqlitePool, models};
use crate::utils::validate;

#[derive(Clone)]
pub struct LiwanProjects {
    pool: SqlitePool,
}

impl LiwanProjects {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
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
