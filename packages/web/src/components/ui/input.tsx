import styles from "./input.module.css";

import type { ComponentProps, ReactNode } from "react";

/** A native input with an optional, separately focusable trailing action. */
export const Input = ({ action, ...props }: ComponentProps<"input"> & { action?: ReactNode }) => {
	if (!action) return <input {...props} />;

	return (
		<div className={styles.control}>
			<input {...props} />
			<div className={styles.action}>{action}</div>
		</div>
	);
};
