/**
 * "Overnight agents" settings section (design doc 13.4). Used by both the settings window and the
 * in-notepad settings panel.
 */
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { ArrowDownIcon, ArrowUpIcon, XIcon } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { agentApi, formatTime, type AgentConfig, type AgentStatus } from "./api";

const fieldClass =
	"rounded-md border border-white/15 bg-white/4 px-3 py-2 text-[12px] text-white outline-none focus:border-accent/60";
const buttonClass =
	"shrink-0 rounded-md border border-white/15 bg-white/6 px-3 py-2 text-[12px] text-white/80 transition-colors hover:bg-white/12 hover:text-white disabled:opacity-40";

function Toggle({
	label,
	checked,
	onChange,
}: {
	label: string;
	checked: boolean;
	onChange: (value: boolean) => void;
}) {
	return (
		<label className="flex cursor-pointer items-center gap-2 text-[12px] text-white/75">
			<input
				type="checkbox"
				checked={checked}
				onChange={(event) => onChange(event.target.checked)}
				className="h-3.5 w-3.5 accent-[var(--color-accent)]"
			/>
			{label}
		</label>
	);
}

function StatusLine({ ok, label }: { ok: boolean; label: string }) {
	return (
		<div className="flex items-center gap-2 text-[12px]">
			<span className={ok ? "text-green-300" : "text-orange-300"}>{ok ? "✓" : "!"}</span>
			<span className="min-w-0 truncate text-white/60">{label}</span>
		</div>
	);
}

export function AgentSettings({ onError }: { onError: (message: string | null) => void }) {
	const [config, setConfig] = useState<AgentConfig | null>(null);
	const [status, setStatus] = useState<AgentStatus | null>(null);
	const [models, setModels] = useState<string[]>([]);
	const [newModel, setNewModel] = useState("");
	const [saving, setSaving] = useState(false);

	const refreshStatus = useCallback(
		() =>
			agentApi
				.getStatus()
				.then(setStatus)
				.catch((e) => onError(String(e))),
		[onError],
	);

	useEffect(() => {
		void agentApi.getConfig().then(setConfig).catch((e) => onError(String(e)));
		void refreshStatus();
		void agentApi.listModels().then(setModels).catch(() => setModels([]));
	}, [onError, refreshStatus]);

	const save = (next: AgentConfig) => {
		setConfig(next);
		setSaving(true);
		void agentApi
			.setConfig(next)
			.then((saved) => {
				setConfig(saved);
				onError(null);
				return refreshStatus();
			})
			.catch((e) => onError(`Could not save agent settings: ${String(e)}`))
			.finally(() => setSaving(false));
	};

	if (!config) {
		return (
			<section className="flex flex-col gap-2">
				<span className="text-[13px] font-medium text-white/80">Overnight agents</span>
				<span className="text-[12px] text-white/40">Loading…</span>
			</section>
		);
	}

	const update = (patch: Partial<AgentConfig>) => save({ ...config, ...patch });
	const moveModel = (index: number, delta: number) => {
		const next = [...config.models];
		const target = index + delta;
		if (target < 0 || target >= next.length) return;
		[next[index], next[target]] = [next[target], next[index]];
		update({ models: next });
	};
	const addModel = () => {
		const model = newModel.trim();
		if (!model || config.models.includes(model)) return;
		update({ models: [...config.models, model] });
		setNewModel("");
	};

	return (
		<section className="flex flex-col gap-3">
			<div className="flex items-center gap-2">
				<span className="text-[13px] font-medium text-white/80">Overnight agents</span>
				{saving ? <span className="text-[11px] text-white/35">Saving…</span> : null}
			</div>
			<Toggle
				label="Run tagged ideas (@build, @research, @automate) every night"
				checked={config.enabled}
				onChange={(enabled) => update({ enabled })}
			/>
			<div className="flex flex-wrap items-center gap-3 text-[12px] text-white/60">
				<label className="flex items-center gap-2">
					Time
					<input
						type="time"
						value={config.scheduleTime}
						onChange={(event) =>
							event.target.value && update({ scheduleTime: event.target.value })
						}
						className={fieldClass}
					/>
				</label>
				<label className="flex items-center gap-2">
					Max jobs / night
					<input
						type="number"
						min={1}
						max={20}
						value={config.maxJobsPerNight}
						onChange={(event) =>
							update({ maxJobsPerNight: clamp(event.target.valueAsNumber, 1, 20) })
						}
						className={`${fieldClass} w-16`}
					/>
				</label>
				<label className="flex items-center gap-2">
					Max minutes / job
					<input
						type="number"
						min={10}
						max={480}
						step={10}
						value={config.maxMinutesPerJob}
						onChange={(event) =>
							update({ maxMinutesPerJob: clamp(event.target.valueAsNumber, 10, 480) })
						}
						className={`${fieldClass} w-20`}
					/>
				</label>
			</div>

			<div className="flex flex-col gap-1.5">
				<span className="text-[12px] text-white/60">Ideas folder (new repos go here)</span>
				<div className="flex items-center gap-2">
					<input
						value={config.ideasDirectory}
						onChange={(event) => setConfig({ ...config, ideasDirectory: event.target.value })}
						onBlur={() => update({ ideasDirectory: config.ideasDirectory })}
						spellCheck={false}
						className={`${fieldClass} min-w-0 flex-1`}
					/>
					<button
						type="button"
						className={buttonClass}
						onClick={() =>
							void openDialog({ directory: true }).then((dir) => {
								if (typeof dir === "string") update({ ideasDirectory: dir });
							})
						}
					>
						Choose…
					</button>
				</div>
			</div>

			<div className="flex flex-col gap-1.5">
				<span className="text-[12px] text-white/60">
					Models, in order. The next one takes over when a model hits a usage limit.
				</span>
				<ol className="flex flex-col gap-1">
					{config.models.map((model, index) => (
						<li
							key={model}
							className="flex items-center gap-2 rounded-md border border-white/10 bg-white/4 px-2 py-1 text-[12px] text-white/80"
						>
							<span className="w-4 text-white/35">{index + 1}</span>
							<span className="min-w-0 flex-1 truncate font-mono text-[11px]">{model}</span>
							<button type="button" aria-label="Move up" onClick={() => moveModel(index, -1)} className="text-white/40 hover:text-white">
								<ArrowUpIcon className="h-3.5 w-3.5" />
							</button>
							<button type="button" aria-label="Move down" onClick={() => moveModel(index, 1)} className="text-white/40 hover:text-white">
								<ArrowDownIcon className="h-3.5 w-3.5" />
							</button>
							<button
								type="button"
								aria-label="Remove"
								disabled={config.models.length <= 1}
								onClick={() => update({ models: config.models.filter((m) => m !== model) })}
								className="text-white/40 hover:text-white disabled:opacity-30"
							>
								<XIcon className="h-3.5 w-3.5" />
							</button>
						</li>
					))}
				</ol>
				<div className="flex items-center gap-2">
					<input
						list="jotit-agent-models"
						value={newModel}
						onChange={(event) => setNewModel(event.target.value)}
						onKeyDown={(event) => event.key === "Enter" && addModel()}
						placeholder="provider/model"
						spellCheck={false}
						className={`${fieldClass} min-w-0 flex-1 font-mono text-[11px]`}
					/>
					<datalist id="jotit-agent-models">
						{models.map((m) => (
							<option key={m} value={m} />
						))}
					</datalist>
					<button type="button" className={buttonClass} onClick={addModel}>
						Add
					</button>
				</div>
			</div>

			<div className="flex flex-col gap-1.5">
				<Toggle
					label="Push @build / @automate results to a private GitHub repo"
					checked={config.pushToGitHub}
					onChange={(pushToGitHub) => update({ pushToGitHub })}
				/>
				<Toggle
					label="Open a pull request for each run"
					checked={config.openPullRequest}
					onChange={(openPullRequest) => update({ openPullRequest })}
				/>
				<Toggle
					label="If a model gives up, let the next model try"
					checked={config.escalateOnGiveUp}
					onChange={(escalateOnGiveUp) => update({ escalateOnGiveUp })}
				/>
			</div>

			{status ? (
				<div className="flex flex-col gap-1 rounded-md border border-white/10 bg-white/3 px-3 py-2">
					<StatusLine
						ok={!!status.opencodePath}
						label={status.opencodePath ? `opencode: ${status.opencodePath}` : "opencode not found"}
					/>
					<StatusLine
						ok={status.ghAuthenticated}
						label={status.ghAuthenticated ? "GitHub CLI signed in" : "GitHub CLI not signed in (run gh auth login)"}
					/>
					<StatusLine
						ok={!config.enabled || status.launchAgentInstalled}
						label={
							config.enabled
								? status.launchAgentInstalled
									? `Scheduled nightly at ${config.scheduleTime}`
									: "Nightly schedule not installed"
								: "Nightly schedule off"
						}
					/>
					{status.isDevBuild ? (
						<StatusLine ok={false} label={`Dev build: schedule points at ${status.executablePath}`} />
					) : null}
					<div className="text-[12px] text-white/45">
						{status.running
							? "A run is in progress."
							: status.lastRun
								? `Last run ${formatTime(status.lastRun.finishedAt ?? status.lastRun.startedAt)} (${status.lastRun.trigger}), ${status.lastRun.jobsRun} job(s)`
								: "No runs yet."}
					</div>
					<div className="mt-1 flex gap-2">
						<button
							type="button"
							className={buttonClass}
							onClick={() =>
								void agentApi
									.runNow()
									.then(() => window.setTimeout(() => void refreshStatus(), 800))
									.catch((e) => onError(String(e)))
							}
						>
							Run now
						</button>
						<button
							type="button"
							className={buttonClass}
							onClick={() => void agentApi.open("agentDir").catch((e) => onError(String(e)))}
						>
							Open logs folder
						</button>
					</div>
				</div>
			) : null}
			<p className="text-[12px] text-white/35">
				Agents run unattended with tool access in their own folder. They cannot push, but they
				can read files your account can read. Review PRs before merging.
			</p>
		</section>
	);
}

function clamp(value: number, min: number, max: number) {
	if (Number.isNaN(value)) return min;
	return Math.min(max, Math.max(min, Math.round(value)));
}
