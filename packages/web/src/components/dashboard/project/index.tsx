import cardStyles from "./dimensions/dimensions.module.css";
import styles from "./index.module.css";

import { lazy, Suspense, useCallback, useEffect, useMemo, useState } from "react";

import { projectIdFromPath } from "@/api/projects";
import { DateRange } from "@/api/ranges";
import { basePath } from "@/config";
import type { Dimension, DimensionFilter, DimensionTableRow, Metric, ProjectResponse } from "@/constants";
import { dimensions, eventMetricName, metrics } from "@/constants";
import { useCurrentVisitors, useDimension, useProject, useProjectGraph, useProjectStats } from "@/hooks/api";
import { useMetric, useRange } from "@/hooks/persist";
import { cls } from "@/utils";
import { type Comparison, type ComparisonRange, getComparisonRange } from "./comparison";
import { EventsCard } from "./custom-events";
import { DimensionDropdownCard, DimensionTabs, DimensionTabsCard, PageDimensionTabsCard } from "./dimensions";
import { SelectFilters } from "./filter";
import { LineGraph } from "./graph";
import { SelectMetrics } from "./metric";
import { ProjectHeader } from "./project-header";
import { PropertiesCard } from "./properties";
import { SelectRange } from "./range";

const Worldmap = lazy(() => import("./worldmap").then((module) => ({ default: module.Worldmap })));
export type ProjectQuery = {
	project: ProjectResponse;
	metric: Metric;
	range: DateRange;
	filters: DimensionFilter[];
	eventName: string;
	comparisonRange?: ComparisonRange;
	enabled: boolean;
};

/** Reserve the dashboard layout before the project loads. */
export const ProjectLoading = ({ range = new DateRange("last30Days") }: { range?: DateRange }) => (
	<div className={styles.project} role="status" aria-label="Loading project">
		<div className={styles.projectReport} inert>
			<div className={styles.projectHeader}>
				<span className={styles.loadingTitle} />
				<SelectRange range={range} onSelect={() => {}} disabled />
			</div>
			<SelectMetrics className={styles.projectStats} setMetric={() => {}} isLoading />
			<div className={styles.loadingFilters}>
				<SelectFilters value={[]} onChange={() => {}} />
			</div>
			<div className={styles.graphCard} />
		</div>
		<div className={styles.tables} aria-hidden="true">
			{[0, 1].map((slot) => (
				<article key={slot} className={cardStyles.card}>
					<ReportTableLoading />
				</article>
			))}
			<article className={cls(cardStyles.card, styles.geoCard)}>
				<div className={styles.geoMap} />
				<div className={styles.geoTable}>
					<div>
						<ReportTableLoading />
					</div>
				</div>
			</article>
			{[2, 3, 4, 5].map((slot) => (
				<article key={slot} className={cardStyles.card}>
					<ReportTableLoading />
				</article>
			))}
		</div>
	</div>
);

const ReportTableLoading = () => (
	<>
		<div className={cardStyles.dimensionHeader}>&nbsp;</div>
		<div className={cardStyles.dimensionTable} />
		<div className={cardStyles.cardFooter} />
	</>
);

export const getDimensionFilter = (
	dimension: Dimension,
	value: string | null | undefined,
	propertyKey?: string,
): DimensionFilter => {
	if (value == null) return { dimension, key: propertyKey, filterType: "is_null" };

	if (dimension === "property") return { dimension, key: propertyKey, filterType: "equal", value };

	if (dimension === "city")
		// remove the first two characters from the dimension value
		// which are the country code
		return {
			dimension: "city",
			filterType: "equal",
			value: value.slice(2),
		};

	if (dimension === "mobile")
		return {
			dimension: "mobile",
			filterType: value === "true" ? "is_true" : "is_false",
		};

	return {
		dimension,
		filterType: "equal",
		value: value,
	};
};

export const Project = () => {
	const [projectId] = useState(() =>
		typeof window === "undefined" ? undefined : projectIdFromPath(window.location.pathname.slice(basePath.length)),
	);
	const [filters, setFilters] = useState<DimensionFilter[]>([]);
	const [eventName, setEventName] = useState("pageview");

	const { metric, setMetric } = useMetric();
	const { range, setRange, interval, setInterval, selectGraphRange, undoGraphRange } = useRange();
	const [comparison, setComparison] = useState<Comparison>({ mode: "off" });
	const comparisonRange = getComparisonRange(range, comparison);

	const { project, notFound, error } = useProject(projectId);
	const [fadeTitle] = useState(() => project === undefined);
	const visibleMetrics: Metric[] = useMemo(
		() =>
			metrics.filter(
				(item) =>
					!project?.hiddenMetrics.includes(item) &&
					(eventName === "pageview" || item === "views" || item === "unique_visitors"),
			),
		[project?.hiddenMetrics, eventName],
	);
	const activeMetric = visibleMetrics.includes(metric) ? metric : visibleMetrics[0];
	const reportMetric: Metric = activeMetric ?? "views";
	const visibleFilters = useMemo(
		() =>
			filters.filter(
				(filter) =>
					!project?.hiddenDimensions.includes(filter.dimension) &&
					(eventName === "pageview" || (filter.dimension !== "url_entry" && filter.dimension !== "url_exit")),
			),
		[filters, project?.hiddenDimensions, eventName],
	);
	const {
		stats,
		reportDates,
		isLoading: statsLoading,
		isUpdating: statsUpdating,
		isError: statsError,
	} = useProjectStats({
		projectId,
		range,
		filters: visibleFilters,
		eventName,
		enabled: Boolean(activeMetric) || range.variant === "allTime",
		comparisonRange,
	});
	const allTime = range.variant === "allTime";
	const reportRange = useMemo(
		() =>
			allTime && reportDates
				? new DateRange({ start: new Date(reportDates.start), end: new Date(Date.parse(reportDates.end) - 1) })
				: range,
		[allTime, reportDates, range],
	);
	const [secondaryReportsStarted, setSecondaryReportsStarted] = useState(false);
	const enableSecondaryReports = secondaryReportsStarted || !activeMetric || stats !== undefined || statsError;
	const reportRangeReady = !allTime || reportDates != null;
	const enableRangeReports = enableSecondaryReports && reportRangeReady;
	const emptyAllTime = allTime && reportDates === null;
	useEffect(() => {
		if (!project || secondaryReportsStarted) return;
		if (enableSecondaryReports) {
			setSecondaryReportsStarted(true);
			return;
		}
		// Give the summary a head start without making slower summaries block other reports.
		const timer = window.setTimeout(() => setSecondaryReportsStarted(true), 350);
		return () => window.clearTimeout(timer);
	}, [project, secondaryReportsStarted, enableSecondaryReports]);

	const {
		graph,
		availableIntervals,
		comparisonGraph,
		displayComparisonRange,
		displayMetric,
		displayRange,
		displayInterval,
		isUpdating: graphUpdating,
		isLoading: graphLoading,
		isError: graphError,
	} = useProjectGraph({
		projectId,
		metric: reportMetric,
		range: reportRange,
		filters: visibleFilters,
		eventName,
		enabled: Boolean(activeMetric) && enableRangeReports,
		interval,
		comparisonRange,
	});
	const { data: live } = useCurrentVisitors(project?.id, { enabled: enableSecondaryReports });
	const projectName = project?.displayName;
	const currentVisitors = live?.count ?? 0;
	useEffect(() => {
		if (!projectName) return;
		document.title = currentVisitors > 1 ? `${projectName} (${currentVisitors})` : projectName;
	}, [projectName, currentVisitors]);

	const query = useMemo<ProjectQuery>(
		() => ({
			// biome-ignore lint/style/noNonNullAssertion: this is safe because code using this query will only run when project is defined.
			project: project!,
			metric: reportMetric,
			range: reportRange,
			filters: visibleFilters,
			eventName,
			comparisonRange,
			enabled: enableRangeReports,
		}),
		[project, reportMetric, reportRange, visibleFilters, eventName, comparisonRange, enableRangeReports],
	);

	useEffect(() => {
		if (eventName === "pageview" && activeMetric && activeMetric !== metric) setMetric(activeMetric);
	}, [activeMetric, eventName, metric, setMetric]);

	const toggleFilter = useCallback(
		(filter: DimensionFilter) => {
			const index = filters.findIndex(
				(f) => f.dimension === filter.dimension && f.key === filter.key && f.filterType === filter.filterType,
			);
			if (index === -1) {
				setFilters([...filters, filter]);
			} else if (filters[index].value !== filter.value || filters[index].inversed || filters[index].strict) {
				setFilters(filters.map((current, i) => (i === index ? filter : current)));
			} else {
				setFilters(filters.filter((_, i) => i !== index));
			}
		},
		[filters],
	);

	const selectEvent = (name: string) => {
		setEventName(name);
		if (name !== "pageview") {
			setFilters((current) =>
				current.filter((filter) => filter.dimension !== "url_entry" && filter.dimension !== "url_exit"),
			);
		}
	};

	const onSelectDimRow = useCallback(
		(value: DimensionTableRow, dimension: Dimension) => {
			toggleFilter(getDimensionFilter(dimension, value.dimensionValue));
		},
		[toggleFilter],
	);

	if (notFound) {
		return <div className={styles.notFound}>Project not found</div>;
	}
	if (!project && error) return <div className={styles.notFound}>Could not load project</div>;

	if (!project) return <ProjectLoading range={range} />;
	const visibleDimensions = (items: Dimension[]) =>
		items.filter(
			(dimension) =>
				!project.hiddenDimensions.includes(dimension) &&
				(eventName === "pageview" || (dimension !== "url_entry" && dimension !== "url_exit")),
		);
	const pageDimensions = visibleDimensions(["url", "url_entry", "url_exit", "fqdn"]);
	const campaignDimensions = visibleDimensions([
		"referrer",
		"utm_source",
		"utm_medium",
		"utm_campaign",
		"utm_content",
		"utm_term",
	]);
	const geoDimensions = visibleDimensions(["country", "city"]);
	const technologyDimensions = visibleDimensions(["platform", "browser"]);
	const deviceDimensions = visibleDimensions(["mobile", "screen_width", "orientation"]);

	return (
		<div className={styles.project}>
			<div className={styles.projectReport}>
				<div className={styles.projectHeader}>
					<ProjectHeader
						project={project}
						fadeTitle={fadeTitle}
						liveCount={live?.count}
						filters={visibleFilters}
						onSelectPage={(row) => onSelectDimRow(row, "url")}
					/>
					<SelectRange
						onSelect={setRange}
						range={range}
						allowAllTime
						comparison={comparison}
						onCompare={setComparison}
					/>
				</div>
				<SelectMetrics
					className={styles.projectStats}
					data={stats}
					metric={reportMetric}
					metrics={visibleMetrics}
					setMetric={setMetric}
					isLoading={statsLoading || statsUpdating}
					eventName={eventName}
					showAbsoluteChange={comparisonRange !== undefined}
				/>
				<SelectFilters
					eventName={eventName}
					onClearEvent={() => selectEvent("pageview")}
					value={visibleFilters}
					onChange={setFilters}
					dimensions={[...dimensions, "property" as const].filter(
						(dimension) =>
							!project.hiddenDimensions.includes(dimension) &&
							(eventName === "pageview" || (dimension !== "url_entry" && dimension !== "url_exit")),
					)}
				/>
				<article className={cls(cardStyles.card, styles.graphCard)}>
					{emptyAllTime ? (
						<div className={styles.emptyReport}>No events recorded for this project.</div>
					) : activeMetric ? (
						<LineGraph
							data={graph}
							comparisonData={comparisonGraph}
							comparisonRange={displayComparisonRange}
							title={eventMetricName(displayMetric, eventName)}
							metric={displayMetric}
							range={displayRange}
							interval={displayInterval}
							selectedInterval={interval}
							onSelectInterval={setInterval}
							onSelectRange={selectGraphRange}
							onUndoRange={undoGraphRange}
							availableIntervals={availableIntervals}
							isLoading={graphLoading || (!enableRangeReports && !graph && !statsError)}
							isUpdating={graphUpdating}
							hasError={graphError || (allTime && !reportRangeReady && statsError)}
						/>
					) : (
						<div className={styles.emptyReport}>No metrics are visible for this project.</div>
					)}
				</article>
			</div>
			{!emptyAllTime && !(allTime && !reportRangeReady && statsError) && (
				<div className={styles.tables}>
					{activeMetric && pageDimensions.length > 0 && (
						<PageDimensionTabsCard dimensions={pageDimensions} query={query} onSelect={onSelectDimRow} />
					)}
					{activeMetric && campaignDimensions.length > 0 && (
						<DimensionDropdownCard dimensions={campaignDimensions} query={query} onSelect={onSelectDimRow} />
					)}
					{activeMetric && geoDimensions.includes("country") && (
						<GeoCard dimensions={geoDimensions} query={query} onSelect={onSelectDimRow} />
					)}
					{activeMetric && geoDimensions.length > 0 && !geoDimensions.includes("country") && (
						<DimensionTabsCard dimensions={geoDimensions} query={query} onSelect={onSelectDimRow} />
					)}
					{activeMetric && technologyDimensions.length > 0 && (
						<DimensionTabsCard dimensions={technologyDimensions} query={query} onSelect={onSelectDimRow} />
					)}
					{activeMetric && deviceDimensions.length > 0 && (
						<DimensionDropdownCard dimensions={deviceDimensions} query={query} onSelect={onSelectDimRow} />
					)}
					<EventsCard query={query} onSelectEvent={selectEvent} allTime={allTime} />
					{activeMetric && !project.hiddenDimensions.includes("property") && (
						<PropertiesCard query={query} onSelect={toggleFilter} setFilters={setFilters} />
					)}
				</div>
			)}
		</div>
	);
};

const GeoCard = ({
	dimensions,
	query,
	onSelect,
}: {
	dimensions: Dimension[];
	query: ProjectQuery;
	onSelect: (value: DimensionTableRow, dimension: Dimension) => void;
}) => {
	const { data } = useDimension({
		dimension: "country",
		...query,
	});

	return (
		<article className={cls(cardStyles.card, styles.geoCard, "geocard")} data-full-width="true">
			<div className={styles.geoMap}>
				<Suspense fallback={null}>
					<Worldmap data={data} metric={query.metric} />
				</Suspense>
			</div>
			<div className={styles.geoTable}>
				<DimensionTabs dimensions={dimensions} query={query} onSelect={onSelect} />
			</div>
		</article>
	);
};
