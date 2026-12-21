import styles from "./funnels.module.css";

import { type SubmitEvent, useRef, useState } from "react";
import { ArrowDownIcon, ArrowUpIcon, PencilIcon, PlusIcon, Trash2Icon } from "lucide-react";

import { api, useMutation } from "@/api";
import { type Funnel, type FunnelDefinition, type FunnelStep, invalidateFunnels, useFunnels } from "@/api/funnels";
import { Dialog } from "@/components/ui/dialog";
import { IconButton } from "@/components/ui/icon-button";
import { LoadingSpinner } from "@/components/ui/loading";
import { Table } from "@/components/ui/table";
import { createToast } from "@/components/ui/toast";
import { useMe } from "@/hooks/api";
import { SettingsField, SettingsLoadError } from "../form";

const funnelPath = "/api/internal/projects/{project_id}/funnels/{funnel_id}";
const emptySteps: FunnelStep[] = [
	{ type: "pageview", value: "" },
	{ type: "event", value: "" },
];

export const ProjectFunnels = ({ projectId }: { projectId: string }) => {
	const { data, isPending, isLoadingError, error } = useFunnels(projectId);
	const { role } = useMe();

	if (isLoadingError) return <SettingsLoadError error={error} resource="funnels" />;
	if (isPending) return <LoadingSpinner />;

	return (
		<div className={styles.settings}>
			<div className={styles.heading}>
				<p>Funnels measure conversion and drop-off on your project dashboard.</p>
				{role === "admin" && <FunnelEditor projectId={projectId} />}
			</div>
			{data?.length ? (
				<Table
					rows={data}
					isLoading={false}
					columns={[
						{ id: "name", header: "Name", render: (funnel) => funnel.name, full: true },
						{ id: "steps", header: "Steps", render: (funnel) => String(funnel.steps.length) },
						...(role === "admin"
							? [
									{
										id: "actions",
										render: (funnel: Funnel) => (
											<div className={styles.actions}>
												<FunnelEditor projectId={projectId} funnel={funnel} />
												<DeleteFunnel projectId={projectId} funnel={funnel} />
											</div>
										),
									},
								]
							: []),
					]}
				/>
			) : (
				<p className={styles.empty}>No funnels yet.</p>
			)}
		</div>
	);
};

const FunnelEditor = ({ projectId, funnel }: { projectId: string; funnel?: Funnel }) => {
	const [open, setOpen] = useState(false);
	return (
		<Dialog
			title={funnel ? "Edit funnel" : "Create funnel"}
			description="Add 2 to 8 steps. Page paths and event names must match exactly."
			className={styles.editor}
			trigger={
				funnel ? (
					<IconButton icon={PencilIcon} iconSize={18} label={`Edit ${funnel.name}`} />
				) : (
					<button type="button" className="button-secondary">
						<PlusIcon size={16} /> Add funnel
					</button>
				)
			}
			open={open}
			onOpenChange={setOpen}
		>
			<FunnelForm projectId={projectId} funnel={funnel} onSaved={() => setOpen(false)} />
		</Dialog>
	);
};

const FunnelForm = ({ projectId, funnel, onSaved }: { projectId: string; funnel?: Funnel; onSaved: () => void }) => {
	const initialSteps = funnel?.steps ?? emptySteps;
	const [steps, setSteps] = useState(() => initialSteps.map((step, id) => ({ id, step })));
	const nextId = useRef(initialSteps.length);
	const save = useMutation({
		mutationFn: async (json: FunnelDefinition) => {
			if (funnel) {
				await api[funnelPath].put({ params: { project_id: projectId, funnel_id: funnel.id }, json });
			} else {
				await api["/api/internal/projects/{project_id}/funnels"].post({ params: { project_id: projectId }, json });
			}
		},
		onSuccess: () => {
			createToast(funnel ? "Funnel updated" : "Funnel created", "success");
			onSaved();
			return invalidateFunnels(projectId);
		},
	});

	const submit = (event: SubmitEvent<HTMLFormElement>) => {
		event.preventDefault();
		event.stopPropagation();
		const name = String(new FormData(event.currentTarget).get("name") ?? "");
		save.mutate({ name, steps: steps.map(({ step }) => step) });
	};

	const changeStep = (index: number, step: FunnelStep) =>
		setSteps(steps.map((row, i) => (i === index ? { ...row, step } : row)));

	const moveStep = (index: number, direction: -1 | 1) => {
		const reordered = [...steps];
		const [step] = reordered.splice(index, 1);
		reordered.splice(index + direction, 0, step);
		setSteps(reordered);
	};

	return (
		<form onSubmit={submit}>
			<fieldset disabled={save.isPending} className={styles.fields}>
				<SettingsField label="Funnel name">
					<input name="name" defaultValue={funnel?.name} placeholder="Signup funnel" required maxLength={100} />
				</SettingsField>
				{steps.map(({ id, step }, index) => (
					<div key={id} className={styles.step}>
						<SettingsField label={`Step ${index + 1}`}>
							<select
								value={step.type}
								onChange={(event) =>
									changeStep(index, { type: event.target.value === "pageview" ? "pageview" : "event", value: "" })
								}
							>
								<option value="pageview">Pageview</option>
								<option value="event">Custom event</option>
							</select>
						</SettingsField>
						<SettingsField label={step.type === "pageview" ? "Page path" : "Event name"}>
							<input
								value={step.value}
								onChange={(event) => changeStep(index, { ...step, value: event.target.value })}
								placeholder={step.type === "pageview" ? "/pricing" : "signup"}
								maxLength={step.type === "pageview" ? 2048 : 255}
								pattern={step.type === "pageview" ? "/.*" : undefined}
								required
							/>
						</SettingsField>
						<div className={styles.actions}>
							<IconButton
								icon={ArrowUpIcon}
								label={`Move step ${index + 1} up`}
								disabled={index === 0}
								onClick={() => moveStep(index, -1)}
							/>
							<IconButton
								icon={ArrowDownIcon}
								label={`Move step ${index + 1} down`}
								disabled={index === steps.length - 1}
								onClick={() => moveStep(index, 1)}
							/>
							<IconButton
								icon={Trash2Icon}
								label={`Remove step ${index + 1}`}
								disabled={steps.length === 2}
								onClick={() => setSteps(steps.filter((row) => row.id !== id))}
							/>
						</div>
					</div>
				))}
				<button
					type="button"
					className="button-secondary"
					disabled={steps.length >= 8}
					onClick={() => setSteps([...steps, { id: nextId.current++, step: { type: "event", value: "" } }])}
				>
					<PlusIcon size={16} /> Add step
				</button>
			</fieldset>
			{save.isError && <p role="alert">{save.error.message}</p>}
			<div className="action-row">
				<Dialog.Close className="button-secondary">Cancel</Dialog.Close>
				<button type="submit" className="button-primary" disabled={save.isPending}>
					Save funnel
				</button>
			</div>
		</form>
	);
};

const DeleteFunnel = ({ projectId, funnel }: { projectId: string; funnel: Funnel }) => {
	const [open, setOpen] = useState(false);
	const remove = useMutation({
		mutationFn: () => api[funnelPath].delete({ params: { project_id: projectId, funnel_id: funnel.id } }),
		onSuccess: () => {
			createToast("Funnel deleted", "success");
			setOpen(false);
			return invalidateFunnels(projectId);
		},
		onError: (error) => createToast(error.message, "error"),
	});
	return (
		<Dialog
			title={`Delete ${funnel.name}?`}
			description="This removes the funnel from the dashboard. Recorded events are kept."
			open={open}
			onOpenChange={setOpen}
			trigger={<IconButton icon={Trash2Icon} iconSize={18} label={`Delete ${funnel.name}`} />}
		>
			<div className="action-row">
				<Dialog.Close className="button-secondary">Cancel</Dialog.Close>
				<button type="button" className="button-danger" disabled={remove.isPending} onClick={() => remove.mutate()}>
					Delete funnel
				</button>
			</div>
		</Dialog>
	);
};
