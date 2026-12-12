import { api } from "./client";
import { projectsQuery } from "./projects";
import { queryClient } from "./query";

// Keep data fresh long enough for an island to mount after navigation preloads it.
const staleTime = 5_000;

export const meQuery = {
	queryKey: ["me"],
	queryFn: () => api["/api/internal/me"].get().json(),
	staleTime: 5 * 60_000,
	retry: false,
};

export const entitiesQuery = {
	queryKey: ["entities"],
	queryFn: () => api["/api/internal/entities"].get().json(),
	staleTime,
	retry: false,
};

export const usersQuery = {
	queryKey: ["users"],
	queryFn: () => api["/api/internal/users"].get().json(),
	staleTime,
	retry: false,
};

export const teamsQuery = {
	queryKey: ["teams"],
	queryFn: () => api["/api/internal/teams"].get().json(),
	staleTime,
};

export const apiKeysQuery = {
	queryKey: ["api_keys"],
	queryFn: () => api["/api/internal/api-keys"].get().json(),
	staleTime,
};

export const collectionQuery = {
	queryKey: ["collection-settings"],
	queryFn: () => api["/api/internal/settings"].get().json(),
	staleTime: 30_000,
};

export const authenticationQuery = {
	queryKey: ["authentication-settings"],
	queryFn: () => api["/api/internal/settings/authentication"].get().json(),
	staleTime,
};

const pageQueries = new Map<string, { queryKey: string[]; queryFn: () => Promise<unknown>; retry?: boolean }[]>([
	["/settings/projects", [projectsQuery]],
	["/settings/entities", [entitiesQuery]],
	["/settings/users", [usersQuery]],
	["/settings/teams", [teamsQuery]],
	["/settings/api-keys", [apiKeysQuery]],
	["/settings/collection", [collectionQuery]],
	["/settings/authentication", [authenticationQuery, teamsQuery]],
]);

/** Load the account and the destination's first render data in parallel. */
export function loadSettingsPage(path: string) {
	const queries = pageQueries.get(path === "/settings" ? "/settings/projects" : path) ?? [];
	return Promise.allSettled([
		queryClient.query(meQuery),
		...queries.map((query) => queryClient.query({ ...query, staleTime: "static" })),
	]);
}
