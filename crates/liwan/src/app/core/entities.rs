use anyhow::{Result, bail};
use quick_cache::sync::Cache;
use std::sync::Arc;

use crate::app::{SqlitePool, models};
use crate::utils::validate;

#[derive(Clone)]
pub struct LiwanEntities {
    pool: SqlitePool,
    existing: Arc<Cache<String, ()>>,
}

impl LiwanEntities {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool, existing: Arc::new(Cache::new(512)) }
    }

    /// Get all entities
    pub fn all(&self) -> Result<Vec<models::Entity>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare("select id, display_name from entities")?;
        let entities = stmt
            .query_map([], |row| Ok(models::Entity { id: row.get("id")?, display_name: row.get("display_name")? }))?;
        Ok(entities.collect::<Result<Vec<models::Entity>, rusqlite::Error>>()?)
    }

    /// Create a new entity
    pub fn create(&self, entity: &models::Entity, initial_projects: &[String]) -> Result<()> {
        if !validate::is_valid_id(&entity.id) {
            bail!("invalid entity ID");
        }

        let mut conn = self.pool.get()?;
        let tx = conn.transaction()?;
        tx.execute(
            "insert into entities (id, display_name) values (:id, :display_name)",
            rusqlite::named_params! { ":id": entity.id, ":display_name": entity.display_name },
        )?;
        {
            let mut exists = tx.prepare_cached("select 1 from projects where id = ? limit 1")?;
            for project_id in initial_projects {
                if !exists.exists([project_id])? {
                    bail!("project not found: {project_id}");
                }
                tx.execute(
                    "insert into project_entities (project_id, entity_id) values (:project_id, :entity_id)",
                    rusqlite::named_params! { ":project_id": project_id, ":entity_id": entity.id },
                )?;
            }
        }
        tx.commit()?;
        self.existing.insert(entity.id.clone(), ());
        Ok(())
    }

    /// Apply entity metadata and membership changes in one transaction.
    pub fn patch(&self, entity_id: &str, display_name: Option<&str>, project_ids: Option<&[String]>) -> Result<bool> {
        let mut conn = self.pool.get()?;
        let tx = conn.transaction()?;
        if tx.execute(
            "update entities set display_name = coalesce(?1, display_name) where id = ?2",
            rusqlite::params![display_name, entity_id],
        )? == 0
        {
            return Ok(false);
        }
        if let Some(project_ids) = project_ids {
            tx.execute("delete from project_entities where entity_id = ?", rusqlite::params![entity_id])?;
            let mut exists = tx.prepare_cached("select 1 from projects where id = ? limit 1")?;
            for project_id in project_ids {
                if !exists.exists([project_id])? {
                    bail!("project not found: {project_id}");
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

    /// Delete an entity without removing associated events
    pub fn delete(&self, id: &str) -> Result<()> {
        let mut conn = self.pool.get()?;
        let tx = conn.transaction()?;
        tx.execute("delete from api_key_entities where entity_id = ?", rusqlite::params![id])?;
        tx.execute("delete from team_entities where entity_id = ?", [id])?;
        tx.execute("delete from entity_settings where entity_id = ?", rusqlite::params![id])?;
        tx.execute("delete from entities where id = ?", rusqlite::params![id])?;
        tx.execute("delete from project_entities where entity_id = ?", rusqlite::params![id])?;
        tx.commit()?;
        self.existing.remove(id);
        Ok(())
    }

    /// Get all projects associated with an entity
    pub fn projects(&self, entity_id: &str) -> Result<Vec<models::Project>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare_cached(
            "select p.id, p.display_name, p.visibility, p.secret from projects p join project_entities pe on p.id = pe.project_id where pe.entity_id = ?",
        )?;
        let projects = stmt.query_map(rusqlite::params![entity_id], |row| {
            Ok(models::Project {
                id: row.get("id")?,
                display_name: row.get("display_name")?,
                visibility: row.get("visibility")?,
                secret: row.get("secret")?,
            })
        })?;
        Ok(projects.collect::<Result<Vec<models::Project>, rusqlite::Error>>()?)
    }

    /// Check if an entity exists
    pub fn exists(&self, id: &str) -> Result<bool> {
        if self.existing.get(id).is_some() {
            return Ok(true);
        }

        let conn = self.pool.get()?;
        let mut stmt = conn.prepare_cached("select 1 from entities where id = ? limit 1")?;
        let exists = stmt.exists([id])?;
        if exists {
            self.existing.insert(id.to_string(), ());
        }
        Ok(exists)
    }
}
