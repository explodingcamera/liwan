import styles from "../settings.module.css";

import { Fragment, useMemo, useState } from "react";
import { Toggle } from "@base-ui/react/toggle";
import { ToggleGroup } from "@base-ui/react/toggle-group";

import { api, queryClient, useMutation, useQuery } from "@/api";
import { LoadingSpinner } from "@/components/ui/loading";
import type { Column } from "@/components/ui/table";
import { Table } from "@/components/ui/table";
import { createToast } from "@/components/ui/toast";
import { appPath } from "@/config";
import type { Dimension, DisplayOverride, ProjectVisibility } from "@/constants";
import { dimensionNames, displayOverrides, metricNames, metrics } from "@/constants";
import { invalidateProjects, useEntities, useMe, useProjects } from "@/hooks/api";
import { DeleteDialog } from "../dialogs";
import {
	CopyableSettingsField,
	getSettingsPathId,
	SettingsField,
	SettingsForm,
	SettingsHeader,
	SettingsLink,
	SettingsLoadError,
	SettingsPanel,
	SettingsTabs,
} from "../form";
import { Tags } from "../tags";
import { ProjectFunnels } from "./funnels";

export { CreateProject } from "./dialogs";

type ProjectTab = "general" | "display" | "funnels";
type DisplayKey = "metricDisplayOverrides" | "dimensionDisplayOverrides";

const visibilityLabels: Record<ProjectVisibility, string> = {
	private: "Private",
	public: "Public",
	unlisted: "Unlisted",
	internal: "Internal",
};

const displayLabels: Record<DisplayOverride, string> = {
	auto: "Auto",
	show: "Always",
	hide: "Hidden",
};
const displayDimensionGroups = [
	{
		label: "Campaigns",
		dimensions: ["referrer", "utm_source", "utm_medium", "utm_campaign", "utm_content", "utm_term"],
	},
	{ label: "Device", dimensions: ["platform", "browser", "mobile", "screen_width", "orientation"] },
	{ label: "Pages", dimensions: ["url", "url_entry", "url_exit", "fqdn"] },
	{ label: "Other", dimensions: ["country", "city", "property"] },
] as const satisfies readonly {
	label: string;
	dimensions: readonly Dimension[];
}[];
const projectTabs = [
	{ value: "general", label: "General" },
	{ value: "display", label: "Display" },
	{ value: "funnels", label: "Funnels" },
] as const satisfies readonly { value: ProjectTab; label: string }[];

export const ProjectsTable = () => {
	const { projects, isLoading, isLoadingError, error } = useProjects();
	const { role } = useMe();

	if (isLoadingError) return <SettingsLoadError error={error} resource="projects" />;

	const columns: Column<(typeof projects)[number]>[] = [
		{
			id: "displayName",
			header: "Name",
			render: (row) =>
				role === "admin" ? <a href={appPath(`/settings/projects/${row.id}`)}>{row.displayName}</a> : row.displayName,
			nowrap: true,
		},
		{
			id: "visibility",
			header: "Visibility",
			render: (row) => visibilityLabels[row.visibility],
		},
		{
			id: "entities",
			header: "Entities",
			render: (row) => (
				<>
					{row.entities.map((entity, i) => (
						<Fragment key={entity.id}>
							{i > 0 && ", "}
							{role === "admin" ? (
								<a href={appPath(`/settings/entities/${entity.id}`)}>{entity.displayName}</a>
							) : (
								entity.displayName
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
				<SettingsLink href={appPath(`/settings/projects/${row.id}`)} label={`Open ${row.displayName} settings`} />
			),
		});
	}

	return <Table columns={columns} rows={projects} isLoading={isLoading} />;
};

export const ProjectSettingsPage = ({ projectId }: { projectId: string }) => {
	const id = getSettingsPathId("/settings/projects/") || projectId;
	return <ProjectSettingsContent key={id} projectId={id} />;
};

const ProjectSettingsContent = ({ projectId }: { projectId: string }) => {
	const { projects, isLoading, isLoadingError, error } = useProjects();
	const { entities } = useEntities();
	const project = projects.find((project) => project.id === projectId);
	const [tab, setTab] = useState<ProjectTab>("general");
	const [nameDraft, setNameDraft] = useState<string>();
	const displayQueryKey = ["project-display-settings", projectId];
	const displaySettings = useQuery({
		queryKey: displayQueryKey,
		enabled: !!project,
		queryFn: () =>
			api["/api/internal/projects/{project_id}/settings"].get({ params: { project_id: projectId } }).json(),
	});
	const updateProject = useMutation({
		scope: { id: `project:${projectId}` },
		mutationFn: api["/api/internal/projects/{project_id}"].patch,
		onSuccess: () => createToast("Project updated", "success"),
		onError: () => createToast("Failed to update project", "error"),
		onSettled: invalidateProjects,
	});
	const updateDisplay = useMutation({
		scope: { id: `project-display:${projectId}` },
		mutationFn: api["/api/internal/projects/{project_id}/settings"].patch,
		onSuccess: () => createToast("Project display updated", "success"),
		onError: () => createToast("Failed to update project display", "error"),
		onSettled: () => Promise.all([queryClient.invalidateQueries({ queryKey: displayQueryKey }), invalidateProjects()]),
	});
	const pending = updateProject.isPending ? updateProject.variables?.json : undefined;
	const displayName = pending?.project?.displayName ?? project?.displayName ?? "";
	const visibility = pending?.project?.visibility ?? project?.visibility ?? "private";
	const settings = displaySettings.data && {
		...displaySettings.data,
		...(updateDisplay.isPending ? updateDisplay.variables?.json : undefined),
	};

	const entityTags = useMemo(
		() =>
			entities.map((entity) => ({
				value: entity.id,
				label: entity.displayName,
			})),
		[entities],
	);

	const selectedEntities = pending?.entities
		? pending.entities.map((id) => entityTags.find((tag) => tag.value === id) ?? { value: id, label: id })
		: (project?.entities.map((entity) => ({ value: entity.id, label: entity.displayName })) ?? []);

	const saveProject = (json: Parameters<typeof updateProject.mutate>[0]["json"]) => {
		updateProject.mutate({ params: { project_id: projectId }, json });
	};

	const setDisplay = (key: DisplayKey, name: string, display: DisplayOverride) => {
		if (!project || !settings) return;
		const overrides = { ...settings[key] };
		if (display === "auto") delete overrides[name];
		else overrides[name] = display;
		updateDisplay.mutate({
			params: { project_id: project.id },
			json: { [key]: overrides },
		});
	};

	const displayRow = (key: DisplayKey, name: string, label: string) => (
		<div className={styles.displayRow} key={name}>
			<span>{label}</span>
			<ToggleGroup
				aria-label={`${label} display`}
				className={styles.segmented}
				value={[settings?.[key]?.[name] ?? "auto"]}
				onValueChange={(values) => {
					const next = values.at(-1);
					if ((displayOverrides as readonly string[]).includes(next ?? "")) {
						setDisplay(key, name, next as DisplayOverride);
					}
				}}
			>
				{displayOverrides.map((display) => (
					<Toggle key={display} value={display}>
						{displayLabels[display]}
					</Toggle>
				))}
			</ToggleGroup>
		</div>
	);

	if (isLoadingError) return <SettingsLoadError error={error} resource="project settings" />;
	if (isLoading) return <LoadingSpinner />;
	if (!project) return <p>Project not found.</p>;

	return (
		<SettingsForm>
			<SettingsHeader
				title={nameDraft || displayName}
				backHref={appPath("/settings/projects")}
				backLabel="Back to projects"
			/>
			<SettingsTabs value={tab} onValueChange={setTab} tabs={projectTabs}>
				<SettingsPanel value="general" className={styles.detailPanel}>
					<CopyableSettingsField label="Project ID" value={project.id} />
					<SettingsField label="Project name" name="displayName">
						<input
							name="displayName"
							type="text"
							value={nameDraft ?? displayName}
							onChange={(event) => setNameDraft(event.currentTarget.value)}
							onBlur={(event) => {
								const name = event.currentTarget.value.trim() || project.id;
								setNameDraft(undefined);
								if (name !== displayName) {
									saveProject({ project: { displayName: name } });
								}
							}}
							autoComplete="off"
						/>
					</SettingsField>
					<SettingsField
						label="Visibility"
						description="Unlisted projects are public by direct link, but hidden from public project lists."
						name="visibility"
					>
						<select
							name="visibility"
							value={visibility}
							onChange={(event) => {
								const next = event.currentTarget.value as ProjectVisibility;
								saveProject({ project: { visibility: next } });
							}}
						>
							<option value="private">Private</option>
							<option value="unlisted">Unlisted</option>
							<option value="internal">Internal</option>
							<option value="public">Public</option>
						</select>
					</SettingsField>
					<Tags
						labelText="Associated entities"
						labelDescription="Entities whose data is included in this project."
						selected={selectedEntities}
						suggestions={entityTags}
						onAdd={(tag) => {
							saveProject({ entities: [...selectedEntities, tag].map((entity) => entity.value) });
						}}
						onDelete={(i) => {
							const next = selectedEntities.filter((_, index) => index !== i);
							saveProject({ entities: next.map((entity) => entity.value) });
						}}
					/>
					<div className={styles.dangerZone}>
						<div>
							<strong>Delete project</strong>
							<p>The project will be deleted. Its entities and event data will remain.</p>
						</div>
						<DeleteDialog
							id={project.id}
							displayName={project.displayName}
							type="project"
							onDeleted={() => {
								window.location.href = appPath("/settings/projects");
							}}
							trigger={
								<button type="button" className="button-danger">
									Delete project
								</button>
							}
						/>
					</div>
				</SettingsPanel>
				<SettingsPanel value="display">
					{displaySettings.isLoadingError && !settings && (
						<SettingsLoadError error={displaySettings.error} resource="project display settings" />
					)}
					{displaySettings.isPending && !settings && <LoadingSpinner />}
					{settings && (
						<>
							<p className={styles.displayHelp}>Auto follows data availability. Always may show partial results.</p>
							<div className={styles.displaySections}>
								<fieldset>
									<legend>Metrics</legend>
									<div className={styles.displayGrid}>
										{metrics.map((metric) => displayRow("metricDisplayOverrides", metric, metricNames[metric]))}
									</div>
								</fieldset>
								<fieldset>
									<legend>Dimensions</legend>
									<div className={styles.dimensionGroups}>
										{displayDimensionGroups.map((group) => (
											<section className={styles.dimensionGroup} key={group.label}>
												<h3>{group.label}</h3>
												{group.dimensions.map((dimension) =>
													displayRow("dimensionDisplayOverrides", dimension, dimensionNames[dimension]),
												)}
												{group.label === "Other" &&
													displayRow("metricDisplayOverrides", "custom_events", "Custom Events")}
											</section>
										))}
									</div>
								</fieldset>
							</div>
						</>
					)}
				</SettingsPanel>
				<SettingsPanel value="funnels">
					<ProjectFunnels projectId={project.id} />
				</SettingsPanel>
			</SettingsTabs>
		</SettingsForm>
	);
};
