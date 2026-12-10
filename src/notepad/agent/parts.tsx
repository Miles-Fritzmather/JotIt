import { cn } from "../lib/utils";
import { agentApi, STATUS_LABEL, type JobStatus, type JobView, type OpenKind } from "./api";

const STATUS_CLASS: Record<JobStatus, string> = {
	pending: "bg-white/10 text-white/65",
	running: "bg-accent/25 text-white",
	done: "bg-green-400/15 text-green-300",
	blocked: "bg-orange-400/15 text-orange-300",
	gave_up: "bg-amber-400/15 text-amber-300",
	failed: "bg-red-400/15 text-red-300",
	orphaned: "bg-white/6 text-white/40",
	skipped: "bg-white/6 text-white/40",
};

export function StatusPill({ status }: { status: JobStatus }) {
	return (
		<span
			className={cn(
				"inline-flex items-center gap-1 rounded-full px-1.5 py-px text-[10px] font-semibold uppercase tracking-wide",
				STATUS_CLASS[status],
			)}
		>
			{status === "running" ? (
				<span className="h-1.5 w-1.5 animate-pulse rounded-full bg-accent" />
			) : null}
			{STATUS_LABEL[status]}
		</span>
	);
}

function LinkButton({
	label,
	kind,
	jobId,
	onError,
}: {
	label: string;
	kind: OpenKind;
	jobId: string;
	onError: (message: string) => void;
}) {
	return (
		<button
			type="button"
			className="text-[11px] text-white/60 underline decoration-white/25 underline-offset-2 transition-colors hover:text-white hover:decoration-accent"
			onClick={(event) => {
				event.stopPropagation();
				void agentApi.open(kind, jobId).catch((error) => onError(String(error)));
			}}
		>
			{label}
		</button>
	);
}

/** Links that exist for the job's latest run. */
export function JobLinks({
	job,
	onError,
}: {
	job: JobView;
	onError: (message: string) => void;
}) {
	const run = job.lastRun;
	const links: { label: string; kind: OpenKind }[] = [];
	if (run?.prUrl) links.push({ label: "PR", kind: "pr" });
	if (run?.repoUrl) links.push({ label: "Repo", kind: "repo" });
	if (job.workspace || run?.workspace) links.push({ label: "Folder", kind: "workspace" });
	if (run?.logPath) links.push({ label: "Log", kind: "log" });
	return (
		<>
			{links.map((link) => (
				<LinkButton key={link.kind} {...link} jobId={job.jobId} onError={onError} />
			))}
		</>
	);
}
