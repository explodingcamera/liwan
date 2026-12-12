use anyhow::{Result, bail};
use rand::distr::{Alphanumeric, SampleString};
use std::collections::HashSet;

use crate::app::{
    SqlitePool,
    core::GroupTeamMapping,
    models::{Access, AccessPermission, AccessScope, Team},
};

#[derive(Clone)]
pub struct LiwanTeams {
    pool: SqlitePool,
}

impl LiwanTeams {
    /// Create a team store.
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    /// List teams with their members and granted projects.
    pub fn all(&self) -> Result<Vec<Team>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare(
            "select id, display_name, all_entities, all_projects, permissions_json,
                (select json_group_array(username) from team_users where team_id = teams.id),
                (select json_group_array(project_id) from team_projects where team_id = teams.id),
                (select json_group_array(entity_id) from team_entities where team_id = teams.id)
             from teams order by display_name, id",
        )?;
        let teams = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, bool>(2)?,
                row.get::<_, bool>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
            ))
        })?;
        let mut result = Vec::new();
        for team in teams {
            let (id, display_name, all_entities, all_projects, permissions, users, projects, entities) = team?;
            result.push(Team {
                id,
                display_name,
                users: serde_json::from_str(&users)?,
                access: Access {
                    entities: AccessScope::from_db(all_entities, &entities)?,
                    projects: AccessScope::from_db(all_projects, &projects)?,
                    permissions: serde_json::from_str::<HashSet<AccessPermission>>(&permissions)?,
                },
            });
        }
        Ok(result)
    }

    /// Create a team with a stable ID.
    pub fn create(&self, display_name: &str) -> Result<String> {
        if display_name.trim().is_empty() {
            bail!("team name cannot be empty");
        }
        let id = Alphanumeric.sample_string(&mut rand::rng(), 16);
        self.pool.get()?.execute("insert into teams (id, display_name) values (?, ?)", (&id, display_name.trim()))?;
        Ok(id)
    }

    /// Apply changes to a team's name, members, and grants atomically.
    pub fn patch(
        &self,
        id: &str,
        display_name: Option<&str>,
        users: Option<&[String]>,
        projects: Option<&AccessScope>,
        entities: Option<&AccessScope>,
    ) -> Result<bool> {
        let display_name = display_name.map(str::trim);
        if display_name == Some("") {
            bail!("team name cannot be empty");
        }
        let mut conn = self.pool.get()?;
        let tx = conn.transaction()?;
        if tx.execute(
            "update teams set display_name = coalesce(?1, display_name), all_projects = coalesce(?2, all_projects) where id = ?3",
            rusqlite::params![display_name, projects.map(|scope| matches!(scope, AccessScope::All)), id],
        )? == 0 {
            return Ok(false);
        }
        if let Some(users) = users {
            tx.execute("delete from team_users where team_id = ?", [id])?;
            for username in users {
                if !tx.prepare_cached("select 1 from users where username = ?")?.exists([username])? {
                    bail!("user not found: {username}");
                }
                tx.execute("insert or ignore into team_users (team_id, username) values (?, ?)", (id, username))?;
            }
        }
        if let Some(projects) = projects {
            tx.execute("delete from team_projects where team_id = ?", [id])?;
            if let AccessScope::Selected(ids) = projects {
                for project_id in ids {
                    if !tx.prepare_cached("select 1 from projects where id = ?")?.exists([project_id])? {
                        bail!("project not found: {project_id}");
                    }
                    tx.execute(
                        "insert or ignore into team_projects (team_id, project_id) values (?, ?)",
                        (id, project_id),
                    )?;
                }
            }
        }
        if let Some(entities) = entities {
            tx.execute(
                "update teams set all_entities = ? where id = ?",
                rusqlite::params![matches!(entities, AccessScope::All), id],
            )?;
            tx.execute("delete from team_entities where team_id = ?", [id])?;
            if let AccessScope::Selected(ids) = entities {
                for entity_id in ids {
                    if !tx.prepare_cached("select 1 from entities where id = ?")?.exists([entity_id])? {
                        bail!("entity not found: {entity_id}");
                    }
                    tx.execute(
                        "insert or ignore into team_entities (team_id, entity_id) values (?, ?)",
                        (id, entity_id),
                    )?;
                }
            }
        }
        tx.commit()?;
        Ok(true)
    }

    /// Delete a team and revoke its grants.
    pub fn delete(&self, id: &str) -> Result<()> {
        let mut conn = self.pool.get()?;
        let tx = conn.transaction()?;
        let (default_team_id, mappings): (Option<String>, String) = tx.query_row(
            "select default_team_id, group_team_mappings from external_auth_settings where id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let mut mappings: Vec<GroupTeamMapping> = serde_json::from_str(&mappings)?;
        mappings.retain(|mapping| mapping.team_id != id);
        tx.execute(
            "update external_auth_settings set default_team_id = ?, group_team_mappings = ? where id = 1",
            rusqlite::params![default_team_id.filter(|team_id| team_id != id), serde_json::to_string(&mappings)?],
        )?;
        tx.execute("delete from team_users where team_id = ?", [id])?;
        tx.execute("delete from team_projects where team_id = ?", [id])?;
        tx.execute("delete from team_entities where team_id = ?", [id])?;
        tx.execute("delete from teams where id = ?", [id])?;
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::app::{
        Liwan,
        core::GroupTeamMapping,
        models::{AccessPermission, AccessScope, Entity, Project, ProjectVisibility, UserRole},
    };
    use crate::config::Config;
    use crate::utils::validate::{can_enumerate_project, can_view_project};

    #[tokio::test]
    async fn deleting_team_clears_external_auth_assignments() {
        let app = Liwan::new_memory(Config::default()).unwrap();
        let deleted = app.teams.create("Deleted").unwrap();
        let retained = app.teams.create("Retained").unwrap();
        let mut settings = app.external_auth.settings().unwrap();
        settings.group_claim_name = "groups".into();
        settings.default_team_id = Some(deleted.clone());
        settings.group_team_mappings = vec![
            GroupTeamMapping { group_id: "old".into(), team_id: deleted.clone() },
            GroupTeamMapping { group_id: "current".into(), team_id: retained.clone() },
        ];
        app.external_auth.update_settings(&settings).await.unwrap();

        app.teams.delete(&deleted).unwrap();

        let settings = app.external_auth.settings().unwrap();
        assert_eq!(settings.default_team_id, None);
        assert_eq!(
            settings.group_team_mappings,
            vec![GroupTeamMapping { group_id: "current".into(), team_id: retained }]
        );
    }

    #[test]
    fn team_grants_follow_membership_and_project_changes() {
        let app = Liwan::new_memory(Config::default()).unwrap();
        app.users.create("alice", "password", UserRole::User).unwrap();
        let project = Project {
            id: "private".into(),
            display_name: "Private".into(),
            visibility: ProjectVisibility::Private,
            secret: None,
        };
        app.projects.create(&project, &[]).unwrap();
        let other = Project { id: "other".into(), ..project.clone() };
        app.projects.create(&other, &[]).unwrap();
        app.entities.create(&Entity { id: "site".into(), display_name: "Site".into() }, &[]).unwrap();
        assert!(app.teams.create(" ").is_err());
        let editors_id = app.teams.create("Editors").unwrap();
        let session = "test-session";
        app.sessions
            .create(session, "alice", jiff::Timestamp::now() + jiff::SignedDuration::from_hours(1), None, None, None)
            .unwrap();
        assert!(!can_view_project(&project, app.sessions.get(session).unwrap().as_ref()));
        app.teams
            .patch(
                &editors_id,
                Some("Reviewers"),
                Some(&["alice".into()]),
                Some(&AccessScope::Selected(vec![])),
                Some(&AccessScope::Selected(vec!["site".into()])),
            )
            .unwrap();
        assert!(matches!(&app.teams.all().unwrap()[0].access.entities, AccessScope::Selected(ids) if ids == &["site"]));
        let scoped_user = app.sessions.get(session).unwrap().unwrap();
        assert!(matches!(&scoped_user.access.entities, AccessScope::Selected(ids) if ids == &["site"]));
        assert!(!scoped_user.can_read_entity("site"));
        assert!(!can_view_project(&project, Some(&scoped_user)));

        app.teams
            .patch(
                &editors_id,
                Some("Reviewers"),
                Some(&["alice".into()]),
                Some(&AccessScope::Selected(vec!["private".into()])),
                None,
            )
            .unwrap();
        let user = app.sessions.get(session).unwrap().unwrap();
        assert!(can_view_project(&project, Some(&user)));
        assert!(!can_view_project(&other, Some(&user)));
        assert!(matches!(user.access.projects, AccessScope::Selected(_)));
        assert!(can_enumerate_project(&project, Some(&user)));
        assert_eq!(app.teams.all().unwrap()[0].display_name, "Reviewers");
        assert!(app.teams.all().unwrap()[0].access.permissions.contains(&AccessPermission::ProjectRead));
        let auditors_id = app.teams.create("Auditors").unwrap();
        app.teams
            .patch(
                &auditors_id,
                Some("Auditors"),
                Some(&["alice".into()]),
                Some(&AccessScope::Selected(vec!["private".into()])),
                None,
            )
            .unwrap();
        assert!(
            matches!(&app.sessions.get(session).unwrap().unwrap().access.projects, AccessScope::Selected(ids) if ids == &["private"])
        );

        assert!(
            app.teams
                .patch(
                    &editors_id,
                    Some("Reviewers"),
                    Some(&["missing".into()]),
                    Some(&AccessScope::Selected(vec![])),
                    None
                )
                .is_err()
        );
        assert!(can_view_project(&project, app.sessions.get(session).unwrap().as_ref()));
        app.teams
            .patch(
                &editors_id,
                Some("Reviewers"),
                Some(&["alice".into()]),
                Some(&AccessScope::All),
                Some(&AccessScope::All),
            )
            .unwrap();
        let editors = app.teams.all().unwrap().into_iter().find(|team| team.id == editors_id).unwrap();
        assert!(matches!(editors.access.projects, AccessScope::All));
        assert!(matches!(editors.access.entities, AccessScope::All));
        let all_user = app.sessions.get(session).unwrap().unwrap();
        assert!(matches!(all_user.access.projects, AccessScope::All));
        assert!(matches!(all_user.access.entities, AccessScope::All));
        assert!(can_view_project(&other, Some(&all_user)));
        app.teams
            .patch(&editors_id, Some("Reviewers"), Some(&["alice".into()]), Some(&AccessScope::Selected(vec![])), None)
            .unwrap();
        let editors = app.teams.all().unwrap().into_iter().find(|team| team.id == editors_id).unwrap();
        assert!(matches!(editors.access.entities, AccessScope::All));
        assert!(can_view_project(&project, app.sessions.get(session).unwrap().as_ref()));
        assert!(!can_view_project(&other, app.sessions.get(session).unwrap().as_ref()));
        app.teams.delete(&auditors_id).unwrap();
        assert!(!can_view_project(&project, app.sessions.get(session).unwrap().as_ref()));
        app.teams.delete(&editors_id).unwrap();
        assert!(!can_view_project(&project, app.sessions.get(session).unwrap().as_ref()));
    }
}
