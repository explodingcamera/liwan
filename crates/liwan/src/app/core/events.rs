use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use arc_swap::ArcSwap;
use duckdb::{Connection, Result as DuckResult, params};
use futures_util::{FutureExt, StreamExt};
use jiff::tz::{Offset, TimeZone};
use jiff::{SignedDuration, Timestamp};
use rand::distr::{SampleString, StandardUniform};
use tokio::sync::mpsc::Receiver;
use tokio_util::time::DelayQueue;

use crate::app::models::{CustomData, Event, EventExit, GeoDetail, ResolvedCollectionSettings, event_params};
use crate::app::{DuckDBPool, SqlitePool};
use crate::utils::duckdb::{ParamVec, repeat_vars};
use crate::utils::timestamp::SqlTimestamp;

const EVENT_EXIT_DELAY: std::time::Duration = std::time::Duration::from_secs(30);

#[derive(Clone)]
pub struct LiwanEvents {
    duckdb: DuckDBPool,
    sqlite: SqlitePool,
    daily_salt: Arc<ArcSwap<(String, Timestamp)>>,
    visitor_group_rotation_hour: u8,
    /// Per-entity cache for [`LiwanEvents::custom_data`], updated as events are appended
    custom_data: Arc<Mutex<HashMap<String, CustomData>>>,
}

#[derive(Debug, Clone, Default)]
pub struct PruneStats {
    pub total_events: u64,
    pub deleted_events: u64,
    pub cleared_utm_events: u64,
    pub cleared_geo_events: u64,
    pub cleared_session_events: u64,
}

impl LiwanEvents {
    pub fn try_new(duckdb: DuckDBPool, sqlite: SqlitePool, visitor_group_rotation_hour: u8) -> Result<Self> {
        let daily_salt: (String, Timestamp) = {
            tracing::debug!("Loading visitor group salt");
            sqlite.get()?.query_row("select salt, updated_at from salts where id = 1", [], |row| {
                let updated_at = row.get(1).or_else(|timestamp_error| {
                    // The initial migration and SQLite's datetime() default omit the UTC offset.
                    Offset::UTC.to_timestamp(row.get(1)?).map_err(|_| timestamp_error)
                })?;
                Ok((row.get(0)?, updated_at))
            })?
        };
        Ok(Self {
            duckdb,
            sqlite,
            daily_salt: ArcSwap::new(daily_salt.into()).into(),
            visitor_group_rotation_hour,
            custom_data: Default::default(),
        })
    }

    /// Get the visitor group salt, generating a new one after the daily local rotation time
    pub fn get_salt(&self) -> Result<String> {
        let (salt, updated_at) = &**self.daily_salt.load();

        let now = Timestamp::now();
        if should_rotate_salt(*updated_at, now, self.visitor_group_rotation_hour, TimeZone::system())? {
            tracing::debug!("Visitor group salt expired, generating a new one");
            let new_salt = StandardUniform.sample_string(&mut rand::rng(), 16);
            let conn = self.sqlite.get()?;
            conn.execute(
                "update salts set salt = :salt, updated_at = :updated_at where id = 1",
                rusqlite::named_params! { ":salt": &new_salt, ":updated_at": now },
            )?;
            self.daily_salt.store((new_salt.clone(), now).into());
            Ok(new_salt)
        } else {
            Ok(salt.clone())
        }
    }

    /// Check for custom events and properties. On a cache miss, reuse the supplied connection or borrow one from the pool.
    pub fn custom_data(&self, entities: &[String], connection: Option<&Connection>) -> Result<CustomData> {
        let mut result = CustomData::default();
        let mut pooled = None;
        for entity in entities {
            let cached = self.custom_data.lock().expect("custom data lock").get(entity).copied();
            let data = match cached {
                Some(data) => data,
                None => {
                    let conn = match connection.or(pooled.as_deref()) {
                        Some(conn) => conn,
                        None => pooled.insert(self.duckdb.get()?),
                    };
                    let data = conn.query_row(
                        "select
                            exists(select 1 from events where entity_id = $1 and event <> 'pageview'),
                            exists(select 1 from events where entity_id = $1 and properties is not null)",
                        params![entity],
                        |row| Ok(CustomData { events: row.get(0)?, properties: row.get(1)? }),
                    )?;
                    self.custom_data.lock().expect("custom data lock").insert(entity.clone(), data);
                    data
                }
            };
            result.events |= data.events;
            result.properties |= data.properties;
        }
        Ok(result)
    }

    /// Append events in a batch and update session timing fields when needed
    pub fn append(&self, events: impl Iterator<Item = Event>) -> Result<()> {
        let conn = self.duckdb.get()?;
        let mut first_event_time = None;
        let mut session_entities = Vec::new();
        let mut custom_data = Vec::new();
        let mut appender = conn.appender("events").context("Failed to get DuckDB appender")?;
        for event in events {
            if event.event != "pageview" || !event.properties.is_empty() {
                custom_data.push((event.entity_id.clone(), event.event != "pageview", !event.properties.is_empty()));
            }
            if event.track_sessions && event.event == "pageview" {
                if first_event_time.is_none_or(|first_event_time| event.created_at < first_event_time) {
                    first_event_time = Some(event.created_at);
                }
                if !session_entities.contains(&event.entity_id) {
                    session_entities.push(event.entity_id.clone());
                }
            }
            appender.append_row(event_params![event]).context("Failed to append event to DuckDB")?;
        }

        appender.flush().context("Failed to flush events to DuckDB")?;
        // only update entities that are already cached; the others are queried on first use
        let mut cache = self.custom_data.lock().expect("custom data lock");
        for (entity, events, properties) in custom_data {
            if let Some(data) = cache.get_mut(&entity) {
                data.events |= events;
                data.properties |= properties;
            }
        }
        drop(cache);
        if let Some(first_event_time) = first_event_time {
            update_event_times(&conn, first_event_time, &session_entities)
                .context("Failed to update event times in DuckDB")?;
        }
        Ok(())
    }

    /// Start processing events from the given channel. Blocks until the channel is closed
    pub async fn process_events(&self, events_rx: Receiver<Event>) -> Result<()> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let events = self.clone();
        std::thread::spawn(move || {
            let res = events.process_events_sync(events_rx).context("Event processing task failed");
            let _ = tx.send(res);
        });
        rx.await??;
        Ok(())
    }

    /// Process exit updates after a short delay so queued events can reach shared storage first.
    pub async fn process_exits(&self, mut exits_rx: Receiver<EventExit>) -> Result<()> {
        let mut pending = DelayQueue::new();
        let mut channel_closed = false;

        loop {
            if channel_closed && pending.is_empty() {
                tracing::info!("Event exit channel closed, stopping event exit processing");
                return Ok(());
            }

            tokio::select! {
                exit = exits_rx.recv(), if !channel_closed => match exit {
                    Some(exit) => {
                        pending.insert(exit, EVENT_EXIT_DELAY);
                    }
                    None => channel_closed = true,
                },
                Some(expired) = pending.next(), if !pending.is_empty() => {
                    let mut exits = vec![expired.into_inner()];
                    while let Some(Some(expired)) = pending.next().now_or_never() {
                        exits.push(expired.into_inner());
                    }

                    let count = exits.len();
                    let events = self.clone();
                    match tokio::task::spawn_blocking(move || events.update_exits(exits)).await? {
                        Ok(matched) => tracing::debug!(count, matched, "Processed event exits"),
                        Err(err) => tracing::error!(?err, "Failed to process event exits"),
                    }
                }
            }
        }
    }

    fn process_events_sync(&self, mut events: Receiver<Event>) -> Result<()> {
        let mut buffer = Vec::with_capacity(512);

        loop {
            let event_count = events.blocking_recv_many(&mut buffer, 512);
            if event_count == 0 {
                tracing::info!("Event channel closed, stopping event processing");
                break Ok(());
            }

            match self.append(buffer.drain(..)) {
                Err(err) => tracing::error!(?err, "Failed to process events"),
                Ok(()) => tracing::debug!(event_count, "Processed events"),
            }
        }
    }

    fn update_exits(&self, exits: Vec<EventExit>) -> Result<usize> {
        let conn = self.duckdb.get().context("Failed to get DuckDB connection")?;
        let mut matched = 0;
        for exit in exits {
            matched += usize::from(update_event_exit(&conn, &exit)?);
        }
        Ok(matched)
    }

    /// Preview or apply collection-setting pruning for a single entity
    pub fn prune_entity(
        &self,
        entity_id: &str,
        settings: &ResolvedCollectionSettings,
        dry_run: bool,
    ) -> Result<PruneStats> {
        let conn = self.duckdb.get()?;
        let mut stats = PruneStats {
            total_events: count_rows(&conn, "select count(*) from events where entity_id = ?", params![entity_id])?,
            ..Default::default()
        };

        if let crate::app::models::DataRetention::Days(data_retention_days) = settings.data_retention {
            let cutoff = SqlTimestamp(
                Timestamp::now()
                    .saturating_sub(SignedDuration::from_hours(24 * i64::from(data_retention_days.get())))?,
            );
            stats.deleted_events = count_rows(
                &conn,
                "select count(*) from events where entity_id = $entity_id and created_at < $cutoff::timestamp",
                duckdb::named_params! { "entity_id": entity_id, "cutoff": cutoff },
            )?;
            if !dry_run {
                conn.execute(
                    "delete from events where entity_id = $entity_id and created_at < $cutoff::timestamp",
                    duckdb::named_params! { "entity_id": entity_id, "cutoff": cutoff },
                )?;
            }
        }

        if !settings.track_utm_params {
            let sql = "entity_id = ? and (utm_source is not null or utm_medium is not null or utm_campaign is not null or utm_content is not null or utm_term is not null)";
            stats.cleared_utm_events =
                count_rows(&conn, &format!("select count(*) from events where {sql}"), params![entity_id])?;
            if !dry_run {
                conn.execute(
                    &format!(
                        "update events set utm_source = null, utm_medium = null, utm_campaign = null, utm_content = null, utm_term = null where {sql}"
                    ),
                    params![entity_id],
                )?;
            }
        }

        match settings.track_geo {
            GeoDetail::None => {
                let sql = "entity_id = ? and (country is not null or city is not null)";
                stats.cleared_geo_events =
                    count_rows(&conn, &format!("select count(*) from events where {sql}"), params![entity_id])?;
                if !dry_run {
                    conn.execute(
                        &format!("update events set country = null, city = null where {sql}"),
                        params![entity_id],
                    )?;
                }
            }
            GeoDetail::Country => {
                let sql = "entity_id = ? and city is not null";
                stats.cleared_geo_events =
                    count_rows(&conn, &format!("select count(*) from events where {sql}"), params![entity_id])?;
                if !dry_run {
                    conn.execute(&format!("update events set city = null where {sql}"), params![entity_id])?;
                }
            }
            GeoDetail::City => {}
        }

        if !settings.track_sessions {
            let sql = "entity_id = ? and (time_from_last_event is not null or time_to_next_event is not null or exited_at is not null)";
            stats.cleared_session_events =
                count_rows(&conn, &format!("select count(*) from events where {sql}"), params![entity_id])?;
            if !dry_run {
                conn.execute(
                    &format!(
                        "update events set time_from_last_event = null, time_to_next_event = null, exited_at = null where {sql}"
                    ),
                    params![entity_id],
                )?;
            }
        }

        Ok(stats)
    }
}

fn should_rotate_salt(updated_at: Timestamp, now: Timestamp, rotation_hour: u8, timezone: TimeZone) -> Result<bool> {
    let today = timezone.to_datetime(now).date().at(rotation_hour.min(23) as i8, 0, 0, 0);
    let today_rotation =
        today.to_zoned_datetime(timezone.clone()).context("Today's salt rotation is out of range")?.timestamp();
    let latest_rotation = if now < today_rotation {
        today
            .yesterday()
            .and_then(|date| date.to_zoned_datetime(timezone))
            .context("Yesterday's salt rotation is out of range")?
            .timestamp()
    } else {
        today_rotation
    };
    Ok(updated_at < latest_rotation)
}

fn count_rows(conn: &Connection, sql: &str, params: impl duckdb::Params) -> DuckResult<u64> {
    conn.query_row(sql, params, |row| row.get(0))
}

fn update_event_exit(conn: &Connection, exit: &EventExit) -> DuckResult<bool> {
    let sql = "--sql
        update events
        set exited_at = greatest(
            coalesce(exited_at, created_at),
            least($exited_at::timestamp, created_at + interval '30 minutes')
        )
        where
            entity_id = $entity_id and
            visitor_group_id = $visitor_group_id and
            event = $event and
            fqdn is not distinct from $fqdn and
            path is not distinct from $path and
            time_to_next_event is null and
            created_at = (
                select max(candidate.created_at)
                from events candidate
                where
                    candidate.entity_id = $entity_id and
                    candidate.visitor_group_id = $visitor_group_id and
                    candidate.event = $event and
                    candidate.fqdn is not distinct from $fqdn and
                    candidate.path is not distinct from $path and
                    candidate.time_to_next_event is null and
                    candidate.created_at <= $exited_at::timestamp and
                    candidate.created_at >= $exited_at::timestamp - interval '30 minutes'
            )";
    let updated = conn.execute(
        sql,
        duckdb::named_params! {
            "entity_id": &exit.entity_id,
            "visitor_group_id": &exit.visitor_group_id,
            "event": &exit.event,
            "fqdn": &exit.fqdn,
            "path": &exit.path,
            "exited_at": SqlTimestamp(exit.created_at),
        },
    )?;
    Ok(updated > 0)
}

fn update_event_times(conn: &Connection, from_time: Timestamp, entities: &[String]) -> DuckResult<()> {
    if entities.is_empty() {
        return Ok(());
    }

    let entity_vars = repeat_vars(entities.len());
    let sql = format!("--sql
        with
            filtered_events as (
                select rowid, entity_id, visitor_group_id, created_at
                from events
                where event = 'pageview' and entity_id in ({entity_vars}) and (created_at >= ?::timestamp or visitor_group_id in (
                    select visitor_group_id
                    from events
                    where event = 'pageview' and entity_id in ({entity_vars}) and created_at >= make_timestamp(epoch_us(now())) - interval '24 hours' and created_at < ?::timestamp and time_to_next_event is null
                ))
            ),
            cte as (
                select
                    rowid,
                    created_at - lag(created_at) over (partition by entity_id, visitor_group_id order by created_at, rowid) as time_from_last_event,
                    lead(created_at) over (partition by entity_id, visitor_group_id order by created_at, rowid) - created_at as time_to_next_event
                from filtered_events
            )
        update events
            set
                time_from_last_event = cte.time_from_last_event,
                time_to_next_event = cte.time_to_next_event
            from cte
            where events.rowid = cte.rowid;
    ");

    let mut params = ParamVec::new();
    params.extend(entities);
    params.push(SqlTimestamp(from_time));
    params.extend(entities);
    params.push(SqlTimestamp(from_time));
    conn.execute(&sql, duckdb::params_from_iter(params))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Liwan;
    use crate::config::Config;

    #[test]
    fn salt_rotation_uses_yesterdays_local_hour_after_offset_change() {
        let timezone = TimeZone::get("America/New_York").unwrap();
        let updated_at = "2024-03-09T09:30:00Z".parse().unwrap();
        let before_rotation = "2024-03-10T07:30:00Z".parse().unwrap();
        let at_rotation = "2024-03-10T08:00:00Z".parse().unwrap();

        assert!(!should_rotate_salt(updated_at, before_rotation, 4, timezone.clone()).unwrap());
        assert!(should_rotate_salt(updated_at, at_rotation, 4, timezone).unwrap());
    }

    #[test]
    fn salt_rotation_returns_an_error_outside_timestamp_range() {
        assert!(should_rotate_salt(Timestamp::MIN, Timestamp::MIN, 4, TimeZone::UTC).is_err());
    }

    #[test]
    fn failed_append_does_not_update_cache() {
        let app = Liwan::new_memory(Config::default()).unwrap();
        let conn = app.events_conn().unwrap();
        conn.execute_batch("create unique index unique_visitor on events(visitor_group_id)").unwrap();
        let entities = ["entity-1".into()];
        assert!(!app.events.custom_data(&entities, None).unwrap().events);
        let mut first = event(Timestamp::now());
        first.event = "signup".into();
        let second = first.clone();

        assert!(app.events.append([first, second].into_iter()).is_err());

        assert_eq!(conn.query_row("select count(*) from events", [], |row| row.get::<_, u64>(0)).unwrap(), 0);
        assert!(!app.events.custom_data(&entities, None).unwrap().events);
    }

    #[test]
    fn session_updates_identify_individual_rows() {
        let app = Liwan::new_memory(Config::default()).unwrap();
        let conn = app.events_conn().unwrap();
        conn.execute_batch(
            "insert into events (entity_id, visitor_group_id, event, created_at)
             values ('a', 'visitor', 'pageview', '2026-01-01 00:00:00'),
                    ('a', 'visitor', 'pageview', '2026-01-01 00:00:00'),
                    ('a', 'visitor', 'pageview', '2026-01-01 00:01:00'),
                    ('b', 'visitor', 'pageview', '2026-01-01 00:00:00'),
                    ('b', 'visitor', 'pageview', '2026-01-01 00:02:00'),
                    ('a', 'visitor', 'signup', '2026-01-01 00:00:30'),
                    ('c', 'visitor', 'pageview', '2026-01-01 00:00:00')",
        )
        .unwrap();
        let from = "2026-01-01T00:00:00Z".parse().unwrap();
        update_event_times(&conn, from, &["a".into(), "b".into()]).unwrap();
        let rows = conn
            .prepare("select epoch(time_from_last_event)::bigint, epoch(time_to_next_event)::bigint from events order by rowid")
            .unwrap()
            .query_map([], |row| Ok((row.get::<_, Option<i64>>(0)?, row.get::<_, Option<i64>>(1)?)))
            .unwrap()
            .collect::<DuckResult<Vec<_>>>()
            .unwrap();
        assert_eq!(
            rows,
            vec![
                (None, Some(0)),
                (Some(0), Some(60)),
                (Some(60), None),
                (None, Some(120)),
                (Some(120), None),
                (None, None),
                (None, None)
            ]
        );
    }

    fn event(created_at: Timestamp) -> Event {
        Event {
            entity_id: "entity-1".to_string(),
            visitor_group_id: "visitor-1".to_string(),
            event: "pageview".to_string(),
            created_at,
            fqdn: Some("example.com".to_string()),
            path: Some("/docs".to_string()),
            referrer: None,
            platform: None,
            browser: None,
            mobile: None,
            country: None,
            city: None,
            utm_source: None,
            utm_medium: None,
            utm_campaign: None,
            utm_content: None,
            utm_term: None,
            screen_width: None,
            orientation: None,
            properties: Default::default(),
            track_sessions: true,
        }
    }

    #[test]
    fn exit_updates_only_the_latest_event_without_a_next_event() {
        let app = Liwan::new_memory(Config::default()).expect("failed to create app");
        let first = Timestamp::now() - SignedDuration::from_mins(2);
        let second = first + SignedDuration::from_mins(1);
        let mut custom = event(second + SignedDuration::from_secs(5));
        custom.event = "signup".into();
        app.events.append(vec![event(first), event(second), custom].into_iter()).expect("failed to append events");

        let conn = app.events_conn().expect("failed to get event connection");
        let matched = update_event_exit(
            &conn,
            &EventExit {
                entity_id: "entity-1".to_string(),
                visitor_group_id: "visitor-1".to_string(),
                event: "pageview".to_string(),
                created_at: second + SignedDuration::from_secs(15),
                fqdn: Some("example.com".to_string()),
                path: Some("/docs".to_string()),
            },
        )
        .expect("failed to update exit");

        assert!(matched);
        let rows = conn
            .prepare("select exited_at from events order by created_at")
            .expect("failed to prepare query")
            .query_map([], |row| row.get::<_, Option<SqlTimestamp>>(0))
            .expect("failed to query exits")
            .collect::<std::result::Result<Vec<_>, _>>()
            .expect("failed to collect exits");
        assert_eq!(
            rows[1].map(|value| value.0.as_millisecond()),
            Some((second + SignedDuration::from_secs(15)).as_millisecond())
        );
        assert!(rows[0].is_none());
        assert!(rows[2].is_none());
    }

    #[test]
    fn custom_events_do_not_change_pageview_intervals() {
        let app = Liwan::new_memory(Config::default()).unwrap();
        let first = Timestamp::now() - SignedDuration::from_mins(3);
        let middle = first + SignedDuration::from_mins(1);
        let last = middle + SignedDuration::from_mins(1);
        let mut custom = event(middle);
        custom.event = "signup".into();
        app.events.append(vec![event(first), custom, event(last)].into_iter()).unwrap();

        let conn = app.events_conn().unwrap();
        let rows = conn
            .prepare(
                "select event, epoch(time_from_last_event), epoch(time_to_next_event) from events order by created_at",
            )
            .unwrap()
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Option<f64>>(1)?, row.get::<_, Option<f64>>(2)?))
            })
            .unwrap()
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(rows[0].2, Some(120.0));
        assert_eq!(rows[1], ("signup".into(), None, None));
        assert_eq!(rows[2].1, Some(120.0));
    }

    #[test]
    fn properties_round_trip_through_appender() {
        let app = Liwan::new_memory(Config::default()).unwrap();
        let properties: crate::app::models::EventProperties = [
            ("plan", "pro"),
            ("delimiters", "a=b, {c}: [d]"),
            ("quotes", "it's \"quoted\""),
            ("backslash", "C:\\path\\"),
            ("  spaced  ", "  padded  "),
            ("unicode", "grüße 🦆"),
            ("empty", ""),
            ("null", "NULL"),
            ("k'ey=", "v\\'"),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
        let mut with_properties = event(Timestamp::now());
        with_properties.properties = properties.clone();
        app.events.append(vec![with_properties, event(Timestamp::now())].into_iter()).unwrap();

        let conn = app.events_conn().unwrap();
        let stored = conn
            .prepare("select unnest(map_keys(properties)), unnest(map_values(properties)) from events")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<std::result::Result<crate::app::models::EventProperties, _>>()
            .unwrap();
        assert_eq!(stored, properties);
        let without: u64 =
            conn.query_row("select count(*) from events where properties is null", [], |row| row.get(0)).unwrap();
        assert_eq!(without, 1);
    }
}
