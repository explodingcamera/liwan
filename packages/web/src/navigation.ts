import { basePath } from "@/config";

export function prepareNavigation(path: string, signal: AbortSignal) {
	if (!path.startsWith(`${basePath}/`)) return;
	const route = path.slice(basePath.length).replace(/\/$/, "");
	// Let the destination's loading state take over if the API is slow.
	const deadline = AbortSignal.any([signal, AbortSignal.timeout(350)]);
	if (deadline.aborted) return;

	let load: Promise<void>;
	if (route === "/settings" || route.startsWith("/settings/")) {
		load = import("@/api/settings").then(async ({ loadSettingsPage }) => {
			if (!deadline.aborted) await loadSettingsPage(route);
		});
	} else if (route === "" || route.startsWith("/p/")) {
		load = Promise.all([import("@/api/projects"), import("@/api/query")]).then(
			async ([{ projectIdFromPath, projectsQuery, projectQuery }, { queryClient }]) => {
				if (deadline.aborted) return;
				const projectId = projectIdFromPath(route);
				if (!route) await queryClient.query({ ...projectsQuery, staleTime: "static" });
				else if (projectId) await queryClient.query({ ...projectQuery(projectId), staleTime: "static" });
			},
		);
	} else {
		return;
	}

	return Promise.race([
		load.catch(() => {}),
		new Promise<void>((resolve) => deadline.addEventListener("abort", () => resolve(), { once: true })),
	]);
}
