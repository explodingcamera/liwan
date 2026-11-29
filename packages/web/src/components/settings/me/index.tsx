import formStyles from "../form.module.css";
import settingsStyles from "../settings.module.css";

import type { SubmitEvent } from "react";
import { useEffect, useState } from "react";
import { XIcon } from "lucide-react";

import { api, queryClient, useMutation, useQuery } from "@/api";
import { Dialog } from "@/components/ui/dialog";
import { LoadingSpinner } from "@/components/ui/loading";
import { Table } from "@/components/ui/table";
import { createToast } from "@/components/ui/toast";
import { appPath } from "@/config";
import { invalidateUsers, useMe } from "@/hooks/api";
import { getUsername } from "@/utils";
import { SettingsField, SettingsHeader, SettingsPanel, SettingsTabs } from "../form";

const accountTabs = [
	{ value: "general", label: "General" },
	{ value: "sessions", label: "Sessions" },
] as const;

const sessionsKey = ["account-sessions"];
const countryNames = new Intl.DisplayNames(undefined, { type: "region" });
const sessionDate = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });

const AccountSessions = () => {
	const {
		data: sessions,
		isPending,
		isLoadingError,
	} = useQuery({
		queryKey: sessionsKey,
		queryFn: () => api["/api/dashboard/auth/me/sessions"].get().json(),
	});
	const revoke = useMutation({
		mutationFn: (id: string) =>
			api["/api/dashboard/auth/me/sessions/{session_id}"].delete({ params: { session_id: id } }),
		onSuccess: async () => {
			await queryClient.invalidateQueries({ queryKey: sessionsKey });
			createToast("Session signed out", "success");
		},
		onError: (error) => createToast(error.message, "error"),
	});

	if (isLoadingError) return <p>Could not load active sessions.</p>;

	return (
		<Table
			rows={sessions ?? []}
			isLoading={isPending}
			emptyMessage="No active sessions."
			columns={[
				{
					id: "session",
					header: "Device",
					nowrap: true,
					render: ({ current, device }) =>
						current ? `${device ?? "Unknown device"} (this device)` : (device ?? "Unknown device"),
				},
				{
					id: "lastUsedAt",
					header: "Last accessed",
					full: true,
					nowrap: true,
					render: ({ lastUsedAt }) =>
						lastUsedAt ? <time dateTime={lastUsedAt}>{sessionDate.format(new Date(lastUsedAt))}</time> : "—",
				},
				...(sessions?.some(({ city, country }) => city || country)
					? [
							{
								id: "location",
								header: "Location",
								nowrap: true,
								render: ({ city, country }: NonNullable<typeof sessions>[number]) => {
									const countryName = country && /^[A-Z]{2}$/i.test(country) ? countryNames.of(country) : country;
									return [city, countryName].filter(Boolean).join(", ") || "—";
								},
							},
						]
					: []),
				{
					id: "action",
					nowrap: true,
					render: ({ id, current }) =>
						current ? (
							""
						) : (
							<button
								type="button"
								className={formStyles.settingsLink}
								aria-label="Sign out this session"
								title="Sign out this session"
								disabled={revoke.isPending}
								onClick={() => revoke.mutate(id)}
							>
								<XIcon size={18} aria-hidden="true" />
							</button>
						),
				},
			]}
		/>
	);
};

export const MyAccount = () => {
	const [tab, setTab] = useState<(typeof accountTabs)[number]["value"]>("general");
	const [passwordOpen, setPasswordOpen] = useState(false);
	const [nameDraft, setNameDraft] = useState<string>();

	const { username: queriedUsername, displayName, hasPassword, isLoading, authError, refetch } = useMe();
	const username = queriedUsername ?? getUsername();
	useEffect(() => {
		if (authError) createToast("You don't have permission to view this page", "error");
	}, [authError]);

	const profile = useMutation({
		mutationFn: (displayName: string) => api["/api/dashboard/auth/me/profile"].put({ json: { displayName } }),
		onSuccess: async () => {
			await refetch();
			setNameDraft(undefined);
			invalidateUsers();
			createToast("Display name updated", "success");
		},
		onError: (error) => createToast(error.message, "error"),
	});

	const { mutate, isPending } = useMutation({
		mutationFn: api["/api/dashboard/auth/me/password"].put,
		onSuccess: () => {
			createToast("Password updated", "success");
			setPasswordOpen(false);
			void queryClient.invalidateQueries({ queryKey: sessionsKey });
		},
		onError: (error) => createToast(error.message, "error"),
	});
	const deleteAccount = useMutation({
		mutationFn: () => api["/api/dashboard/auth/me"].delete(),
		onSuccess: () => {
			queryClient.clear();
			window.location.assign(appPath("/"));
		},
		onError: (error) => createToast(error.message, "error"),
	});

	const updatePassword = (event: SubmitEvent<HTMLFormElement>) => {
		event.preventDefault();
		if (!username) return;

		const data = new FormData(event.currentTarget);
		const newPassword = data.get("newPassword") as string;
		const currentPassword = data.get("currentPassword") as string;
		const confirmNewPassword = data.get("confirmNewPassword") as string;
		if (newPassword !== confirmNewPassword) {
			createToast("Passwords do not match", "error");
			return;
		}

		mutate({ json: { password: newPassword, currentPassword } });
	};

	if (authError) return null;

	if (!username) return <LoadingSpinner />;

	return (
		<>
			<SettingsHeader title="My Account" />
			<SettingsTabs value={tab} onValueChange={setTab} tabs={accountTabs}>
				<SettingsPanel value="general">
					<SettingsField label="Username">
						<input type="text" value={username} disabled />
					</SettingsField>
					<form
						onSubmit={(event) => {
							event.preventDefault();
							event.currentTarget.querySelector("input")?.blur();
						}}
					>
						<SettingsField label="Display name">
							<input
								type="text"
								value={nameDraft ?? displayName ?? username}
								onChange={(event) => setNameDraft(event.currentTarget.value)}
								onBlur={(event) => {
									const value = event.currentTarget.value;
									if (value !== displayName) profile.mutate(value);
									else setNameDraft(undefined);
								}}
								autoComplete="name"
								disabled={displayName === undefined || profile.isPending}
							/>
						</SettingsField>
					</form>
					<div className={settingsStyles.dangerZone}>
						<div>
							<strong>Change password</strong>
							<p>
								{hasPassword === false
									? "Manage your password through your identity provider."
									: hasPassword === undefined && !isLoading
										? "Could not load your password settings."
										: "Changing your password signs you out on other devices."}
							</p>
						</div>
						<Dialog
							title="Change password"
							description="Changing your password signs you out on other devices."
							open={passwordOpen}
							onOpenChange={setPasswordOpen}
							trigger={
								<button type="button" className="button-secondary" disabled={hasPassword !== true}>
									Change
								</button>
							}
						>
							<form onSubmit={updatePassword}>
								<SettingsField label="Current password*">
									<input required type="password" name="currentPassword" autoComplete="current-password" />
								</SettingsField>
								<SettingsField label="New password*">
									<input minLength={8} required type="password" name="newPassword" autoComplete="new-password" />
								</SettingsField>
								<SettingsField label="Confirm new password*">
									<input minLength={8} required type="password" name="confirmNewPassword" autoComplete="new-password" />
								</SettingsField>
								<div className="action-row">
									<Dialog.Close className="button-secondary">Cancel</Dialog.Close>
									<button type="submit" className="button-primary" disabled={isPending}>
										Update password
									</button>
								</div>
							</form>
						</Dialog>
					</div>
					<div className={settingsStyles.dangerZone}>
						<div>
							<strong>Delete account</strong>
							<p>Delete your account and sign out of all sessions. Analytics data is not affected.</p>
						</div>
						<Dialog
							title="Delete account"
							description="This permanently deletes your account and signs you out of all sessions. It does not delete analytics data."
							trigger={
								<button type="button" className="button-danger">
									Delete
								</button>
							}
						>
							<form
								onSubmit={(event) => {
									event.preventDefault();
									deleteAccount.mutate();
								}}
							>
								<div className="action-row">
									<Dialog.Close className="button-secondary">Cancel</Dialog.Close>
									<button type="submit" className="button-danger" disabled={deleteAccount.isPending}>
										Delete account
									</button>
								</div>
							</form>
						</Dialog>
					</div>
				</SettingsPanel>
				<SettingsPanel value="sessions">{tab === "sessions" && <AccountSessions />}</SettingsPanel>
			</SettingsTabs>
		</>
	);
};
