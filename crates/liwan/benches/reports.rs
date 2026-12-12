use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use jiff::{SignedDuration, Timestamp};
use liwan::app::Liwan;
use liwan::app::core::reports::{DateRange, Dimension, Metric, TimeseriesInterval, queries};
use liwan::config::Config;
use std::time::Duration;

fn configure_group(group: &mut criterion::BenchmarkGroup<'_, criterion::measurement::WallTime>) {
    group.warm_up_time(Duration::from_secs(2));
    group.measurement_time(Duration::from_secs(5));
    group.sample_size(20);
}

fn benchmark_reports(c: &mut Criterion) {
    let config = Config::load(None, std::env::vars()).expect("failed to load config");
    let app = Liwan::try_new(config).expect("failed to initialize app");

    let project = app
        .projects
        .all()
        .expect("failed to load projects")
        .into_iter()
        .next()
        .expect("no projects found; seed the database first");

    let entities = app.projects.entity_ids(&project.id).expect("failed to resolve entities for benchmark project");
    assert!(!entities.is_empty(), "project has no entities; seed the database first");

    let range = DateRange {
        start: Timestamp::now().checked_sub(SignedDuration::from_hours(8760)).expect("failed to build range start"),
        end: Timestamp::now(),
    };
    let day_buckets = queries::build_timeseries_buckets(&range, TimeseriesInterval::Day, Some("UTC"), 2000)
        .expect("failed to build day buckets for benchmark");
    let ranges = [range];
    let buckets = [day_buckets];

    let conn = app.events_conn().expect("failed to get events connection");

    {
        let mut group = c.benchmark_group("report_meta");
        configure_group(&mut group);
        group.bench_function("earliest_timestamp", |b| {
            b.iter(|| queries::earliest_event(&conn, &entities, None).expect("earliest_event failed"));
        });
        group.bench_function("online_users", |b| {
            b.iter(|| queries::online_users(&conn, &entities).expect("online_users failed"));
        });
        group.finish();
    }

    {
        let mut group = c.benchmark_group("comparison_reports");
        configure_group(&mut group);
        let end = ranges[0].end;
        let start = end.checked_sub(SignedDuration::from_hours(48)).expect("failed to build comparison range");
        let comparison_ranges = [
            DateRange { start, end },
            DateRange {
                start: start.checked_sub(SignedDuration::from_hours(8760)).expect("failed to shift range start"),
                end: end.checked_sub(SignedDuration::from_hours(8760)).expect("failed to shift range end"),
            },
        ];
        let comparison_buckets = comparison_ranges
            .iter()
            .map(|range| {
                queries::build_timeseries_buckets(range, TimeseriesInterval::Day, Some("UTC"), 2000)
                    .expect("failed to build comparison buckets")
            })
            .collect::<Vec<_>>();
        group.bench_function("graph", |b| {
            b.iter(|| {
                queries::timeseries_report(
                    &conn,
                    &entities,
                    "pageview",
                    &comparison_ranges,
                    &comparison_buckets,
                    &[],
                    &Metric::Views,
                )
                .expect("comparison graph failed")
            })
        });
        group.bench_function("stats", |b| {
            b.iter(|| {
                queries::overall_stats(&conn, &entities, "pageview", &comparison_ranges, &[], &app.config.limits)
                    .expect("comparison stats failed")
            })
        });
        group.bench_function("dimension", |b| {
            b.iter(|| {
                queries::breakdowns_report(
                    &conn,
                    &entities,
                    "pageview",
                    &comparison_ranges,
                    &Dimension::Url,
                    None,
                    &[],
                    &Metric::Views,
                    1000,
                    0,
                )
                .expect("comparison dimension failed")
            })
        });
        group.bench_function("custom_events", |b| {
            b.iter(|| {
                queries::custom_events_report(&conn, &entities, &comparison_ranges, &[], 100)
                    .expect("comparison custom events failed")
            })
        });
        group.finish();
    }

    {
        let mut group = c.benchmark_group("timeseries_report");
        configure_group(&mut group);
        for metric in [Metric::Views, Metric::UniqueVisitors, Metric::BounceRate, Metric::AvgTimeOnSite] {
            group.bench_with_input(BenchmarkId::new("metric", format!("{metric:?}")), &metric, |b, metric| {
                b.iter(|| {
                    queries::timeseries_report(&conn, &entities, "pageview", &ranges, &buckets, &[], metric)
                        .expect("timeseries_report failed")
                });
            });
        }
        group.finish();
    }

    {
        let mut group = c.benchmark_group("overall_stats");
        configure_group(&mut group);
        group.bench_function("all_metrics", |b| {
            b.iter(|| {
                queries::overall_stats(&conn, &entities, "pageview", &ranges, &[], &app.config.limits)
                    .expect("overall_stats failed")
            });
        });
        group.finish();
    }

    {
        let mut group = c.benchmark_group("custom_events_report");
        configure_group(&mut group);
        group.bench_function("counts", |b| {
            b.iter(|| {
                queries::custom_events_report(&conn, &entities, &ranges, &[], 100).expect("custom_events_report failed")
            });
        });
        group.finish();
    }

    {
        let mut group = c.benchmark_group("breakdowns_report");
        configure_group(&mut group);
        let dimension = Dimension::Url;
        for metric in [Metric::Views, Metric::UniqueVisitors, Metric::BounceRate, Metric::AvgTimeOnSite] {
            group.bench_with_input(
                BenchmarkId::new("dim_metric", format!("{dimension:?}/{metric:?}")),
                &metric,
                |b, metric| {
                    b.iter(|| {
                        queries::breakdowns_report(
                            &conn,
                            &entities,
                            "pageview",
                            &ranges,
                            &dimension,
                            None,
                            &[],
                            metric,
                            1000,
                            0,
                        )
                        .expect("breakdowns_report failed")
                    });
                },
            );
        }
        group.finish();
    }
}

criterion_group!(benches, benchmark_reports);
criterion_main!(benches);
