import type { SubmitEvent } from "react";
import { useRef } from "react";
import { navigate } from "astro:transitions/client";
import { PlusIcon } from "lucide-react";

import { api, useMutation } from "@/api";
import { Dialog } from "@/components/ui/dialog";
import { IconButton } from "@/components/ui/icon-button";
import { createToast } from "@/components/ui/toast";
import { appPath } from "@/config";
import { invalidateEntities, useMe } from "@/hooks/api";
import { CreateIdField } from "../dialogs";
import { SettingsField } from "../form";

export const CreateEntity = () => {
	const nameInput = useRef<HTMLInputElement>(null);
	const { role } = useMe();
	const { mutate, isPending } = useMutation({
		mutationFn: api["/api/internal/entities"].post,
		onSuccess: (_res, variables) => {
			createToast("Entity created", "success");
			invalidateEntities();
			navigate(appPath(`/settings/entities/${variables.json.id}`));
		},
		onError: (error) => createToast(error.message, "error"),
	});

	const handleSubmit = (event: SubmitEvent<HTMLFormElement>) => {
		event.preventDefault();
		event.stopPropagation();
		const { id, displayName } = Object.fromEntries(new FormData(event.currentTarget)) as {
			id: string;
			displayName: string;
		};
		mutate({ json: { id, displayName: displayName.trim() || id, projects: [] } });
	};

	if (role !== "admin") return null;

	return (
		<Dialog
			title="Create a new entity"
			description="Entities represent websites, apps, or services that send analytics events."
			trigger={<IconButton icon={PlusIcon} label="Create entity" />}
			initialFocus={nameInput}
		>
			<form onSubmit={handleSubmit}>
				<CreateIdField type="entity" />
				<SettingsField label="Entity name">
					<input ref={nameInput} name="displayName" type="text" placeholder="My Website" autoComplete="off" />
				</SettingsField>
				<div className="action-row">
					<Dialog.Close className="button-secondary">Cancel</Dialog.Close>
					<button type="submit" className="button-primary" disabled={isPending}>
						Create entity
					</button>
				</div>
			</form>
		</Dialog>
	);
};
