import cardStyles from "./dimensions/dimensions.module.css";

import { useDeferredValue, useState } from "react";
import { XIcon, ZapIcon, ZoomInIcon } from "lucide-react";

import { useFunnels } from "@/api/funnels";
import { Dialog } from "@/components/ui/dialog";
import { useCustomEvents } from "@/hooks/api";
import { cls, fuzzyFilter } from "@/utils";
import type { ProjectQuery } from ".";
import { DimensionValueBar, DimensionValueButton, ReportRows, ReportTabs } from "./dimensions";
import { DimensionMetricValue } from "./dimensions/metric-value";
import { ReportPagination, useReportPagination } from "./dimensions/pagination";
import { FunnelsPanel } from "./funnels";
import { formatMetricVal } from "./metric-format";
import { ReportOverlay } from "./report-overlay";

type EventRow = {
	name: string;
	completions?: number | null;
	uniques?: number | null;
	comparisonCompletions?: number | null;
	comparisonUniques?: number | null;
};

const uniquesTitle =
	"Distinct visitor groups, not individual people. Groups rotate daily; events without visitor metadata count separately.";

const EventMetricHeadings = () => (
	<div className={cardStyles.eventMetricHeadings}>
		<div className={cls(cardStyles.metricHeading, cardStyles.completionsColumn)}>Completions</div>
		<div className={cls(cardStyles.metricHeading, cardStyles.uniquesColumn)} title={uniquesTitle}>
			Uniques
		</div>
	</div>
);

export const EventsCard = ({
	query,
	onSelectEvent,
	allTime,
}: {
	query: ProjectQuery;
	onSelectEvent: (name: string) => void;
	allTime: boolean;
}) => {
	const { data: funnels } = useFunnels(query.project.id);
	const showEvents = !query.project.customEventsHidden;
	const showFunnels = !!funnels?.length;
	if (!showEvents && !showFunnels) return null;

	const items = [];
	if (showEvents) {
		items.push({
			value: "events",
			label: "Events",
			heading: <EventMetricHeadings />,
			content: <CustomEventsPanel query={query} onSelectEvent={onSelectEvent} />,
		});
	}
	if (showFunnels) {
		items.push({
			value: "funnels",
			label: "Funnels",
			heading: <div className={cardStyles.metricHeading}>Conversion</div>,
			content: <FunnelsPanel query={query} allTime={allTime} funnels={funnels} />,
		});
	}
	return (
		<article className={cardStyles.card}>
			<ReportTabs items={items} label="Events and funnels" />
		</article>
	);
};

const CustomEventsPanel = ({
	query,
	onSelectEvent,
}: {
	query: ProjectQuery;
	onSelectEvent: (name: string) => void;
}) => {
	const [search, setSearch] = useState("");
	const deferredSearch = useDeferredValue(search);
	const unsupportedFilter = query.filters.some(
		(filter) => filter.dimension === "url_entry" || filter.dimension === "url_exit",
	);
	const events = useCustomEvents({
		projectId: query.project.id,
		range: query.range,
		filters: query.filters,
		enabled: query.enabled && !query.project.customEventsHidden && !unsupportedFilter,
		comparisonRange: query.comparisonRange,
	});
	const isLoading = events.isLoading || (!query.enabled && !unsupportedFilter && !events.data && !events.error);
	const rows = (events.data?.rows ?? []).filter(
		(row) => query.eventName === "pageview" || row.name === query.eventName,
	);
	const searchResults = deferredSearch ? fuzzyFilter(deferredSearch, rows, ["name"]) : rows;
	const { pageRows, hasPages, previous, next } = useReportPagination(rows, query);

	const failed = !isLoading && !unsupportedFilter && !!events.error;
	const errorMessage = failed ? "Could not load this breakdown." : undefined;
	const empty = unsupportedFilter
		? "Entry and exit page filters are not supported for custom events."
		: !isLoading && !failed && rows.length === 0
			? "No custom events in this range"
			: undefined;
	const biggest = rows.reduce((max, row) => Math.max(max, row.completions ?? 0, row.comparisonCompletions ?? 0), 0);
	const renderRow = (row: EventRow) => (
		<div
			key={row.name}
			className={cardStyles.dimensionRow}
			title={
				row.comparisonCompletions === undefined
					? undefined
					: `Comparison: ${formatMetricVal(row.comparisonCompletions, "views")} completions, ${formatMetricVal(row.comparisonUniques, "unique_visitors")} uniques`
			}
		>
			<DimensionValueBar
				value={row.completions}
				comparisonValue={row.comparisonCompletions}
				biggest={biggest}
				metric="views"
				selected={query.eventName === row.name}
			>
				<ZapIcon size={16} />
				<DimensionValueButton onSelect={() => onSelectEvent(query.eventName === row.name ? "pageview" : row.name)}>
					{row.name}
				</DimensionValueButton>
			</DimensionValueBar>
			<DimensionMetricValue
				className={cardStyles.completionsColumn}
				value={row.completions}
				comparisonValue={row.comparisonCompletions}
				metric="views"
			/>
			<DimensionMetricValue
				className={cardStyles.uniquesColumn}
				value={row.uniques}
				comparisonValue={row.comparisonUniques}
				metric="unique_visitors"
			/>
		</div>
	);

	return (
		<>
			<ReportRows loading={isLoading} hasData={!!events.data} failed={failed}>
				{empty ? (
					<div className={cardStyles.dimensionEmpty}>
						<div>{empty}</div>
					</div>
				) : (
					pageRows?.map(renderRow)
				)}
			</ReportRows>
			<div className={cardStyles.cardFooter} inert={failed}>
				<Dialog
					title="Events"
					description="Custom event completions and unique visitor groups."
					hideTitle
					hideDescription
					className={cardStyles.detailsModal}
					trigger={
						<button type="button" className={cls(cardStyles.showMore, empty && cardStyles.showMoreHidden)}>
							<ZoomInIcon size={16} />
							Show details
						</button>
					}
				>
					<div className={cardStyles.dimensionTable} style={{ "--count": searchResults.length } as React.CSSProperties}>
						<div className={cardStyles.dimensionHeader}>
							<div>Events</div>
							<EventMetricHeadings />
							<Dialog.Close className={cardStyles.detailsClose} aria-label="Close dialog">
								<XIcon size={20} />
							</Dialog.Close>
						</div>
						<input
							type="search"
							placeholder="Search"
							value={search}
							onChange={(event) => setSearch(event.target.value)}
							className={cardStyles.search}
						/>
						<div className={cardStyles.detailRows} aria-busy={isLoading} data-error={failed || undefined}>
							{searchResults.map(renderRow)}
							<ReportOverlay loading={isLoading} delayed={!!events.data} error={errorMessage} />
							{events.data?.truncated && <div className={cardStyles.dimensionEmpty}>Showing the top events only.</div>}
						</div>
					</div>
				</Dialog>
				{hasPages && !empty && !failed && <ReportPagination previous={previous} next={next} />}
			</div>
			<ReportOverlay className={cardStyles.reportError} error={errorMessage} />
		</>
	);
};
