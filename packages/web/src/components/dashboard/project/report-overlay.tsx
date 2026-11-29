import styles from "./card.module.css";

import { LoadingSpinner } from "@/components/ui/loading";
import { cls } from "@/utils";

export const ReportOverlay = ({
	loading,
	delayed,
	label = "Loading report",
	error,
	className,
}: {
	loading?: boolean;
	delayed?: boolean;
	label?: string;
	error?: string;
	className?: string;
}) => {
	if (loading) {
		return (
			<div className={cls(styles.reportOverlay, styles.loadingOverlay)} data-delayed={delayed || undefined}>
				<LoadingSpinner immediate label={label} />
			</div>
		);
	}
	if (!error) return null;
	return (
		<div className={cls(styles.reportOverlay, className)} role="alert">
			{error}
		</div>
	);
};
