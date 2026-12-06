import { invoke } from "@tauri-apps/api/core";

export type AgentTag = "build" | "research" | "automate";

export type JobStatus =
	| "pending"
	| "running"
	| "done"
	| "blocked"
	| "gave_up"
	| "failed"
	| "orphaned"
	| "skipped";

export interface ModelAttempt {
	model: string;
	outcome: string;
}

export interface RunRecord {
	runId: string;
	startedAt: number;
	finishedAt: number | null;
	contentHash: string;
	modelsTried: ModelAttempt[];
	modelUsed: string | null;
	sessionId: string | null;
	status: JobStatus | null;
	summary: string | null;
	blockers: string[];
	nextSteps: string[];
	workspace: string | null;
	repoUrl: string | null;
	branch: string | null;
	prUrl: string | null;
	reportPath: string | null;
	logPath: string | null;
	error: string | null;
}

export interface JobView {
	jobId: string;
	tag: AgentTag;
	noteId: string;
	noteTitle: string | null;
	headingPath: string[];
	headingLine: number | null;
	occurrence: number | null;
	status: JobStatus;
	inNote: boolean;
	editedSinceLastRun: boolean;
	rerunRequested: boolean;
	runNowRequested: boolean;
	skipped: boolean;
	cancelRequested: boolean;
	firstSeenAt: number;
	workspace: string | null;
	runCount: number;
	lastRun: RunRecord | null;
}

export interface LastRun {
	startedAt: number;
	finishedAt: number | null;
	trigger: string;
	jobsRun: number;
	currentJobId: string | null;
	error: string | null;
}

export interface AgentStatus {
	running: boolean;
	currentJobId: string | null;
	lastRun: LastRun | null;
	launchAgentInstalled: boolean;
	installedExecutable: string | null;
	executablePath: string;
	isDevBuild: boolean;
	opencodePath: string | null;
	ghAuthenticated: boolean;
	agentDirectory: string;
}

export interface AgentConfig {
	enabled: boolean;
	scheduleTime: string;
	models: string[];
	maxJobsPerNight: number;
	maxMinutesPerJob: number;
	ideasDirectory: string;
	pushToGitHub: boolean;
	openPullRequest: boolean;
	escalateOnGiveUp: boolean;
	opencodePath: string | null;
	executablePath: string | null;
}

export interface AutomationPreview {
	workspace: string;
	readme: string | null;
	installScript: string | null;
}

export type OpenKind = "workspace" | "log" | "report" | "pr" | "repo" | "agentDir";

export const agentApi = {
	getConfig: () => invoke<AgentConfig>("agent_get_config"),
	setConfig: (config: AgentConfig) =>
		invoke<AgentConfig>("agent_set_config", { config }),
	listJobs: () => invoke<JobView[]>("agent_list_jobs"),
	getStatus: () => invoke<AgentStatus>("agent_get_status"),
	runNow: (jobId?: string) =>
		invoke<void>("agent_run_now", { jobId: jobId ?? null }),
	rerun: (jobId: string, runNow: boolean) =>
		invoke<void>("agent_rerun", { jobId, runNow }),
	skip: (jobId: string, skipped: boolean) =>
		invoke<void>("agent_skip", { jobId, skipped }),
	cancel: (jobId: string) => invoke<void>("agent_cancel", { jobId }),
	readReport: (jobId: string, runId?: string) =>
		invoke<string>("agent_read_report", { jobId, runId: runId ?? null }),
	automationPreview: (jobId: string) =>
		invoke<AutomationPreview>("agent_automation_preview", { jobId }),
	activateAutomation: (jobId: string) =>
		invoke<string>("agent_activate_automation", { jobId }),
	listModels: () => invoke<string[]>("agent_list_models"),
	open: (kind: OpenKind, jobId?: string) =>
		invoke<void>("agent_open_path", { jobId: jobId ?? null, kind }),
};

export const TAG_INFO: Record<AgentTag, { label: string; description: string }> =
	{
		build: { label: "@build", description: "Build this idea overnight" },
		research: {
			label: "@research",
			description: "Research and write a report",
		},
		automate: {
			label: "@automate",
			description: "Create an automation script",
		},
	};

export const STATUS_LABEL: Record<JobStatus, string> = {
	pending: "Pending",
	running: "Running",
	done: "Done",
	blocked: "Blocked",
	gave_up: "Gave up",
	failed: "Failed",
	orphaned: "Removed",
	skipped: "Skipped",
};

export function formatTime(secs: number | null | undefined) {
	if (!secs) return "—";
	const date = new Date(secs * 1000);
	const today = new Date();
	const sameDay = date.toDateString() === today.toDateString();
	return sameDay
		? date.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" })
		: date.toLocaleString([], {
				month: "short",
				day: "numeric",
				hour: "numeric",
				minute: "2-digit",
			});
}
