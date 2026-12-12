import type { ReactElement, SubmitEvent } from "react";
import { useRef, useState } from "react";
import { RefreshCwIcon } from "lucide-react";

import { api, useMutation } from "@/api";
import { Dialog } from "@/components/ui/dialog";
import { IconButton } from "@/components/ui/icon-button";
import { Input } from "@/components/ui/input";
import { createToast } from "@/components/ui/toast";
import { invalidateEntities, invalidateProjects, invalidateTeams, invalidateUsers } from "@/hooks/api";
import { SettingsField } from "./form";

const toTitleCase = (str: string) => str[0].toUpperCase() + str.slice(1);

const generateId = () => crypto.getRandomValues(new Uint32Array(1))[0].toString(16).padStart(8, "0");

export const CreateIdField = ({ type }: { type: "project" | "entity" }) => {
	const [id, setId] = useState(generateId);
	const label = `${toTitleCase(type)} ID`;

	return (
		<SettingsField
			label={`${label}*`}
			description={
				type === "project"
					? "Used in dashboard URLs, cannot be changed later."
					: "Used in the tracking snippet, cannot be changed later."
			}
		>
			<Input
				required
				pattern="(?![.]{1,2}$)[A-Za-z0-9_.\-]{1,40}"
				name="id"
				type="text"
				placeholder={type === "project" ? "my-project" : "my-website"}
				autoComplete="off"
				value={id}
				onChange={(event) => setId(event.currentTarget.value)}
				action={
					<IconButton
						icon={RefreshCwIcon}
						iconSize={16}
						label={`Generate ${type} ID`}
						onClick={() => setId(generateId())}
					/>
				}
			/>
		</SettingsField>
	);
};

export const DeleteDialog = ({
	id,
	displayName,
	type,
	trigger,
	onDeleted,
}: {
	id: string;
	displayName: string;
	type: "project" | "entity" | "user" | "team";
	trigger: ReactElement;
	onDeleted?: () => void;
}) => {
	const closeRef = useRef<HTMLButtonElement>(null);

	const endpoints = {
		project: (id: string) =>
			api["/api/internal/projects/{project_id}"].delete({
				params: { project_id: id },
			}),
		entity: (id: string) =>
			api["/api/internal/entities/{entity_id}"].delete({
				params: { entity_id: id },
			}),
		user: (id: string) =>
			api["/api/internal/users/{username}"].delete({
				params: { username: id },
			}),
		team: (id: string) => api["/api/internal/teams/{team_id}"].delete({ params: { team_id: id } }),
	} as const;

	const { mutate, isPending } = useMutation({
		mutationFn: () => endpoints[type](id),
		onSuccess: () => {
			closeRef?.current?.click();
			switch (type) {
				case "project":
					invalidateProjects();
					break;
				case "entity":
					invalidateEntities();
					break;
				case "user":
					invalidateUsers();
					break;
				case "team":
					invalidateTeams();
					break;
			}
			createToast(`${toTitleCase(type)} deleted`, "success");
			onDeleted?.();
		},
		onError: (error) => createToast(error.message, "error"),
	});

	const handleSubmit = (event: SubmitEvent<HTMLFormElement>) => {
		event.preventDefault();
		event.stopPropagation();
		mutate();
	};

	return (
		<Dialog
			title={`Delete ${toTitleCase(type)}: ${displayName}`}
			description={`Are you sure you want to delete this ${type}?\n ${
				type === "entity" ? "This will not delete the data associated with it." : "This action cannot be undone."
			}`}
			trigger={trigger}
		>
			<form onSubmit={handleSubmit}>
				<div className="action-row">
					<Dialog.Close className="button-secondary" ref={closeRef}>
						Cancel
					</Dialog.Close>
					<button type="submit" className="button-danger" disabled={isPending}>
						Delete {type}
					</button>
				</div>
			</form>
		</Dialog>
	);
};
