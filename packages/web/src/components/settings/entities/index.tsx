import styles from "../settings.module.css";

import { Fragment, useMemo, useState } from "react";

import { api, queryClient, useMutation, useQuery } from "@/api";
import { LoadingSpinner } from "@/components/ui/loading";
import { CopyButton, Snippet } from "@/components/ui/snippet";
import type { Column } from "@/components/ui/table";
import { Table } from "@/components/ui/table";
import { createToast } from "@/components/ui/toast";
import { appPath } from "@/config";
import type { EntityCollectionSettings } from "@/constants";
import { invalidateEntities, useEntities, useMe, useProjects } from "@/hooks/api";
import { DeleteDialog } from "../dialogs";
import {
	AllowedHostnamesEditor,
	DocsLink,
	FiltersEditor,
	GeoSelect,
	RetentionSelect,
	VisitorModeSelect,
} from "../filters";
import {
	CopyableSettingsField,
	getSettingsPathId,
	SettingsField,
	SettingsFieldset,
	SettingsForm,
	SettingsHeader,
	SettingsLink,
	SettingsLoadError,
	SettingsPanel,
	SettingsTabs,
} from "../form";
import type { Tag } from "../tags";
import { Tags } from "../tags";

export { CreateEntity } from "./dialogs";

type EntityTab = "general" | "collection" | "filters";
type EntitySettingsSection = "collection" | "filters";

const entityTabs = [
	{ value: "general", label: "General" },
	{ value: "collection", label: "Collection" },
	{ value: "filters", label: "Filters" },
] as const satisfies readonly { value: EntityTab; label: string }[];

export const EntitiesTable = () => {
	const { entities, isLoading, error, isLoadingError } = useEntities();
	const { role } = useMe();

	if (isLoadingError) return <SettingsLoadError error={error} resource="entities" />;

	const columns: Column<(typeof entities)[number]>[] = [
		{
			id: "displayName",
			header: "Name",
			render: (row) =>
				role === "admin" ? <a href={appPath(`/settings/entities/${row.id}`)}>{row.displayName}</a> : row.displayName,
			nowrap: true,
		},
		{
			id: "id",
			header: "ID",
			render: (row) => (
				<CopyButton value={row.id} label="Entity ID" className={styles.entityId}>
					{row.id}
				</CopyButton>
			),
			nowrap: true,
		},
		{
			id: "projects",
			header: "Projects",
			render: (row) => (
				<>
					{row.projects.map((project, i) => (
						<Fragment key={project.id}>
							{i > 0 && ", "}
							{role === "admin" ? (
								<a href={appPath(`/settings/projects/${project.id}`)}>{project.displayName}</a>
							) : (
								project.displayName
							)}
						</Fragment>
					))}
				</>
			),
			full: true,
		},
	];
	if (role === "admin") {
		columns.push({
			id: "edit",
			render: (row) => (
				<SettingsLink href={appPath(`/settings/entities/${row.id}`)} label={`Open ${row.displayName} settings`} />
			),
		});
	}

	return <Table columns={columns} rows={entities} isLoading={isLoading} />;
};

export const EntitySettingsPage = ({ entityId }: { entityId: string }) => {
	const id = getSettingsPathId("/settings/entities/") || entityId;
	return <EntitySettingsContent key={id} entityId={id} />;
};

const EntitySettingsContent = ({ entityId }: { entityId: string }) => {
	const { entities, isLoading, error, isLoadingError } = useEntities();
	const { projects } = useProjects();
	const entity = entities.find((entity) => entity.id === entityId);
	const [tab, setTab] = useState<EntityTab>("general");
	const [nameDraft, setNameDraft] = useState<string>();
	const collectionQueryKey = ["entity-collection-settings", entityId];
	const collectionSettings = useQuery({
		queryKey: collectionQueryKey,
		enabled: !!entity,
		queryFn: async () =>
			(await api["/api/dashboard/entity/{entity_id}/settings"].get({ params: { entity_id: entityId } }).json())
				.settings,
	});
	const updateEntity = useMutation({
		scope: { id: `entity:${entityId}` },
		mutationFn: api["/api/dashboard/entity/{entity_id}"].put,
		onSuccess: () => createToast("Entity updated", "success"),
		onError: () => createToast("Failed to update entity", "error"),
		onSettled: invalidateEntities,
	});
	const updateCollection = useMutation({
		scope: { id: `entity-collection:${entityId}` },
		mutationFn: ({ settings }: { settings: EntityCollectionSettings; section: EntitySettingsSection }) =>
			api["/api/dashboard/entity/{entity_id}/settings"].put({ params: { entity_id: entityId }, json: settings }),
		onSuccess: (_, { section }) => createToast(`Entity ${section} updated`, "success"),
		onError: (_, { section }) => createToast(`Failed to update entity ${section}`, "error"),
		onSettled: () => queryClient.invalidateQueries({ queryKey: collectionQueryKey }),
	});
	const pending = updateEntity.isPending ? updateEntity.variables?.json : undefined;
	const displayName = pending?.displayName ?? entity?.displayName ?? "";
	const settings = updateCollection.isPending ? updateCollection.variables?.settings : collectionSettings.data;

	const projectTags = useMemo(
		() =>
			projects.map((project) => ({
				value: project.id,
				label: project.displayName,
			})),
		[projects],
	);

	const selectedProjects = pending?.projects
		? pending.projects.map((id) => projectTags.find((tag) => tag.value === id) ?? { value: id, label: id })
		: (entity?.projects.map((project) => ({ value: project.id, label: project.displayName })) ?? []);

	const saveEntity = (nextDisplayName: string, nextProjects: Tag[]) => {
		if (!entity) return;
		updateEntity.mutate({
			params: { entity_id: entity.id },
			json: { displayName: nextDisplayName, projects: nextProjects.map((tag) => tag.value) },
		});
	};

	const saveCollectionSettings = (
		patch: Partial<EntityCollectionSettings>,
		section: EntitySettingsSection = "collection",
	) => {
		if (!settings) return;
		updateCollection.mutate({ settings: { ...settings, ...patch }, section });
	};

	if (isLoadingError) return <SettingsLoadError error={error} resource="entity settings" />;
	if (isLoading) return <LoadingSpinner />;
	if (!entity) return <p>Entity not found.</p>;

	return (
		<SettingsForm>
			<SettingsHeader
				title={nameDraft || displayName}
				backHref={appPath("/settings/entities")}
				backLabel="Back to entities"
			/>
			<SettingsTabs value={tab} onValueChange={setTab} tabs={entityTabs}>
				<SettingsPanel value="general" className={styles.detailPanel}>
					<CopyableSettingsField label="Entity ID" value={entity.id} />
					<SettingsField label="Entity name" name="displayName">
						<input
							name="displayName"
							type="text"
							value={nameDraft ?? displayName}
							onChange={(event) => setNameDraft(event.currentTarget.value)}
							onBlur={(event) => {
								const name = event.currentTarget.value.trim() || entity.id;
								setNameDraft(undefined);
								if (name !== displayName) {
									saveEntity(name, selectedProjects);
								}
							}}
							autoComplete="off"
						/>
					</SettingsField>
					<SettingsFieldset legend="Tracking snippet" description="Add this script to pages tracked by this entity.">
						<Snippet entityId={entity.id} />
					</SettingsFieldset>
					<Tags
						labelText="Associated projects"
						labelDescription="Projects that include analytics data from this entity."
						selected={selectedProjects}
						suggestions={projectTags}
						onAdd={(tag) => {
							const next = [...selectedProjects, tag];
							saveEntity(displayName, next);
						}}
						onDelete={(i) => {
							const next = selectedProjects.filter((_, index) => index !== i);
							saveEntity(displayName, next);
						}}
					/>
					<div className={styles.dangerZone}>
						<div>
							<strong>Delete entity</strong>
							<p>The entity will be removed from its projects and will no longer accept events.</p>
						</div>
						<DeleteDialog
							id={entity.id}
							displayName={entity.displayName}
							type="entity"
							onDeleted={() => {
								window.location.href = appPath("/settings/entities");
							}}
							trigger={
								<button type="button" className="button-danger">
									Delete entity
								</button>
							}
						/>
					</div>
				</SettingsPanel>
				{!settings && (
					<SettingsPanel value={tab === "filters" ? "filters" : "collection"}>
						{collectionSettings.isLoadingError ? (
							<SettingsLoadError error={collectionSettings.error} resource="entity settings" />
						) : (
							<LoadingSpinner />
						)}
					</SettingsPanel>
				)}
				{settings && (
					<>
						<SettingsPanel value="collection">
							<SettingsField
								label="Visitor grouping"
								description={
									<>
										Controls how repeat visits are grouped for this entity. <DocsLink hash="visitor-grouping" />
									</>
								}
								name="visitorGroupMode"
							>
								<VisitorModeSelect
									id="entityVisitorGroupMode"
									value={settings.visitorGroupMode ?? null}
									onChange={(visitorGroupMode) => saveCollectionSettings({ visitorGroupMode })}
									allowInherit
								/>
							</SettingsField>
							<SettingsField
								label="Session metrics"
								description={
									<>
										Required for bounce rate, time on site, entry page, and exit page.{" "}
										<DocsLink hash="session-metrics" />
									</>
								}
								name="trackSessions"
							>
								<select
									name="trackSessions"
									value={settings.trackSessions == null ? "inherit" : String(settings.trackSessions)}
									onChange={(event) => {
										const trackSessions =
											event.currentTarget.value === "inherit" ? null : event.currentTarget.value === "true";
										saveCollectionSettings({ trackSessions });
									}}
								>
									<option value="inherit">Inherit global</option>
									<option value="true">Track</option>
									<option value="false">Do not track</option>
								</select>
							</SettingsField>
							<SettingsField
								label="UTM parameters"
								description={
									<>
										Stores campaign fields like source, medium, campaign, term, and content.{" "}
										<DocsLink hash="utm-parameters" />
									</>
								}
								name="trackUtmParams"
							>
								<select
									name="trackUtmParams"
									value={settings.trackUtmParams == null ? "inherit" : String(settings.trackUtmParams)}
									onChange={(event) => {
										const trackUtmParams =
											event.currentTarget.value === "inherit" ? null : event.currentTarget.value === "true";
										saveCollectionSettings({ trackUtmParams });
									}}
								>
									<option value="inherit">Inherit global</option>
									<option value="true">Track</option>
									<option value="false">Do not track</option>
								</select>
							</SettingsField>
							<SettingsField
								label="Geolocation detail"
								description={
									<>
										Choose how much location data to store for this entity. <DocsLink hash="geolocation" />
									</>
								}
								name="trackGeo"
							>
								<GeoSelect
									id="entityTrackGeo"
									value={settings.trackGeo ?? null}
									onChange={(trackGeo) => saveCollectionSettings({ trackGeo })}
									allowInherit
								/>
							</SettingsField>
							<SettingsField
								label="History retention"
								description={
									<>
										Automatically delete event data older than the selected period.{" "}
										<DocsLink hash="retention-and-pruning" />
									</>
								}
								name="historyRetention"
							>
								<RetentionSelect
									value={settings.dataRetention}
									onChange={(dataRetention) => saveCollectionSettings({ dataRetention })}
									allowInherit
								/>
							</SettingsField>
						</SettingsPanel>
						<SettingsPanel value="filters">
							<SettingsField
								label="Allowed hostnames"
								description={
									<>
										Only accept events from matching hostnames. Leave empty to allow all hostnames. Type a hostname and
										press Enter. Supports exact hostnames and <code>*.</code> wildcards in the subdomain position.
									</>
								}
								name="allowedHostnames"
							>
								<AllowedHostnamesEditor
									value={settings.allowedHostnames}
									onChange={(allowedHostnames) => saveCollectionSettings({ allowedHostnames }, "filters")}
								/>
							</SettingsField>
							<FiltersEditor
								rules={settings.ingestDropRules}
								setRules={(ingestDropRules) => saveCollectionSettings({ ingestDropRules }, "filters")}
								scope="entity"
							/>
						</SettingsPanel>
					</>
				)}
			</SettingsTabs>
		</SettingsForm>
	);
};
