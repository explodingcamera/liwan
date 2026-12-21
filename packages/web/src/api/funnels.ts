import type { OASModel } from "fets";

import type { DashboardSpec } from "@/constants";
import { api, queryClient, useQuery } from ".";

export type Funnel = OASModel<DashboardSpec, "Funnel">;
export type FunnelDefinition = OASModel<DashboardSpec, "FunnelDefinition">;
export type FunnelStep = FunnelDefinition["steps"][number];

export const useFunnels = (projectId: string) =>
	useQuery({
		queryKey: ["project-funnels", projectId],
		queryFn: async () => {
			const result = await api["/api/internal/projects/{project_id}/funnels"]
				.get({ params: { project_id: projectId } })
				.json();
			if (typeof result === "string") throw new Error(result);
			return result.funnels;
		},
	});

export const invalidateFunnels = (projectId: string) =>
	Promise.all([
		queryClient.invalidateQueries({ queryKey: ["project-funnels", projectId] }),
		queryClient.invalidateQueries({ queryKey: ["funnel-report", projectId] }),
	]);
