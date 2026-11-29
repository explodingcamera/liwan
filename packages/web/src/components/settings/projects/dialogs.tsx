import type { SubmitEvent } from "react";
import { useRef } from "react";
import { navigate } from "astro:transitions/client";
import { PlusIcon } from "lucide-react";

import { api, useMutation } from "@/api";
import { Dialog } from "@/components/ui/dialog";
import { IconButton } from "@/components/ui/icon-button";
import { createToast } from "@/components/ui/toast";
import { appPath } from "@/config";
import type { ProjectVisibility } from "@/constants";
import { invalidateProjects, useMe } from "@/hooks/api";
import { CreateIdField } from "../dialogs";
import { SettingsField } from "../form";

export const CreateProject = () => {
	const nameInput = useRef<HTMLInputElement>(null);
	const { role } = useMe();
	const { mutate, isPending } = useMutation({
		mutationFn: api["/api/dashboard/project/{project_id}"].post,
		onSuccess: (_res, variables) => {
			createToast("Project created", "success");
			invalidateProjects();
			navigate(appPath(`/settings/projects/${variables.params.project_id}`));
		},
		onError: (error) => createToast(error.message, "error"),
	});

	const handleSubmit = (event: SubmitEvent<HTMLFormElement>) => {
		event.preventDefault();
		event.stopPropagation();
		const { id, displayName, visibility } = Object.fromEntries(new FormData(event.currentTarget)) as {
			id: string;
			displayName: string;
			visibility: ProjectVisibility;
		};

		mutate({
			params: { project_id: id },
			json: {
				displayName: displayName.trim() || id,
				visibility,
				entities: [],
			},
		});
	};

	if (role !== "admin") return null;

	return (
		<Dialog
			title="Create a new project"
			description="Projects group one or more entities for reporting and access control."
			trigger={<IconButton icon={PlusIcon} label="Create project" />}
			initialFocus={nameInput}
		>
			<form onSubmit={handleSubmit}>
				<CreateIdField type="project" />
				<SettingsField label="Project name">
					<input ref={nameInput} name="displayName" type="text" placeholder="My Project" autoComplete="off" />
				</SettingsField>
				<SettingsField
					label="Visibility"
					description="Unlisted projects are public by direct link, but hidden from public project lists."
				>
					<select name="visibility" defaultValue="private">
						<option value="private">Private</option>
						<option value="unlisted">Unlisted</option>
						<option value="internal">Internal</option>
						<option value="public">Public</option>
					</select>
				</SettingsField>

				<div className="action-row">
					<Dialog.Close className="button-secondary">Cancel</Dialog.Close>
					<button type="submit" className="button-primary" disabled={isPending}>
						Create project
					</button>
				</div>
			</form>
		</Dialog>
	);
};
