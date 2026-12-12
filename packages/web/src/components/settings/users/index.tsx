import styles from "../settings.module.css";

import { useEffect, useState } from "react";

import { api, useMutation } from "@/api";
import { LoadingSpinner } from "@/components/ui/loading";
import type { Column } from "@/components/ui/table";
import { Table } from "@/components/ui/table";
import { createToast } from "@/components/ui/toast";
import { appPath, runtimeConfig } from "@/config";
import { invalidateTeams, invalidateUsers, useTeams, useUsers } from "@/hooks/api";
import { getUsername } from "@/utils";
import { DeleteDialog } from "../dialogs";
import {
	getSettingsPathId,
	SettingsForm,
	SettingsHeader,
	SettingsLink,
	SettingsLoadError,
	SettingsSwitch,
} from "../form";
import type { Tag } from "../tags";
import { Tags } from "../tags";

export { CreateUser } from "./dialogs";

export const UsersTable = () => {
	const { users, isLoading, error, isLoadingError } = useUsers();
	const rows = users.map((user) => ({ id: user.username, ...user }));

	if (isLoadingError) return <SettingsLoadError error={error} resource="users" />;

	const columns: Column<(typeof rows)[number]>[] = [
		{
			id: "displayName",
			header: "Display name",
			render: (row) => <a href={appPath(`/settings/users/${row.username}`)}>{row.displayName}</a>,
			nowrap: true,
		},
		{
			id: "username",
			header: "Username",
			render: (row) => row.username,
			nowrap: true,
		},
		{
			id: "role",
			header: "Role",
			render: (row) => row.role,
			full: true,
		},
		{
			id: "edit",
			render: (row) => (
				<SettingsLink href={appPath(`/settings/users/${row.username}`)} label={`Open ${row.username} settings`} />
			),
		},
	];

	return <Table columns={columns} rows={rows} isLoading={isLoading} />;
};

export const UserSettingsPage = ({ username: usernameProp }: { username: string }) => {
	const username = getSettingsPathId("/settings/users/") || usernameProp;
	return <UserSettingsContent key={username} username={username} />;
};

const UserSettingsContent = ({ username }: { username: string }) => {
	const { users, isLoading, error, isLoadingError } = useUsers();
	const { teams, isLoading: teamsLoading, isLoadingError: teamsFailed, error: teamsError } = useTeams();
	const user = users.find((u) => u.username === username);
	const [isAdmin, setIsAdmin] = useState(false);
	const [selectedTeams, setSelectedTeams] = useState<Tag[]>([]);
	const [initialized, setInitialized] = useState(false);
	const teamTags = teams.map((team) => ({ value: team.id, label: team.displayName }));
	const { mutate: saveUser } = useMutation({
		scope: { id: `user:${username}` },
		mutationFn: api["/api/internal/users/{username}"].patch,
		onSuccess: () => {
			invalidateUsers();
			invalidateTeams();
			createToast("User updated", "success");
		},
		onError: (error) => createToast(error.message, "error"),
	});

	const isSelf = getUsername() === username;
	const { mutate: revokeConnections, isPending: revokingConnections } = useMutation({
		mutationFn: api["/api/internal/users/{username}/connections"].delete,
		onSuccess: () => createToast("Connections revoked", "success"),
		onError: (error) => createToast(error.message, "error"),
	});
	const { mutate: revokeSessions, isPending: revoking } = useMutation({
		mutationFn: api["/api/internal/users/{username}/sessions"].delete,
		onSuccess: () => {
			createToast("Sessions revoked", "success");
			if (isSelf) window.location.href = appPath("/login");
		},
		onError: () => createToast("Failed to revoke sessions", "error"),
	});

	useEffect(() => {
		if (!user || isLoading || teamsLoading || initialized) return;
		setIsAdmin(user.role === "admin");
		setSelectedTeams(
			teams
				.filter((team) => team.users.includes(username))
				.map((team) => ({ value: team.id, label: team.displayName })),
		);
		setInitialized(true);
	}, [user, teams, username, isLoading, teamsLoading, initialized]);

	const updateTeams = (nextTeams: Tag[]) => {
		if (!user) return;
		setSelectedTeams(nextTeams);
		saveUser({
			params: { username: user.username },
			json: { teams: nextTeams.map((tag) => tag.value) },
		});
	};

	if (isLoadingError) return <SettingsLoadError error={error} resource="user settings" />;
	if (teamsFailed) return <SettingsLoadError error={teamsError} resource="teams" />;
	if (isLoading || teamsLoading) return <LoadingSpinner />;
	if (!user) return <p>User not found.</p>;
	if (!initialized) return <LoadingSpinner />;

	return (
		<SettingsForm>
			<SettingsHeader title={user.username} backHref={appPath("/settings/users")} backLabel="Back to users" />
			<div className={`${styles.detailPanel} ${styles.userDetailPanel}`}>
				<SettingsSwitch
					label="Administrator access"
					description={
						<>
							Allow this user to manage projects, entities, teams, and users.
							{isSelf && " You cannot change your own role."}
						</>
					}
					checked={isAdmin}
					disabled={isSelf}
					onCheckedChange={(checked) => {
						setIsAdmin(checked);
						saveUser({ params: { username: user.username }, json: { role: checked ? "admin" : "user" } });
					}}
				/>
				<Tags
					labelText="Teams"
					labelDescription="Team membership grants access to the team's projects."
					selected={selectedTeams.map((tag) => ({
						...tag,
						label: teams.find((team) => team.id === tag.value)?.displayName ?? tag.label,
					}))}
					suggestions={teamTags}
					onAdd={(tag) => updateTeams([...selectedTeams, tag])}
					onDelete={(index) => updateTeams(selectedTeams.filter((_, i) => i !== index))}
				/>
				{runtimeConfig?.mcp && (
					<div className={styles.dangerZone}>
						<div>
							<strong>Revoke connections</strong>
							<p>Disconnect all MCP clients for this account.</p>
						</div>
						<button
							type="button"
							className="button-secondary"
							disabled={revokingConnections}
							onClick={() => revokeConnections({ params: { username: user.username } })}
						>
							Revoke connections
						</button>
					</div>
				)}
				<div className={styles.dangerZone}>
					<div>
						<strong>Revoke sessions</strong>
						<p>Sign this user out on all devices without changing their password.</p>
					</div>
					<button
						type="button"
						className="button-secondary"
						disabled={revoking}
						onClick={() => revokeSessions({ params: { username: user.username } })}
					>
						Revoke sessions
					</button>
				</div>
				<div className={styles.dangerZone}>
					<div>
						<strong>Delete user</strong>
						<p>The user will immediately lose access to the dashboard.</p>
					</div>
					{isSelf ? (
						<button
							type="button"
							className="button-danger"
							onClick={() => createToast("You cannot delete your own account", "error")}
						>
							Delete user
						</button>
					) : (
						<DeleteDialog
							id={user.username}
							displayName={user.username}
							type="user"
							onDeleted={() => {
								window.location.href = appPath("/settings/users");
							}}
							trigger={
								<button type="button" className="button-danger">
									Delete user
								</button>
							}
						/>
					)}
				</div>
			</div>
		</SettingsForm>
	);
};
