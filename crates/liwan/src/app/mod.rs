pub mod core;
mod db;
pub mod models;

use std::sync::Arc;

use anyhow::{Context, Result};
use duckdb::DuckdbConnectionManager;

use crate::config::Config;
use crate::utils::r2d2_sqlite::SqliteConnectionManager;
use crate::utils::writable::check_directory_writable;

use core::oauth::LiwanOAuth;
use core::*;

pub type DuckDBConn = r2d2::PooledConnection<DuckdbConnectionManager>;
pub type DuckDBPool = r2d2::Pool<DuckdbConnectionManager>;
pub type SqlitePool = r2d2::Pool<SqliteConnectionManager>;

/// Keep the registered callback path so existing identity providers continue to work.
pub(crate) const OIDC_CALLBACK: &str = "/api/dashboard/auth/external/callback";

pub struct Liwan {
    pub(crate) events_pool: DuckDBPool,
    pub(crate) report_permits: Arc<tokio::sync::Semaphore>,

    pub events: LiwanEvents,
    pub api_keys: LiwanApiKeys,
    pub oauth: LiwanOAuth,
    pub users: LiwanUsers,
    pub sessions: LiwanSessions,
    pub external_auth: LiwanExternalAuth,
    pub onboarding: LiwanOnboarding,
    pub entities: LiwanEntities,
    pub projects: LiwanProjects,
    pub teams: LiwanTeams,
    pub settings: LiwanSettings,
    pub project_settings: LiwanProjectSettings,
    pub geoip: Arc<core::LiwanGeoIP>,
    pub config: Config,
}

#[rustfmt::skip]
mod embedded {
    pub(super) mod app { refinery::embed_migrations!("src/migrations/app"); }
    pub(super) mod events { refinery::embed_migrations!("src/migrations/events"); }
}

impl Liwan {
    pub fn try_new(config: Config) -> Result<Arc<Self>> {
        tracing::debug!("Initializing app");
        let dir = std::path::Path::new(&config.data_dir);

        if !dir.exists() {
            tracing::debug!(path = config.data_dir, "Creating data directory since it doesn't exist");
            std::fs::create_dir_all(dir).context("Failed to create data directory")?;
        }
        check_directory_writable(dir);

        tracing::debug!("Initializing databases");
        let conn_app = db::init_sqlite(&dir.join("liwan-app.sqlite"), embedded::app::migrations::runner())?;
        let conn_events = db::init_duckdb(
            &dir.join("liwan-events.duckdb"),
            config.duckdb.clone(),
            embedded::events::migrations::runner(),
        )?;

        Self::from_pools(config, conn_app, conn_events)
    }

    pub fn new_memory(config: Config) -> Result<Arc<Self>> {
        tracing::debug!("Initializing app in memory");
        let conn_app = db::init_sqlite_mem(embedded::app::migrations::runner())?;
        let conn_events = db::init_duckdb_mem(embedded::events::migrations::runner())?;

        Self::from_pools(config, conn_app, conn_events)
    }

    fn from_pools(config: Config, conn_app: SqlitePool, conn_events: DuckDBPool) -> Result<Arc<Self>> {
        Ok(Self {
            geoip: core::LiwanGeoIP::try_new(config.clone())?.into(),

            events: LiwanEvents::try_new(conn_events.clone(), conn_app.clone(), config.visitor_group_rotation_hour)?,
            api_keys: LiwanApiKeys::new(conn_app.clone()),
            onboarding: LiwanOnboarding::try_new(&conn_app)?,
            sessions: LiwanSessions::new(conn_app.clone()),
            external_auth: LiwanExternalAuth::try_new(conn_app.clone(), config.public_url(OIDC_CALLBACK)?)?,
            entities: LiwanEntities::new(conn_app.clone()),
            projects: LiwanProjects::new(conn_app.clone()),
            teams: LiwanTeams::new(conn_app.clone()),
            settings: LiwanSettings::try_new(conn_app.clone())?,
            project_settings: LiwanProjectSettings::new(conn_app.clone()),
            users: LiwanUsers::new(conn_app.clone()),
            oauth: LiwanOAuth::new(conn_app, config.public_url("/mcp")?, config.mcp.allowed_client_ids.clone()),

            events_pool: conn_events,
            report_permits: Arc::new(tokio::sync::Semaphore::new(config.limits.report_max_concurrency)),
            config,
        }
        .into())
    }

    pub fn events_conn(&self) -> Result<DuckDBConn> {
        Ok(self.events_pool.get()?)
    }

    pub fn run_background_tasks(&self) {
        if !self.config.disable_ntp_check {
            tokio::task::spawn(async {
                if let Ok(result) = rsntp::AsyncSntpClient::new().synchronize("pool.ntp.org").await {
                    let offset_seconds = result.clock_offset().as_secs_f64();
                    if offset_seconds.abs() >= 5.0 * 60.0 {
                        tracing::warn!(
                            offset_seconds,
                            "System clock is not synchronized; analytics timestamps may be inaccurate"
                        );
                    }
                }
            });
        }
        tokio::task::spawn(core::keep_updated(self.geoip.clone()));
    }

    pub fn shutdown(&self) -> Result<()> {
        self.events_pool.get()?.execute("FORCE CHECKPOINT", [])?; // normal checkpoints don't seem to work consistently on shutdown
        tracing::info!("Shutting down");
        Ok(())
    }
}

#[cfg(any(debug_assertions, test))]
impl Liwan {
    pub fn seed_database(&self, count_per_entity: usize) -> Result<()> {
        use jiff::{SignedDuration, Timestamp};
        use models::{AccessPermission, AccessScope, ApiKeyExpiration, UserRole};

        let entities = vec![
            ("entity-1", "Entity 1", "example.com", vec!["public-project".to_string(), "private-project".to_string()]),
            // ("entity-2", "Entity 2", "test.example.com", vec!["private-project".to_string()]),
            // ("entity-3", "Entity 3", "example.org", vec!["public-project".to_string()]),
        ];
        let projects = [("public-project", "Public Project", true), ("private-project", "Private Project", false)];
        let users = [("admin", "admin", UserRole::Admin), ("user", "user", UserRole::User)];

        for (username, password, role) in users {
            self.users.create(username, password, role)?;
        }

        for (project_id, display_name, public) in projects {
            self.projects.create(
                &models::Project {
                    id: project_id.to_string(),
                    display_name: display_name.to_string(),
                    visibility: if public {
                        models::ProjectVisibility::Public
                    } else {
                        models::ProjectVisibility::Private
                    },
                    secret: None,
                },
                &[],
            )?;
        }

        let start = Timestamp::now().checked_sub(SignedDuration::from_hours(8760)).unwrap();
        let end = Timestamp::now();
        for (entity_id, display_name, fqdn, project_ids) in entities {
            self.entities.create(
                &models::Entity { id: entity_id.to_string(), display_name: display_name.to_string() },
                &project_ids,
            )?;
            let now = std::time::Instant::now();
            let mut funnel_events = Vec::new();
            if count_per_entity > 0 {
                for (name, steps) in [
                    (
                        "Pricing to signup",
                        [("/pricing", "pageview", 60), ("/signup", "pageview", 36), ("/signup", "signup", 20)],
                    ),
                    (
                        "Checkout",
                        [
                            ("/cart", "pageview", 50),
                            ("/checkout", "checkout_started", 30),
                            ("/checkout", "purchase", 12),
                        ],
                    ),
                ] {
                    use core::{FunnelDefinition, FunnelStep};
                    let definition = FunnelDefinition {
                        name: name.into(),
                        steps: steps
                            .iter()
                            .map(|&(path, event, _)| {
                                if event == "pageview" {
                                    FunnelStep::Pageview(path.into())
                                } else {
                                    FunnelStep::Event(event.into())
                                }
                            })
                            .collect(),
                    };
                    for project_id in &project_ids {
                        self.projects.create_funnel(project_id, &definition)?;
                    }
                    funnel_events.extend((0..steps[0].2).flat_map(|visitor| {
                        steps.into_iter().enumerate().filter_map(move |(step, (path, event, reached))| {
                            (visitor < reached).then(|| models::Event {
                                entity_id: entity_id.into(),
                                visitor_group_id: format!("seed-{name}-{visitor}"),
                                event: event.into(),
                                created_at: end - SignedDuration::from_secs(3600 - 20 * visitor - 60 * step as i64),
                                fqdn: Some(fqdn.into()),
                                path: Some(path.into()),
                                track_sessions: true,
                                ..Default::default()
                            })
                        })
                    }));
                }
            }
            let events = crate::utils::seed::random_events((start, end), entity_id, fqdn, count_per_entity);
            self.events.append(events.chain(funnel_events))?;
            tracing::info!("Seeded entity {} in {:?}", entity_id, now.elapsed());
        }

        let (key, _) = self.api_keys.create(
            "Expired example",
            &AccessScope::Selected(vec!["entity-1".into()]),
            &AccessScope::Selected(vec![]),
            &[AccessPermission::EventsBatch],
            ApiKeyExpiration::SevenDays,
        )?;
        self.api_keys.expire_for_seed(&key.id)?;

        Ok(())
    }
}
