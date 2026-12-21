import cardStyles from "./dimensions/dimensions.module.css";
import styles from "./funnels.module.css";

import { useEffect, useRef, useState } from "react";
import { scaleLinear } from "d3-scale";
import { keepPreviousData, useIsFetching } from "@tanstack/react-query";
import { ChartNoAxesColumnDecreasingIcon, ChevronRightIcon, LinkIcon, XIcon, ZapIcon } from "lucide-react";

import { api, queryClient, useQuery } from "@/api";
import type { Funnel } from "@/api/funnels";
import { Dialog } from "@/components/ui/dialog";
import type { ReportRange } from "@/constants";
import type { ProjectQuery } from ".";
import { DimensionValueBar, DimensionValueButton, ReportRows } from "./dimensions";
import { ReportPagination, useReportPagination } from "./dimensions/pagination";
import { ReportOverlay } from "./report-overlay";

const percent = new Intl.NumberFormat(undefined, { style: "percent", maximumFractionDigits: 1 });
const count = new Intl.NumberFormat();

export const FunnelsPanel = ({
	query,
	allTime,
	funnels,
}: {
	query: ProjectQuery;
	allTime: boolean;
	funnels: Funnel[];
}) => {
	const { pageRows, hasPages, previous, next } = useReportPagination(funnels, query);
	const panel = useRef<HTMLDivElement>(null);
	const [visible, setVisible] = useState(false);
	const pageReports = {
		queryKey: ["funnel-report", query.project.id],
		predicate: ({ queryKey }: { queryKey: readonly unknown[] }) =>
			!!pageRows?.some((funnel) => funnel.id === queryKey[2]),
	};
	const loading = useIsFetching({ ...pageReports, type: "active" }, queryClient) > 0;
	const hasResults = loading && queryClient.getQueriesData(pageReports).some(([, data]) => data !== undefined);

	useEffect(() => {
		const element = panel.current;
		if (!element || visible) return;
		const observer = new IntersectionObserver(
			([entry]) => {
				if (entry.isIntersecting) {
					setVisible(true);
					observer.disconnect();
				}
			},
			{ rootMargin: "200px" },
		);
		observer.observe(element);
		return () => observer.disconnect();
	}, [visible]);

	return (
		<>
			<ReportRows ref={panel} loading={loading} hasData={hasResults}>
				{pageRows?.map((funnel) => (
					<FunnelRow key={funnel.id} funnel={funnel} query={query} allTime={allTime} enabled={visible} />
				))}
			</ReportRows>
			{hasPages && (
				<div className={cardStyles.cardFooter}>
					<ReportPagination previous={previous} next={next} />
				</div>
			)}
		</>
	);
};

const FunnelRow = ({
	funnel,
	query,
	allTime,
	enabled,
}: {
	funnel: Funnel;
	query: ProjectQuery;
	allTime: boolean;
	enabled: boolean;
}) => {
	const [open, setOpen] = useState(false);
	const { project, filters, range } = query;
	const reportRange: ReportRange = allTime ? "all_time" : range.toAPI();
	const timezone = Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
	const report = useQuery({
		queryKey: ["funnel-report", project.id, funnel.id, reportRange, timezone, filters],
		enabled: enabled || open,
		staleTime: 60_000,
		retry: false,
		placeholderData: keepPreviousData,
		queryFn: async () => {
			const result = await api["/api/internal/projects/{project_id}/reports/funnels/{funnel_id}"]
				.post({
					params: { project_id: project.id, funnel_id: funnel.id },
					json: { range: reportRange, timezone, filters },
				})
				.json();
			if (typeof result === "string") throw new Error(result);
			return result;
		},
	});
	const counts = report.data?.counts;
	const started = counts?.[0];
	const completed = counts?.at(-1);
	const conversion = started && completed != null ? completed / started : undefined;
	const rate = conversion == null ? "—" : percent.format(conversion);
	const description = report.isError
		? "Conversion unavailable"
		: report.isPending
			? "Loading conversion"
			: conversion == null
				? "Not enough data"
				: `${rate} conversion`;
	return (
		<Dialog
			title={funnel.name}
			description="Funnel conversion and drop-off within one hour of the first step"
			hideTitle
			hideDescription
			className={cardStyles.detailsModal}
			open={open}
			onOpenChange={setOpen}
			trigger={
				<button
					type="button"
					className={cardStyles.dimensionRow}
					aria-label={`Open ${funnel.name} funnel, ${description}`}
					aria-busy={report.isPlaceholderData}
				>
					<DimensionValueBar value={conversion} biggest={1} metric="views">
						<ChartNoAxesColumnDecreasingIcon size={16} aria-hidden="true" />
						<DimensionValueButton>{funnel.name}</DimensionValueButton>
						<span className={cardStyles.openButton} aria-hidden="true">
							<ChevronRightIcon size={20} aria-hidden="true" />
						</span>
					</DimensionValueBar>
					<span className={styles.rate} title={description}>
						{rate}
					</span>
				</button>
			}
		>
			<div className={cardStyles.dimensionHeader}>
				<div className={styles.title}>{funnel.name}</div>
				<div className={cardStyles.metricHeading} title="Distinct visitor groups. Visitor IDs rotate daily.">
					Unique visitors
				</div>
				<Dialog.Close className={cardStyles.detailsClose} aria-label="Close funnel">
					<XIcon size={20} />
				</Dialog.Close>
			</div>
			<div className={styles.detailState} aria-busy={report.isFetching}>
				<div inert={report.isPending || report.isError}>
					<FunnelChart
						funnel={report.data?.funnel ?? funnel}
						counts={report.data?.counts ?? funnel.steps.map(() => null)}
					/>
				</div>
				<ReportOverlay error={report.error?.message} />
			</div>
			<ReportOverlay loading={report.isPending || report.isPlaceholderData} delayed={report.isPlaceholderData} />
		</Dialog>
	);
};

const FunnelChart = ({ funnel, counts }: { funnel: Funnel; counts: (number | null)[] }) => {
	const started = counts[0] ?? 0;
	const width = scaleLinear([0, started || 1], [0, 100]);
	return (
		<div className={styles.chart}>
			<ol className={styles.steps}>
				{funnel.steps.map((step, index) => {
					const reached = counts[index];
					const previous = counts[index - 1];
					const share = !started || reached == null ? null : percent.format(reached / started);
					const dropOff =
						reached != null && previous != null && reached < previous ? percent.format(1 - reached / previous) : null;
					return (
						<li
							key={index}
							className={styles.stepRow}
							style={
								{
									"--step-share": width(reached ?? 0) / 100,
									"--previous-share": width(previous ?? 0) / 100,
								} as React.CSSProperties
							}
						>
							<div className={styles.stepTrack}>
								{previous != null && reached != null && <span className={styles.connector} aria-hidden="true" />}
								<span className={styles.stepBar} data-empty={reached == null || reached === 0} aria-hidden="true" />
							</div>
							<div className={styles.stepLabels}>
								<div className={styles.stepName}>
									{step.type === "pageview" ? (
										<LinkIcon size={16} aria-hidden="true" />
									) : (
										<ZapIcon size={16} aria-hidden="true" />
									)}
									<DimensionValueButton>{step.value}</DimensionValueButton>
								</div>
								{dropOff && (
									<span
										className={`${cardStyles.metricChange} ${styles.dropOff}`}
										title={`${dropOff} drop-off from the previous step`}
									>
										−{dropOff}
									</span>
								)}
							</div>
							<div className={`${cardStyles.metricValues} ${styles.stepMetrics}`}>
								<span>{reached == null ? "—" : count.format(reached)}</span>
								{share != null && (
									<span className={cardStyles.metricChange} title={`${share} of starting visitors reached this step`}>
										{share}
									</span>
								)}
							</div>
						</li>
					);
				})}
			</ol>
		</div>
	);
};
