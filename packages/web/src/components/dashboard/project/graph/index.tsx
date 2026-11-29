import menuStyles from "@/components/ui/menu.module.css";
import styles from "./linegraph.module.css";

import { lazy, Suspense } from "react";
import { Menu } from "@base-ui/react/menu";
import { CalendarDaysIcon } from "lucide-react";

import type { DateRange } from "@/api/ranges.ts";
import type { GraphInterval, GraphResponse, Metric } from "@/constants.ts";
import type { ComparisonRange } from "../comparison";
import { ReportOverlay } from "../report-overlay";

const LineGraphInner = lazy(() => import("./linegraph.tsx").then(({ LineGraph }) => ({ default: LineGraph })));
const intervalLabels = {
	auto: "Auto",
	hour: "Hourly",
	day: "Daily",
	week: "Weekly",
	month: "Monthly",
};

export const LineGraph = ({
	isLoading,
	isUpdating,
	data,
	title,
	metric,
	range,
	interval = range.getGraphInterval(),
	selectedInterval = "auto",
	onSelectInterval,
	availableIntervals,
	onSelectRange,
	onUndoRange,
	comparisonData,
	comparisonRange,
	hasError,
}: {
	data?: DataPoint[];
	isLoading?: boolean;
	isUpdating?: boolean;
	title: string;
	metric: Metric;
	range: DateRange;
	interval?: GraphInterval;
	selectedInterval?: GraphInterval | "auto";
	onSelectInterval?: (interval: GraphInterval | "auto") => void;
	availableIntervals?: GraphInterval[];
	onSelectRange: (range: DateRange) => void;
	onUndoRange: () => void;
	comparisonData?: DataPoint[];
	comparisonRange?: ComparisonRange;
	hasError?: boolean;
}) => {
	const loading = isLoading || isUpdating;
	const activeInterval =
		selectedInterval !== "auto" && availableIntervals?.includes(selectedInterval) ? selectedInterval : "auto";

	return (
		<div className={styles.graphContainer}>
			<ReportOverlay
				loading={loading}
				delayed={!isLoading}
				label={isLoading ? "Loading graph" : "Updating graph"}
				error={hasError ? "Could not load the chart. Try another date range or resolution." : undefined}
			/>
			{onSelectInterval && availableIntervals && (
				<Menu.Root>
					<Menu.Trigger
						className={styles.intervalButton}
						aria-label={`Graph resolution: ${intervalLabels[activeInterval]}`}
						title={`Graph resolution: ${intervalLabels[activeInterval]}`}
					>
						<CalendarDaysIcon size={18} aria-hidden="true" />
						<span>{intervalLabels[activeInterval]}</span>
					</Menu.Trigger>
					<Menu.Portal>
						<Menu.Positioner className={menuStyles.positioner} align="start" sideOffset={4}>
							<Menu.Popup className={`${menuStyles.popup} ${styles.intervalPopup}`}>
								{(["auto", ...availableIntervals] as const).map((option) => (
									<Menu.Item
										key={option}
										className={`${menuStyles.item} ${styles.intervalItem}`}
										data-selected={option === activeInterval ? "true" : undefined}
										onClick={() => onSelectInterval(option)}
									>
										{intervalLabels[option]}
									</Menu.Item>
								))}
							</Menu.Popup>
						</Menu.Positioner>
					</Menu.Portal>
				</Menu.Root>
			)}
			<Suspense fallback={loading || hasError ? null : <ReportOverlay loading label="Loading graph" />}>
				<LineGraphInner
					data={data ?? []}
					title={title}
					metric={metric}
					range={range}
					interval={interval}
					hasResolutionControl={Boolean(onSelectInterval && availableIntervals)}
					canSelectRange={!loading && !hasError}
					onSelectRange={onSelectRange}
					onUndoRange={onUndoRange}
					comparisonData={comparisonData}
					comparisonRange={comparisonRange}
				/>
			</Suspense>
		</div>
	);
};

export type DataPoint = {
	x: Date;
	y: number;
};

export const toDataPoints = (data: GraphResponse["reports"][number]): DataPoint[] => {
	return data.map((point) => ({
		x: new Date(point.binStart),
		y: point.value,
	}));
};
