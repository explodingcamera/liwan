import { api } from "./client";

export const projectsQuery = {
	queryKey: ["projects"],
	queryFn: () => api["/api/dashboard/projects"].get().json(),
	staleTime: 5_000,
};

export const projectQuery = (projectId: string) => ({
	queryKey: ["project", projectId],
	queryFn: () => api["/api/dashboard/project/{project_id}"].get({ params: { project_id: projectId } }).json(),
	staleTime: 5_000,
});

export function projectIdFromPath(path: string) {
	return /^\/p\/([^/]+)\/?$/.exec(path)?.[1];
}
