/**
 * Module-level store of agent jobs so both React components and ProseMirror plugins can read
 * the same data. Polls Rust while something needs fresh data (design doc 11, 13).
 */
import { useSyncExternalStore } from "react";
import { agentApi, type AgentStatus, type JobView } from "./api";

interface Snapshot {
	jobs: JobView[];
	status: AgentStatus | null;
	error: string | null;
}

let snapshot: Snapshot = { jobs: [], status: null, error: null };
const listeners = new Set<() => void>();
let inFlight: Promise<void> | null = null;
let pollTimer: number | null = null;
let soonTimer: number | null = null;
let fastPollers = 0;

function emit() {
	for (const listener of listeners) listener();
}

export function subscribeAgentStore(listener: () => void) {
	listeners.add(listener);
	return () => {
		listeners.delete(listener);
	};
}

export function getAgentSnapshot() {
	return snapshot;
}

export function refreshAgentJobs(): Promise<void> {
	if (inFlight) return inFlight;
	inFlight = Promise.all([agentApi.listJobs(), agentApi.getStatus()])
		.then(([jobs, status]) => {
			snapshot = { jobs, status, error: null };
		})
		.catch((error) => {
			snapshot = { ...snapshot, error: String(error) };
		})
		.finally(() => {
			inFlight = null;
			emit();
			schedulePoll();
		});
	return inFlight;
}

/** Debounced refresh, e.g. after the user typed a tag and the note autosaves. */
export function refreshAgentJobsSoon(delay = 1500) {
	if (soonTimer !== null) window.clearTimeout(soonTimer);
	soonTimer = window.setTimeout(() => {
		soonTimer = null;
		void refreshAgentJobs();
	}, delay);
}

function schedulePoll() {
	if (pollTimer !== null) window.clearTimeout(pollTimer);
	const busy =
		fastPollers > 0 ||
		snapshot.status?.running ||
		snapshot.jobs.some((job) => job.status === "running");
	pollTimer = window.setTimeout(
		() => {
			pollTimer = null;
			if (document.visibilityState === "visible") void refreshAgentJobs();
			else schedulePoll();
		},
		busy ? 5000 : 30000,
	);
}

/** Request 5 s polling while the caller is mounted (e.g. the Queue panel). */
export function useFastAgentPolling(active: boolean) {
	// Called in an effect by consumers.
	if (!active) return () => {};
	fastPollers += 1;
	void refreshAgentJobs();
	return () => {
		fastPollers -= 1;
	};
}

let started = false;
export function startAgentStore() {
	if (started) return;
	started = true;
	void refreshAgentJobs();
	window.addEventListener("focus", () => void refreshAgentJobs());
}

export function useAgentStore() {
	return useSyncExternalStore(subscribeAgentStore, getAgentSnapshot);
}

export function jobById(jobId: string | null | undefined) {
	if (!jobId) return undefined;
	return snapshot.jobs.find((job) => job.jobId === jobId);
}

/** Cross-component request to open the queue panel (optionally focused on a job). */
export const OPEN_QUEUE_EVENT = "jotit:open-agent-queue";
export function requestOpenQueue(jobId?: string) {
	window.dispatchEvent(new CustomEvent(OPEN_QUEUE_EVENT, { detail: { jobId } }));
}
