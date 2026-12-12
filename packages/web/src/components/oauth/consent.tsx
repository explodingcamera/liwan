import styles from "./consent.module.css";

import { useEffect, useState } from "react";

import { api, useMutation, useQuery } from "@/api";
import { projectsQuery } from "@/api/projects";
import { SettingsField } from "@/components/settings/form";
import { type Tag, Tags } from "@/components/settings/tags";
import { LoadingSpinner } from "@/components/ui/loading";
import { appPath } from "@/config";
import type { ConsentPrompt } from "@/constants";

type ProjectAccess = "all" | "selected";
const decisionEndpoint = api["/api/internal/oauth/decision"];

export function ConsentPage() {
	const [prompt, setPrompt] = useState<ConsentPrompt & { callbackOrigin: string }>();
	const [error, setError] = useState<string>();
	const [projectAccess, setProjectAccess] = useState<ProjectAccess>("all");
	const [selected, setSelected] = useState<Tag[]>([]);
	const projects = useQuery({
		...projectsQuery,
		enabled: Boolean(prompt) && projectAccess === "selected",
		retry: false,
	});
	const options = (projects.data?.projects ?? []).map(({ id, displayName }) => ({
		value: id,
		label: displayName || id,
	}));
	const { mutate: submitDecision, isPending: submitting } = useMutation({
		mutationFn: async (request: Parameters<typeof decisionEndpoint.post>[0]) => {
			const result = await decisionEndpoint.post(request).json();
			if (typeof result === "string") throw new Error(result);
			return result;
		},
		onSuccess: ({ redirect }) => window.location.replace(redirect),
		onError: () => setError("Could not complete authorization. Check your selection or reconnect from your client."),
	});

	useEffect(() => {
		const controller = new AbortController();
		const { pathname, search } = window.location;
		const params = new URLSearchParams(search);
		const redirectUri = params.get("redirect_uri") ?? "";
		api["/api/internal/oauth/consent"]
			.post({
				json: {
					clientId: params.get("client_id") ?? "",
					redirectUri,
					responseType: params.get("response_type") ?? "",
					codeChallengeMethod: params.get("code_challenge_method") ?? "",
					codeChallenge: params.get("code_challenge") ?? "",
					state: params.get("state") ?? undefined,
					scope: params.get("scope") ?? undefined,
					resource: params.get("resource") ?? "",
				},
				signal: controller.signal,
			})
			.json()
			.then((prompt) => {
				if (typeof prompt === "string") throw new Error(prompt);
				if (!controller.signal.aborted) {
					setPrompt({ ...prompt, callbackOrigin: new URL(redirectUri).origin });
				}
			})
			.catch((error: unknown) => {
				if (controller.signal.aborted) return;
				if (error && typeof error === "object" && "status" in error && error.status === 401) {
					const query = new URLSearchParams({ returnTo: pathname + search });
					window.location.replace(appPath(`/login?${query}`));
				} else {
					setError("Could not verify this client. Try connecting again from your client.");
				}
			});
		return () => controller.abort();
	}, []);

	if (!prompt) {
		return (
			<main className={styles.page}>
				{error ? (
					<p className={styles.error} role="alert">
						{error}
					</p>
				) : (
					<LoadingSpinner label="Verifying connection" />
				)}
			</main>
		);
	}

	const decide = (allow: boolean) => {
		if (submitting || (allow && projectAccess === "selected" && !selected.length)) return;
		setError(undefined);
		const projects = projectAccess === "all" ? "all" : selected.map(({ value }) => value);
		submitDecision({ json: { consent: prompt.consent, allow, projects: allow ? projects : undefined } });
	};

	return (
		<main className={styles.page}>
			<section className={styles.panel} aria-labelledby="consent-title">
				<header className={styles.header}>
					<h1 id="consent-title">Connect {prompt.name}?</h1>
					<dl className={styles.origins}>
						<dt>Website</dt>
						<dd>{prompt.origin}</dd>
						<dt>Redirects to</dt>
						<dd>{prompt.callbackOrigin}</dd>
					</dl>
				</header>
				<form
					className={styles.form}
					onSubmit={(event) => {
						event.preventDefault();
						decide(true);
					}}
				>
					<p className={styles.description}>Choose which project reports this app can view.</p>
					<SettingsField
						label="Project access"
						htmlFor="consent-project-access"
						description={
							projectAccess === "all"
								? prompt.admin
									? "Includes projects created later."
									: "Includes projects you gain access to later."
								: undefined
						}
					>
						<select
							id="consent-project-access"
							value={projectAccess}
							disabled={submitting}
							onChange={(event) => setProjectAccess(event.currentTarget.value === "all" ? "all" : "selected")}
						>
							<option value="all">{prompt.admin ? "All projects" : "All accessible projects"}</option>
							<option value="selected">Selected projects</option>
						</select>
					</SettingsField>
					{projectAccess === "selected" && (
						<Tags
							labelText="Choose projects"
							placeholderText={projects.isPending ? "Loading projects…" : "Search projects"}
							labelDescription={
								projects.isError
									? "Could not load projects."
									: !projects.isPending && options.length === 0
										? "There are no projects to select."
										: undefined
							}
							selected={selected}
							suggestions={options}
							disabled={submitting || projects.isPending || projects.isError}
							onAdd={(tag) => setSelected((current) => [...current, tag])}
							onDelete={(index) => setSelected((current) => current.filter((_, position) => position !== index))}
						/>
					)}
					<div className={styles.actions}>
						<button type="button" className="button-secondary" disabled={submitting} onClick={() => decide(false)}>
							Cancel
						</button>
						<button
							type="submit"
							className="button-primary"
							disabled={submitting || (projectAccess === "selected" && (!selected.length || projects.isError))}
						>
							Allow access
						</button>
					</div>
				</form>
				{error && (
					<p className={styles.error} role="alert">
						{error}
					</p>
				)}
			</section>
		</main>
	);
}
