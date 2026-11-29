import styles from "./snippet.module.css";

import { CopyIcon } from "lucide-react";

import { runtimeConfig } from "@/config";
import { createToast } from "./toast";

const CopyButton = ({ value, label }: { value: string; label: string }) => (
	<button
		type="button"
		className={styles.copyButton}
		aria-label={`Copy ${label.toLowerCase()}`}
		onClick={() =>
			navigator.clipboard
				.writeText(value)
				.then(() => createToast(`${label} copied to clipboard`, "info"))
				.catch(() => createToast(`Failed to copy ${label.toLowerCase()} to clipboard`, "error"))
		}
	>
		<CopyIcon size={16} />
	</button>
);

export const CopyableValue = ({ value, label }: { value: string; label: string }) => (
	<div className={styles.snippet}>
		<input
			className={styles.value}
			aria-label={label}
			value={value}
			readOnly
			onFocus={(event) => event.currentTarget.select()}
		/>
		<CopyButton value={value} label={label} />
	</div>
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
