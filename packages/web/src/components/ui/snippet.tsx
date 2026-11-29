import styles from "./snippet.module.css";

import { CopyIcon } from "lucide-react";

import { runtimeConfig } from "@/config";
import { Input } from "./input";
import { createToast } from "./toast";

export const CopyButton = ({
	value,
	label,
	className = styles.copyButton,
	children,
}: {
	value: string;
	label: string;
	className?: string;
	children?: string;
}) => (
	<button
		type="button"
		className={className}
		title={`Copy ${label}`}
		aria-label={`Copy ${label}${children ? `: ${children}` : ""}`}
		onClick={async (event) => {
			const button = event.currentTarget;
			let copied = false;
			try {
				await navigator.clipboard.writeText(value);
				copied = true;
			} catch {
				// Keep copying available on HTTP and when the Clipboard API is blocked.
				const input = document.createElement("textarea");
				input.value = value;
				input.readOnly = true;
				input.style.position = "fixed";
				input.style.opacity = "0";
				(button.closest('[role="dialog"], dialog') ?? document.body).append(input);
				try {
					input.select();
					copied = document.execCommand("copy");
				} catch {
					// The browser can block the fallback as well.
				} finally {
					input.remove();
					button.focus();
				}
			}
			createToast(copied ? `${label} copied to clipboard` : `Failed to copy ${label}`, copied ? "info" : "error");
		}}
	>
		{children ?? <CopyIcon size={16} aria-hidden="true" />}
	</button>
);

export const CopyableValue = ({
	value,
	label,
	id,
	disabled,
}: {
	value: string;
	label: string;
	id?: string;
	disabled?: boolean;
}) => (
	<Input
		id={id}
		className={disabled ? undefined : styles.value}
		aria-label={id ? undefined : label}
		value={value}
		disabled={disabled}
		readOnly
		onFocus={(event) => event.currentTarget.select()}
		action={<CopyButton value={value} label={label} />}
	/>
);

export const Snippet = ({ entityId }: { entityId: string }) => {
	const baseUrl = runtimeConfig?.baseUrl ?? window.location.origin;
	const scriptUrl = `${baseUrl.replace(/\/$/, "")}/script.js`;
	const code = `<script\n  type="module"\n  src="${scriptUrl}"\n  data-entity="${entityId}"\n></script>`;

	return (
		<div className={`${styles.snippet} ${styles.codeBlock}`}>
			<CopyButton value={code} label="Snippet" />
			<pre>
				<code>
					{"<"}
					<span className={styles.tag}>script</span>
					{"\n  "}
					<span className={styles.attribute}>type</span>=<span className={styles.string}>{'"module"'}</span>
					{"\n  "}
					<span className={styles.attribute}>src</span>=<span className={styles.string}>{`"${scriptUrl}"`}</span>
					{"\n  "}
					<span className={styles.attribute}>data-entity</span>=<span className={styles.string}>{`"${entityId}"`}</span>
					{"\n></"}
					<span className={styles.tag}>script</span>
					{">"}
				</code>
			</pre>
		</div>
	);
};
