use crate::app::DuckDBConn;
use crate::config::LimitsConfig;
use crate::utils::duckdb::{ParamVec, repeat_vars};
use crate::utils::timestamp::SqlTimestamp;
use anyhow::Result;
use duckdb::params_from_iter;
use jiff::Timestamp;
use schemars::JsonSchema;
use serde::Serialize;

use super::shared::{build_filter_clause, metric_aggregate_sql, metric_sample_count_sql, range_events_sql};
use super::{DateRange, DimensionFilter, Metric, ReportStats};

const LIVE_VISITOR_WINDOW_SQL: &str = "interval '5 minutes'";

/// Active visitor groups by their most recently viewed page.
#[derive(Serialize, JsonSchema)]
pub struct CurrentVisitorPage {
    pub page: String,
    pub visitors: u64,
}

/// Return the earliest timestamp for the selected entities, optionally filtered by event name.
pub fn earliest_event(conn: &DuckDBConn, entities: &[String], event: Option<&str>) -> Result<Option<Timestamp>> {
    if entities.is_empty() {
        return Ok(None);
    }

    let vars = repeat_vars(entities.len());
    let query = format!("select min(created_at) from events where entity_id in ({vars}) and (? is null or event = ?)");

    let mut stmt = conn.prepare_cached(&query)?;
    let params = entities.iter().map(|entity| Some(entity.as_str())).chain([event, event]);
    let earliest_timestamp = stmt.query_row(params_from_iter(params), |row| row.get::<_, Option<SqlTimestamp>>(0))?;
    Ok(earliest_timestamp.map(|timestamp| timestamp.0))
}

/// Count visitor groups with pageviews in the last five minutes.
pub fn online_users(conn: &DuckDBConn, entities: &[String]) -> Result<u64> {
    if entities.is_empty() {
        return Ok(0);
    }

    let vars = repeat_vars(entities.len());
    let query = format!(
        "--sql
			select count(distinct e.visitor_group_id)
			from events e
			where
				e.event = 'pageview' and e.entity_id in ({vars}) and
				e.created_at between make_timestamp(epoch_us(now())) - {LIVE_VISITOR_WINDOW_SQL}
					and make_timestamp(epoch_us(now()));
	"
    );

    let mut stmt = conn.prepare_cached(&query)?;
    let online_users = stmt.query_row(params_from_iter(entities), |row| row.get(0))?;
    Ok(online_users)
}

/// List the last page viewed by each active visitor group, ordered by visitor count.
pub fn online_users_by_page(conn: &DuckDBConn, entities: &[String]) -> Result<Vec<CurrentVisitorPage>> {
    if entities.is_empty() {
        return Ok(Vec::new());
    }

    let vars = repeat_vars(entities.len());
    let query = format!(
        "select page, count(*) as visitors
         from (
             select concat(fqdn, path) as page
             from events
             where event = 'pageview' and entity_id in ({vars})
                 and created_at between make_timestamp(epoch_us(now())) - {LIVE_VISITOR_WINDOW_SQL}
                     and make_timestamp(epoch_us(now()))
             qualify row_number() over (partition by visitor_group_id order by created_at desc, rowid desc) = 1
         )
         group by page
         order by visitors desc, page"
    );
    let mut stmt = conn.prepare_cached(&query)?;
    let pages = stmt.query_map(params_from_iter(entities), |row| {
        Ok(CurrentVisitorPage { page: row.get(0)?, visitors: row.get(1)? })
    })?;
    Ok(pages.collect::<duckdb::Result<_>>()?)
}

/// Build all range summaries in one query.
pub fn overall_stats(
    conn: &DuckDBConn,
    entities: &[String],
    event: &str,
    ranges: &[DateRange],
    filters: &[DimensionFilter],
    limits: &LimitsConfig,
) -> Result<Vec<ReportStats>> {
    if entities.is_empty() || ranges.is_empty() {
        return Ok(vec![ReportStats::default(); ranges.len()]);
    }

    let entity_vars = repeat_vars(entities.len());
    let (filters_sql, filters_params) = build_filter_clause(filters)?;

    let metric_total = metric_aggregate_sql(Metric::Views, "sd");
    let metric_unique_visitors = metric_aggregate_sql(Metric::UniqueVisitors, "sd");
    let (metric_bounce_rate, metric_avg_time_on_site) = if event == "pageview" {
        (metric_aggregate_sql(Metric::BounceRate, "sd"), metric_aggregate_sql(Metric::AvgTimeOnSite, "sd"))
    } else {
        ("null::double".into(), "null::double".into())
    };
    let (bounce_samples, time_samples) = if event == "pageview" {
        (metric_sample_count_sql(Metric::BounceRate, "sd"), metric_sample_count_sql(Metric::AvgTimeOnSite, "sd"))
    } else {
        ("0::ubigint".into(), "0::ubigint".into())
    };

    let mut params = ParamVec::new();
    let range_events = range_events_sql(ranges, &mut params);
    let range_count = ranges.len();
    params.push(event);
    params.extend(entities);
    params.extend_from_params(filters_params);

    let query = format!(
        "--sql
		with
			range_events as ({range_events}),
			session_data as (
				select
					e.range_idx,
					e.visitor_group_id,
					e.created_at,
					e.time_from_last_event,
					e.time_to_next_event,
					e.exited_at
				from range_events e
				where
					e.event = ?::text and
					e.entity_id in ({entity_vars})
					{filters_sql}
			),
			range_stats as (
				select range_idx,
					{metric_total} as total_views,
					{metric_unique_visitors} as unique_visitors,
					{metric_bounce_rate} as bounce_rate,
					{metric_avg_time_on_site} as avg_time_on_site,
					{bounce_samples} as bounce_samples,
					{time_samples} as time_samples
				from session_data sd
				group by range_idx
			)
		select
			coalesce(s.total_views, 0), coalesce(s.unique_visitors, 0),
			s.bounce_rate, s.avg_time_on_site,
			coalesce(s.bounce_samples, 0), coalesce(s.time_samples, 0)
		from range({range_count}) r(range_idx)
		left join range_stats s using (range_idx)
		order by r.range_idx;
	"
    );

    let mut stmt = conn.prepare_cached(&query)?;
    let mut rows = stmt.query(duckdb::params_from_iter(params))?;
    let mut reports = Vec::with_capacity(ranges.len());
    while let Some(row) = rows.next()? {
        let mut stats = ReportStats {
            total_views: row.get(0)?,
            unique_visitors: row.get(1)?,
            bounce_rate: row.get(2)?,
            avg_time_on_site: row.get(3)?,
        };
        let bounce_samples: u64 = row.get(4)?;
        let time_samples: u64 = row.get(5)?;
        // Empty ranges retain the single-range aggregate defaults when thresholds are disabled.
        if event == "pageview" {
            stats.bounce_rate = stats.bounce_rate.or(Some(1.0));
            stats.avg_time_on_site = stats.avg_time_on_site.or(Some(0.0));
        }
        if bounce_samples < limits.report_min_bounce_rate_sessions {
            stats.bounce_rate = None;
        }
        if time_samples < limits.report_min_avg_time_on_site_samples {
            stats.avg_time_on_site = None;
        }
        reports.push(stats);
    }
    Ok(reports)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Liwan;
    use crate::config::Config;

    #[test]
    fn overall_stats_uses_terminal_event_exit_duration() {
        let app = Liwan::new_memory(Config::default()).expect("failed to create app");
        let created_at = Timestamp::now() - jiff::SignedDuration::from_mins(5);
        let exited_at = created_at + jiff::SignedDuration::from_secs(90);
        let conn = app.events_conn().expect("failed to get event connection");
        conn.execute(
            "insert into events (entity_id, visitor_group_id, event, created_at, fqdn, path, exited_at) values (?, ?, ?, ?, ?, ?, ?)",
            duckdb::params!["entity-1", "visitor-1", "pageview", SqlTimestamp(created_at), "example.com", "/", SqlTimestamp(exited_at)],
        )
        .expect("failed to insert event");

        let range = DateRange {
            start: created_at - jiff::SignedDuration::from_mins(1),
            end: exited_at + jiff::SignedDuration::from_mins(1),
        };
        let ranges = [range];
        let limits = LimitsConfig {
            report_min_bounce_rate_sessions: 0,
            report_min_avg_time_on_site_samples: 0,
            ..Default::default()
        };
        let stats = overall_stats(&conn, &["entity-1".to_string()], "pageview", &ranges, &[], &limits)
            .expect("failed to build stats")
            .remove(0);

        assert_eq!(stats.avg_time_on_site, Some(90.0));

        let limits = LimitsConfig {
            report_min_bounce_rate_sessions: 1,
            report_min_avg_time_on_site_samples: 2,
            ..Default::default()
        };
        let stats = overall_stats(&conn, &["entity-1".to_string()], "pageview", &ranges, &[], &limits)
            .expect("failed to build stats with separate limits")
            .remove(0);
        assert_eq!(stats.bounce_rate, Some(1.0));
        assert_eq!(stats.avg_time_on_site, None);

        let stats = overall_stats(&conn, &["entity-1".to_string()], "pageview", &ranges, &[], &LimitsConfig::default())
            .expect("failed to build stats with default limits")
            .remove(0);
        assert_eq!(stats.bounce_rate, None);
        assert_eq!(stats.avg_time_on_site, None);
    }
}
