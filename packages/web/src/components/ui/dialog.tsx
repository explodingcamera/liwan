import styles from "./dialog.module.css";

import type { ComponentProps, ReactElement } from "react";
import { Dialog as Dia } from "@base-ui/react";

import { cls } from "@/utils";

export type DialogProps = {
	title: string;
	description?: string;
	hideDescription?: boolean;
	trigger?: ReactElement | false;
	children: React.ReactNode;
	open?: boolean;
	onOpenChange?: (open: boolean) => void;
	initialFocus?: ComponentProps<typeof Dia.Popup>["initialFocus"];
	className?: string;
	hideTitle?: boolean;
};

export const Dialog = ({
	title,
	description,
	hideDescription,
	trigger,
	children,
	open,
	onOpenChange,
	initialFocus,
	className,
	hideTitle,
}: DialogProps) => {
	return (
		<Dia.Root open={open} onOpenChange={onOpenChange}>
			{trigger && (
				<Dia.Trigger nativeButton={typeof trigger.type !== "string" || trigger.type === "button"} render={trigger} />
			)}
			<Dia.Portal>
				<Dia.Backdrop className={styles.overlay} />

				<Dia.Viewport className={styles.viewport}>
					<Dia.Popup className={cls(styles.content, className)} initialFocus={initialFocus}>
						<Dia.Title className={styles.title} hidden={hideTitle}>
							{title}
						</Dia.Title>
						{description && (
							<Dia.Description hidden={hideDescription} className={styles.description}>
								{description}
							</Dia.Description>
						)}
						{children}
					</Dia.Popup>
				</Dia.Viewport>
			</Dia.Portal>
		</Dia.Root>
	);
};

Dialog.Close = Dia.Close;
