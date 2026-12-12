use std::{sync::Arc, time::Duration};

use tokio::task::spawn_blocking;

use crate::app::models::{ProjectAccess, ProjectDisplaySettings};
use crate::app::{DuckDBConn, Liwan};

pub(crate) enum ReportError {
    ProjectNotFound,
    Invalid(&'static str),
    InvalidInput(anyhow::Error),
    RangeTooLong { max_range_days: i64 },
    Unavailable(&'static str),
    Timeout,
    Internal(anyhow::Error),
}

impl From<anyhow::Error> for ReportError {
    fn from(error: anyhow::Error) -> Self {
        Self::Internal(error)
    }
}

pub(super) type ReportResult<T> = Result<T, ReportError>;

/// Check project visibility and load the settings and entities used by reports.
pub(super) async fn report_project(
    app: &Arc<Liwan>,
    project_id: String,
    reader: ProjectAccess,
) -> ReportResult<(Vec<String>, ProjectDisplaySettings)> {
    let app = Arc::clone(app);
    spawn_blocking(move || {
        let project = app.projects.get(&project_id).map_err(|_| ReportError::ProjectNotFound)?;
        if !reader.allows(&project, false) {
            return Err(ReportError::ProjectNotFound);
        }
        let entities = app.projects.entity_ids(&project.id)?;
        let display = app.project_settings.get(&project.id)?;
        Ok((entities, display))
    })
    .await
    .map_err(anyhow::Error::from)?
}

/// Run a blocking report with the configured concurrency limit and timeout.
pub(super) async fn run_report<T, F>(app: &Arc<Liwan>, report: F) -> ReportResult<T>
where
    T: Send + 'static,
    F: FnOnce(&DuckDBConn) -> ReportResult<T> + Send + 'static,
{
    let deadline = tokio::time::Instant::now()
        .checked_add(Duration::from_secs(app.config.limits.report_timeout_seconds))
        .ok_or_else(|| anyhow::anyhow!("Configured report timeout is too large"))?;
    let permit = tokio::time::timeout_at(deadline, app.report_permits.clone().acquire_owned())
        .await
        .map_err(|_| ReportError::Unavailable("Timed out waiting to run report"))?
        .map_err(|_| ReportError::Unavailable("Report queue is closed"))?;
    let app = Arc::clone(app);
    // Keep the timeout running if the caller drops the report future.
    tokio::spawn(async move {
        let conn = spawn_blocking(move || {
            app.events_pool.get_timeout(deadline.saturating_duration_since(tokio::time::Instant::now()))
        })
        .await
        .map_err(anyhow::Error::from)?
        .map_err(|_| ReportError::Unavailable("Timed out waiting for a report connection"))?;
        if tokio::time::Instant::now() >= deadline {
            return Err(ReportError::Unavailable("Timed out waiting to run report"));
        }
        let interrupt = conn.interrupt_handle();
        let mut task = spawn_blocking(move || {
            let _permit = permit;
            let result = report(&conn);
            // Hold the connection until the caller has handled the timeout.
            (conn, result)
        });

        match tokio::time::timeout_at(deadline, &mut task).await {
            Ok(result) => result.map_err(anyhow::Error::from)?.1,
            Err(_) => {
                interrupt.interrupt();
                task.abort();
                Err(ReportError::Timeout)
            }
        }
    })
    .await
    .map_err(anyhow::Error::from)?
}
