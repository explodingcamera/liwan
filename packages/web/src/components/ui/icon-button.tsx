import styles from "./icon-button.module.css";

import type { ComponentProps } from "react";
import type { LucideIcon } from "lucide-react";

export const IconButton = ({
	icon: Icon,
	iconSize = 24,
	label,
	...props
}: ComponentProps<"button"> & { icon: LucideIcon; iconSize?: number; label: string }) => (
	<button {...props} type="button" className={styles.button} aria-label={label} title={label}>
		<Icon size={iconSize} strokeWidth={2.25} aria-hidden="true" />
	</button>
);
