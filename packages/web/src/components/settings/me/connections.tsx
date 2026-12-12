import formStyles from "../form.module.css";

import { XIcon } from "lucide-react";

import { api, queryClient, useMutation, useQuery } from "@/api";
import { Table } from "@/components/ui/table";
import { createToast } from "@/components/ui/toast";
import { appPath, runtimeConfig } from "@/config";
import { CopyableSettingsField, SettingsLoadError } from "../form";

const connectionsKey = ["account-mcp-connections"];
const connectionDate = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });

const renderDate = (timestamp: number | bigint | null | undefined) => {
	if (timestamp == null) return "—";
	const date = new Date(Number(timestamp) * 1000);
	return <time dateTime={date.toISOString()}>{connectionDate.format(date)}</time>;
};

export const AccountConnections = () => {
	const mcpUrl = new URL(appPath("/mcp"), runtimeConfig?.baseUrl ?? window.location.origin).href;
	const {
		data: connections,
		isPending,
		isLoadingError,
		error,
	} = useQuery({
		queryKey: connectionsKey,
		queryFn: () => api["/api/internal/me/connections"].get().json(),
	});
	const disconnect = useMutation({
		mutationFn: (id: string) =>
			api["/api/internal/me/connections/{connection_id}"].delete({ params: { connection_id: id } }),
		onSuccess: async () => {
			await queryClient.invalidateQueries({ queryKey: connectionsKey });
			createToast("Client disconnected", "success");
		},
		onError: (error) => createToast(error.message, "error"),
	});

	return (
		<>
			<CopyableSettingsField
				label="MCP server URL"
				value={mcpUrl}
				description={
					<>
						Add this URL to your MCP client to connect it to Liwan.{" "}
						<a href="https://liwan.dev/guides/mcp/">Read the setup guide</a>
					</>
				}
			/>
			{isLoadingError ? (
				<SettingsLoadError error={error} resource="connections" />
			) : (
				<Table
					rows={connections ?? []}
					isLoading={isPending}
					emptyMessage="No active connections."
					columns={[
						{ id: "client", header: "Client", render: ({ name }) => name },
						{
							id: "projects",
							header: "Projects with read access",
							full: true,
							render: ({ projects }) =>
								projects === "all" ? "All accessible projects" : projects.join(", ") || "None",
						},
						{
							id: "lastUsed",
							header: "Last accessed",
							nowrap: true,
							render: ({ lastUsed }) => renderDate(lastUsed),
						},
						{
							id: "expires",
							header: "Expires",
							nowrap: true,
							render: ({ expires }) => renderDate(expires),
						},
						{
							id: "action",
							nowrap: true,
							render: ({ id, name }) => (
								<button
									type="button"
									className={formStyles.settingsLink}
									aria-label={`Disconnect ${name}`}
									title="Disconnect this client"
									disabled={disconnect.isPending}
									onClick={() => disconnect.mutate(id)}
								>
									<XIcon size={18} aria-hidden="true" />
								</button>
							),
						},
					]}
				/>
			)}
		</>
	);
};
