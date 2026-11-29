import styles from "./loading.module.css";

import { cls } from "@/utils";

/** A loading indicator that stays hidden for fast operations. */
export const LoadingSpinner = ({ immediate = false, label = "Loading" }: { immediate?: boolean; label?: string }) => (
	<div className={cls(styles.spinner, immediate && styles.immediate)} role="status" aria-label={label} />
);
