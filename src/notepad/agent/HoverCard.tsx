/**
 * Hover card for agent tag pills (design doc 13.1). Listens for hovers on `.agent-tag` elements
 * inside the editor and renders a small status card with actions.
 */
import { useEffect, useRef, useState } from "react";
import { cn } from "../lib/utils";
import { agentApi, formatTime, STATUS_LABEL, TAG_INFO, type AgentTag } from "./api";
import { refreshAgentJobs, requestOpenQueue, useAgentStore } from "./store";
import { JobLinks, StatusPill } from "./parts";

interface Anchor {
	jobId: string | null;
	tag: AgentTag;
	rect: DOMRect;
}

export function AgentHoverCard({ onError }: { onError: (message: string) => void }) {
	const { jobs } = useAgentStore();
	const [anchor, setAnchor] = useState<Anchor | null>(null);
	const showTimer = useRef<number | null>(null);
	const hideTimer = useRef<number | null>(null);
	const cardRef = useRef<HTMLDivElement>(null);

	useEffect(() => {
		const clear = (ref: React.MutableRefObject<number | null>) => {
			if (ref.current !== null) window.clearTimeout(ref.current);
			ref.current = null;
		};
		const onOver = (event: MouseEvent) => {
			const target = event.target as HTMLElement | null;
			if (cardRef.current?.contains(target)) {
				clear(hideTimer);
				return;
			}
			const pill = target?.closest<HTMLElement>(".ProseMirror .agent-tag");
			if (!pill) {
				clear(showTimer);
				if (hideTimer.current === null) {
					hideTimer.current = window.setTimeout(() => {
						hideTimer.current = null;
						setAnchor(null);
					}, 200);
				}
				return;
			}
			clear(hideTimer);
			clear(showTimer);
			showTimer.current = window.setTimeout(() => {
				setAnchor({
					jobId: pill.dataset.jobId ?? null,
					tag: (pill.dataset.agentTag ?? "build") as AgentTag,
					rect: pill.getBoundingClientRect(),
				});
			}, 300);
		};
		const onScroll = () => setAnchor(null);
		document.addEventListener("mouseover", onOver);
		document.addEventListener("scroll", onScroll, true);
		return () => {
			document.removeEventListener("mouseover", onOver);
			document.removeEventListener("scroll", onScroll, true);
			clear(showTimer);
			clear(hideTimer);
		};
	}, []);

	if (!anchor) return null;
	const job = anchor.jobId ? jobs.find((j) => j.jobId === anchor.jobId) : undefined;
	const run = job?.lastRun ?? null;
	const left = Math.max(8, Math.min(anchor.rect.left, window.innerWidth - 328));
	const below = anchor.rect.bottom + 230 < window.innerHeight;
	const style = below
		? { left, top: anchor.rect.bottom + 6 }
		: { left, bottom: window.innerHeight - anchor.rect.top + 6 };

	const act = (fn: () => Promise<unknown>) => () =>
		void fn()
			.then(() => refreshAgentJobs())
			.catch((error) => onError(String(error)));

	return (
		<div
			ref={cardRef}
			style={style}
			className="fixed z-[70] w-80 rounded-xl border border-white/12 bg-neutral-950/90 p-3 text-[12px] text-white/75 shadow-2xl shadow-black/50 backdrop-blur-2xl"
		>
			<div className="flex items-center gap-2">
				<span className="font-semibold text-white/90">{TAG_INFO[anchor.tag].label}</span>
				<StatusPill status={job?.status ?? "pending"} />
				{job?.editedSinceLastRun ? (
					<span className="text-[11px] text-white/45">edited since last run</span>
				) : null}
			</div>
			{job ? (
				<div className="mt-1 truncate text-white/50">{job.headingPath.join(" / ")}</div>
			) : (
				<div className="mt-1 text-white/50">
					Saved tags are picked up by the next run. {TAG_INFO[anchor.tag].description}.
				</div>
			)}
			{run ? (
				<div className="mt-2 flex flex-col gap-1">
					<div className="text-white/45">
						{formatTime(run.finishedAt ?? run.startedAt)}
						{run.modelUsed ? ` · ${run.modelUsed}` : ""}
					</div>
					{run.summary ? <p className="text-white/80">{run.summary}</p> : null}
					{run.error ? <p className="text-red-300/90">{run.error}</p> : null}
					{run.blockers.length ? (
						<ul className="list-disc pl-4 text-orange-200/85">
							{run.blockers.slice(0, 3).map((b) => (
								<li key={b}>{b}</li>
							))}
						</ul>
					) : null}
				</div>
			) : job && job.status === "pending" ? (
				<div className="mt-2 text-white/45">
					{job.runNowRequested ? "Queued to run now." : "Will run in the next overnight batch."}
				</div>
			) : null}
			{job ? (
				<div className="mt-3 flex flex-wrap items-center gap-1.5">
					<JobLinks job={job} onError={onError} />
					<span className="flex-1" />
					{job.status === "running" ? (
						<CardButton onClick={act(() => agentApi.cancel(job.jobId))}>Cancel</CardButton>
					) : (
						<CardButton onClick={act(() => agentApi.rerun(job.jobId, true))}>
							{job.runCount ? "Re-run now" : "Run now"}
						</CardButton>
					)}
					<CardButton onClick={act(() => agentApi.skip(job.jobId, !job.skipped))}>
						{job.skipped ? "Unskip" : "Skip"}
					</CardButton>
					<CardButton onClick={() => requestOpenQueue(job.jobId)}>Queue</CardButton>
				</div>
			) : null}
			<div className="mt-2 text-[10px] text-white/30">
				{STATUS_LABEL[job?.status ?? "pending"]} · ⌘-click a tag to open the queue
			</div>
		</div>
	);
}

export function CardButton({
	className,
	...props
}: React.ButtonHTMLAttributes<HTMLButtonElement>) {
	return (
		<button
			type="button"
			className={cn(
				"rounded-md border border-white/12 bg-white/6 px-2 py-1 text-[11px] text-white/80 transition-colors hover:bg-white/12 hover:text-white disabled:opacity-40",
				className,
			)}
			{...props}
		/>
	);
}
