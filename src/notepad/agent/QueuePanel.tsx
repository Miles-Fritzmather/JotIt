/**
 * Queue panel listing every agent-tagged section with status and actions (design doc 13.3).
 */
import { Crepe } from "@milkdown/crepe";
import { BotIcon, PlayIcon, XIcon } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { getEditorView } from "../markdown/editorBridge";
import { createNote, saveNote } from "../notes";
import { cn } from "../lib/utils";
import {
	agentApi,
	formatTime,
	TAG_INFO,
	type AutomationPreview,
	type JobStatus,
	type JobView,
} from "./api";
import { CardButton } from "./HoverCard";
import { scrollToHeading } from "./navigation";
import { JobLinks, StatusPill } from "./parts";
import { refreshAgentJobs, useAgentStore, useFastAgentPolling } from "./store";

interface QueuePanelProps {
	focusJobId?: string;
	activeNoteId?: string;
	onClose: () => void;
	loadNote: (id: string) => Promise<void> | void;
	onError: (message: string) => void;
}

const GROUPS: { title: string; statuses: JobStatus[]; hiddenByDefault?: boolean }[] = [
	{ title: "Running", statuses: ["running"] },
	{ title: "Pending", statuses: ["pending"] },
	{ title: "Needs attention", statuses: ["blocked", "failed", "gave_up"] },
	{ title: "Done", statuses: ["done"] },
	{ title: "Skipped & removed", statuses: ["skipped", "orphaned"], hiddenByDefault: true },
];

export function QueuePanel({
	focusJobId,
	activeNoteId,
	onClose,
	loadNote,
	onError,
}: QueuePanelProps) {
	const { jobs, status, error } = useAgentStore();
	const [showHidden, setShowHidden] = useState(false);
	const [report, setReport] = useState<{ title: string; markdown: string } | null>(null);
	const [activation, setActivation] = useState<{
		job: JobView;
		preview: AutomationPreview;
		output?: string;
	} | null>(null);
	const focusRef = useRef<HTMLDivElement>(null);

	useEffect(() => useFastAgentPolling(true), []);
	useEffect(() => {
		focusRef.current?.scrollIntoView({ block: "center" });
	}, [focusJobId, jobs.length]);

	useEffect(() => {
		const onKey = (event: KeyboardEvent) => {
			if (event.key !== "Escape") return;
			event.preventDefault();
			event.stopPropagation();
			if (activation) setActivation(null);
			else if (report) setReport(null);
			else onClose();
		};
		window.addEventListener("keydown", onKey, { capture: true });
		return () => window.removeEventListener("keydown", onKey, { capture: true });
	}, [activation, report, onClose]);

	const grouped = useMemo(() => {
		const sorted = [...jobs].sort((a, b) => a.firstSeenAt - b.firstSeenAt);
		return GROUPS.map((group) => ({
			...group,
			jobs: sorted.filter((job) => group.statuses.includes(job.status)),
		}));
	}, [jobs]);

	const act = (fn: () => Promise<unknown>) =>
		void fn()
			.then(() => refreshAgentJobs())
			.catch((e) => onError(String(e)));

	const openNote = async (job: JobView) => {
		const stale = job.noteId === activeNoteId ? undefined : getEditorView() ?? undefined;
		await loadNote(job.noteId);
		// Headings whose path equals the root (note title) path are numbered from 1 (parse.rs).
		const isRootPath =
			job.headingPath.length === 1 && job.headingPath[0] === job.noteTitle;
		const nth = Math.max(0, (job.occurrence ?? 0) - (isRootPath ? 1 : 0));
		scrollToHeading(job.headingPath, nth, stale);
		onClose();
	};

	const openReport = (job: JobView) =>
		void agentApi
			.readReport(job.jobId)
			.then((markdown) =>
				setReport({ title: job.headingPath[job.headingPath.length - 1], markdown }),
			)
			.catch((e) => onError(String(e)));

	const startActivation = (job: JobView) =>
		void agentApi
			.automationPreview(job.jobId)
			.then((preview) => setActivation({ job, preview }))
			.catch((e) => onError(String(e)));

	const lastRun = status?.lastRun;

	return (
		<div className="absolute inset-x-4 top-14 bottom-4 z-40 flex flex-col overflow-hidden rounded-lg border border-white/15 bg-neutral-950/70 backdrop-blur-2xl">
			<div className="flex h-11 shrink-0 items-center gap-2 border-b border-white/10 px-4">
				<BotIcon className="h-4 w-4 text-accent" />
				<span className="text-[13px] font-semibold text-white/90">Agent queue</span>
				<span className="truncate text-[11px] text-white/40">
					{status?.running
						? "Running now"
						: lastRun
							? `Last run ${formatTime(lastRun.finishedAt ?? lastRun.startedAt)} · ${lastRun.jobsRun} job(s)`
							: "No runs yet"}
				</span>
				<span className="flex-1" />
				<CardButton
					onClick={() => act(() => agentApi.runNow())}
					title="Run every pending job now"
					className="inline-flex items-center gap-1"
				>
					<PlayIcon className="h-3 w-3" />
					{status?.running ? "Queue pending" : "Run now"}
				</CardButton>
				<button
					type="button"
					onClick={onClose}
					aria-label="Close queue"
					className="flex h-7 w-7 items-center justify-center rounded-md text-white/45 hover:bg-white/10 hover:text-white/90"
				>
					<XIcon className="h-4 w-4" />
				</button>
			</div>
			{error ? (
				<div className="border-b border-red-400/20 bg-red-400/10 px-4 py-2 text-[12px] text-red-200">
					{error}
				</div>
			) : null}
			<div className="min-h-0 flex-1 overflow-y-auto px-2 py-2">
				{jobs.length === 0 ? (
					<div className="px-3 py-8 text-center text-[13px] text-white/45">
						No tagged ideas yet. Type <span className="text-white/75">@build</span>,{" "}
						<span className="text-white/75">@research</span> or{" "}
						<span className="text-white/75">@automate</span> in a heading section.
					</div>
				) : null}
				{grouped.map((group) =>
					group.jobs.length === 0 || (group.hiddenByDefault && !showHidden) ? null : (
						<section key={group.title} className="mb-3">
							<h3 className="px-2 pb-1 text-[11px] font-semibold uppercase tracking-wide text-white/40">
								{group.title} · {group.jobs.length}
							</h3>
							{group.jobs.map((job) => (
								<JobRow
									key={job.jobId}
									job={job}
									focused={job.jobId === focusJobId}
									rowRef={job.jobId === focusJobId ? focusRef : undefined}
									queuedBehindRun={!!status?.running && status.currentJobId !== job.jobId}
									onOpenNote={() => void openNote(job)}
									onAct={act}
									onOpenReport={() => openReport(job)}
									onActivate={() => startActivation(job)}
									onError={onError}
								/>
							))}
						</section>
					),
				)}
				{grouped.some((g) => g.hiddenByDefault && g.jobs.length) ? (
					<button
						type="button"
						className="px-2 text-[11px] text-white/40 underline underline-offset-2 hover:text-white/70"
						onClick={() => setShowHidden((v) => !v)}
					>
						{showHidden ? "Hide skipped & removed" : "Show skipped & removed"}
					</button>
				) : null}
			</div>

			{report ? (
				<Modal title={report.title} onClose={() => setReport(null)}>
					<ReportViewer markdown={report.markdown} />
					<div className="flex justify-end gap-2 border-t border-white/10 px-4 py-2">
						<CardButton
							onClick={() =>
								void (async () => {
									const note = await createNote();
									await saveNote(note.id, report.markdown);
									setReport(null);
									onClose();
									await loadNote(note.id);
								})().catch((e) => onError(String(e)))
							}
						>
							Save as note
						</CardButton>
					</div>
				</Modal>
			) : null}

			{activation ? (
				<Modal title="Activate automation?" onClose={() => setActivation(null)}>
					<div className="min-h-0 flex-1 overflow-y-auto px-4 py-3 text-[12px] text-white/75">
						<p className="mb-2 text-white/55">
							This runs <code>install.sh</code> in {activation.preview.workspace} with your
							normal permissions. Review it first.
						</p>
						<h4 className="mt-2 font-semibold text-white/80">README.md</h4>
						<pre className="mt-1 max-h-48 overflow-auto whitespace-pre-wrap rounded-md bg-white/5 p-2 text-[11px]">
							{activation.preview.readme ?? "(missing)"}
						</pre>
						<h4 className="mt-3 font-semibold text-white/80">install.sh</h4>
						<pre className="mt-1 max-h-64 overflow-auto whitespace-pre-wrap rounded-md bg-white/5 p-2 text-[11px]">
							{activation.preview.installScript ?? "(missing)"}
						</pre>
						{activation.output !== undefined ? (
							<>
								<h4 className="mt-3 font-semibold text-white/80">Output</h4>
								<pre className="mt-1 max-h-40 overflow-auto whitespace-pre-wrap rounded-md bg-white/5 p-2 text-[11px]">
									{activation.output || "(no output)"}
								</pre>
							</>
						) : null}
					</div>
					<div className="flex justify-end gap-2 border-t border-white/10 px-4 py-2">
						<CardButton onClick={() => setActivation(null)}>Close</CardButton>
						<CardButton
							disabled={!activation.preview.installScript || activation.output !== undefined}
							className="border-accent/50 bg-accent/25"
							onClick={() =>
								void agentApi
									.activateAutomation(activation.job.jobId)
									.then((output) => setActivation({ ...activation, output }))
									.catch((e) => setActivation({ ...activation, output: String(e) }))
							}
						>
							Run install.sh
						</CardButton>
					</div>
				</Modal>
			) : null}
		</div>
	);
}

function JobRow({
	job,
	focused,
	rowRef,
	queuedBehindRun,
	onOpenNote,
	onAct,
	onOpenReport,
	onActivate,
	onError,
}: {
	job: JobView;
	focused: boolean;
	rowRef?: React.Ref<HTMLDivElement>;
	queuedBehindRun: boolean;
	onOpenNote: () => void;
	onAct: (fn: () => Promise<unknown>) => void;
	onOpenReport: () => void;
	onActivate: () => void;
	onError: (message: string) => void;
}) {
	const run = job.lastRun;
	const heading = job.headingPath[job.headingPath.length - 1];
	return (
		<div
			ref={rowRef}
			className={cn(
				"group rounded-md px-2 py-2 transition-colors hover:bg-white/5",
				focused && "bg-accent/12 ring-1 ring-accent/40",
			)}
		>
			<div className="flex items-center gap-2">
				<span className={`agent-tag agent-tag--${job.tag} agent-tag--${job.status}`}>
					{TAG_INFO[job.tag].label}
				</span>
				<button
					type="button"
					onClick={onOpenNote}
					disabled={!job.inNote}
					className="min-w-0 flex-1 truncate text-left text-[13px] text-white/85 hover:text-white disabled:cursor-default disabled:text-white/45"
					title={job.inNote ? "Open note at this section" : "No longer in any note"}
				>
					{heading}
					<span className="ml-2 text-[11px] text-white/35">
						{job.noteTitle ?? job.headingPath.slice(0, -1).join(" / ")}
					</span>
				</button>
				{job.editedSinceLastRun ? (
					<span className="h-1.5 w-1.5 rounded-full bg-accent" title="Edited since last run" />
				) : null}
				<StatusPill status={job.status} />
			</div>
			<div className="mt-1 flex flex-wrap items-center gap-x-3 gap-y-1 pl-1 text-[11px] text-white/45">
				<span>
					{run
						? `${formatTime(run.finishedAt ?? run.startedAt)}${run.modelUsed ? ` · ${run.modelUsed}` : ""}`
						: job.runNowRequested
							? queuedBehindRun
								? "Queued behind current run"
								: "Starting…"
							: "Not run yet"}
				</span>
				<JobLinks job={job} onError={onError} />
			</div>
			{run?.summary || run?.error ? (
				<p className={cn("mt-1 pl-1 text-[12px]", run.error ? "text-red-300/85" : "text-white/65")}>
					{run.error ?? run.summary}
				</p>
			) : null}
			<div className="mt-1.5 flex flex-wrap gap-1.5 pl-1 opacity-70 transition-opacity group-hover:opacity-100">
				{job.status === "running" ? (
					<CardButton onClick={() => onAct(() => agentApi.cancel(job.jobId))}>Cancel</CardButton>
				) : job.inNote ? (
					<>
						<CardButton onClick={() => onAct(() => agentApi.rerun(job.jobId, true))}>
							{job.runCount ? "Re-run now" : "Run now"}
						</CardButton>
						{job.runCount && !job.rerunRequested ? (
							<CardButton onClick={() => onAct(() => agentApi.rerun(job.jobId, false))}>
								Re-run tonight
							</CardButton>
						) : null}
						<CardButton onClick={() => onAct(() => agentApi.skip(job.jobId, !job.skipped))}>
							{job.skipped ? "Unskip" : "Skip"}
						</CardButton>
					</>
				) : null}
				{job.tag === "research" && run?.reportPath ? (
					<CardButton onClick={onOpenReport}>Open report</CardButton>
				) : null}
				{job.tag === "automate" && job.workspace && run && job.status !== "running" ? (
					<CardButton onClick={onActivate}>Activate…</CardButton>
				) : null}
			</div>
		</div>
	);
}

function Modal({
	title,
	onClose,
	children,
}: {
	title: string;
	onClose: () => void;
	children: React.ReactNode;
}) {
	return (
		<div className="absolute inset-0 z-50 flex flex-col bg-neutral-950/92 backdrop-blur-2xl">
			<div className="flex h-11 shrink-0 items-center border-b border-white/10 px-4">
				<span className="truncate text-[13px] font-semibold text-white/90">{title}</span>
				<span className="flex-1" />
				<button
					type="button"
					onClick={onClose}
					aria-label="Close"
					className="flex h-7 w-7 items-center justify-center rounded-md text-white/45 hover:bg-white/10 hover:text-white/90"
				>
					<XIcon className="h-4 w-4" />
				</button>
			</div>
			{children}
		</div>
	);
}

/** Read-only Crepe render so reports use the same markdown styling as notes. */
function ReportViewer({ markdown }: { markdown: string }) {
	const rootRef = useRef<HTMLDivElement>(null);
	useEffect(() => {
		const root = rootRef.current;
		if (!root) return;
		const crepe = new Crepe({
			root,
			defaultValue: markdown,
			features: {
				[Crepe.Feature.BlockEdit]: false,
				[Crepe.Feature.Toolbar]: false,
				[Crepe.Feature.Placeholder]: false,
			},
		});
		let cancelled = false;
		void crepe.create().then(() => {
			if (cancelled) void crepe.destroy();
			else crepe.setReadonly(true);
		});
		return () => {
			cancelled = true;
			void crepe.destroy();
		};
	}, [markdown]);
	return <div ref={rootRef} className="report-viewer min-h-0 flex-1 overflow-y-auto" />;
}
