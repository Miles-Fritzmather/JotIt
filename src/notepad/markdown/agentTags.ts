/**
 * Decorates `@build` / `@research` / `@automate` in the editor as status pills (design doc 13.1).
 * Decoration only: the markdown on disk keeps the plain tag text.
 */
import type { Node as ProseNode } from "@milkdown/kit/prose/model";
import { Plugin, PluginKey } from "@milkdown/kit/prose/state";
import { Decoration, DecorationSet } from "@milkdown/kit/prose/view";
import type { JobView } from "../agent/api";
import {
	getAgentSnapshot,
	refreshAgentJobsSoon,
	requestOpenQueue,
	subscribeAgentStore,
} from "../agent/store";

const TAG_RE = /@(build|research|automate)(?:\([^)\n]*\))?/gi;
const REFRESH_META = "agentTagsRefresh";
export const agentTagsKey = new PluginKey<DecorationSet>("agentTags");

function isWordChar(ch: string | undefined) {
	return !!ch && /[\p{L}\p{N}_\\/.\-@]/u.test(ch);
}

/** Tag matches in a text string, with the same boundary rules as the Rust parser. */
export function findTagMatches(text: string) {
	const out: { start: number; end: number; tag: string }[] = [];
	TAG_RE.lastIndex = 0;
	let m: RegExpExecArray | null;
	while ((m = TAG_RE.exec(text))) {
		const start = m.index;
		const end = start + m[0].length;
		if (isWordChar(text[start - 1])) continue;
		const next = text[end];
		if (next && /[\p{L}\p{N}_\-@/]/u.test(next)) continue;
		out.push({ start, end, tag: m[1].toLowerCase() });
	}
	return out;
}

export function cleanHeadingText(text: string) {
	return text
		.replace(TAG_RE, "")
		.replace(/#+\s*$/, "")
		.split(/\s+/)
		.filter(Boolean)
		.join(" ");
}

interface Section {
	path: string[];
	occurrence: number;
}

/**
 * Walk top-level blocks and compute, for every block index, the heading section it belongs to.
 * Mirrors parse.rs (heading paths + occurrence numbering).
 */
function sectionsForDoc(doc: ProseNode, rootTitle: string) {
	const stack: { level: number; text: string }[] = [];
	const seen = new Map<string, number>([[rootTitle, 1]]);
	let current: Section = { path: [rootTitle], occurrence: 0 };
	const byBlock: Section[] = [];
	doc.forEach((node) => {
		if (node.type.name === "heading") {
			const level = Number(node.attrs.level) || 1;
			while (stack.length && stack[stack.length - 1].level >= level) stack.pop();
			stack.push({ level, text: cleanHeadingText(node.textContent) });
			const path = stack.map((s) => s.text);
			const key = path.join(" / ");
			const occurrence = seen.get(key) ?? 0;
			seen.set(key, occurrence + 1);
			current = { path, occurrence };
		}
		byBlock.push(current);
	});
	return byBlock;
}

function jobKey(tag: string, path: string[], occurrence: number) {
	return `${tag}|${path.join(" / ")}|${occurrence}`;
}

/** Fallback for the root section title; Rust's title_from_markdown is authoritative. */
function firstH1Title(doc: ProseNode) {
	let title = "";
	doc.forEach((node) => {
		if (!title && node.type.name === "heading" && node.attrs.level === 1) {
			title = node.textContent.split(/\s+/).filter(Boolean).join(" ");
		}
	});
	return title || "Untitled";
}

function buildDecorations(doc: ProseNode, noteId: string) {
	const jobs = getAgentSnapshot().jobs.filter(
		(job) => job.noteId === noteId && job.inNote,
	);
	const rootTitle =
		jobs.find((job) => job.noteTitle)?.noteTitle ?? firstH1Title(doc);

	const jobByKey = new Map<string, JobView>();
	for (const job of jobs) {
		jobByKey.set(jobKey(job.tag, job.headingPath, job.occurrence ?? 0), job);
	}

	const sections = sectionsForDoc(doc, rootTitle);
	const decorations: Decoration[] = [];
	let blockIndex = -1;
	doc.forEach((block, blockOffset) => {
		blockIndex += 1;
		if (block.type.name === "code_block") return;
		const section = sections[blockIndex];
		block.descendants((node, pos) => {
			if (node.type.name === "code_block") return false;
			if (!node.isText || !node.text) return true;
			if (node.marks.some((m) => m.type.name === "inlineCode" || m.type.name === "link"))
				return false;
			for (const match of findTagMatches(node.text)) {
				const from = blockOffset + 1 + pos + match.start;
				const to = blockOffset + 1 + pos + match.end;
				const job = jobByKey.get(
					jobKey(match.tag, section.path, section.occurrence),
				);
				const status = job?.status ?? "pending";
				const attrs: Record<string, string> = {
					class: `agent-tag agent-tag--${match.tag} agent-tag--${status}`,
					"data-agent-tag": match.tag,
					"data-status": status,
				};
				if (job) attrs["data-job-id"] = job.jobId;
				decorations.push(Decoration.inline(from, to, attrs));
			}
			return false;
		});
	});
	return DecorationSet.create(doc, decorations);
}

export function createAgentTagsPlugin(noteId: string) {
	return new Plugin<DecorationSet>({
		key: agentTagsKey,
		state: {
			init: (_, state) => buildDecorations(state.doc, noteId),
			apply(tr, value, _old, state) {
				if (tr.getMeta(REFRESH_META)) return buildDecorations(state.doc, noteId);
				if (!tr.docChanged) return value;
				// Typing a new tag: rebuild now (shows a pending pill) and fetch ids shortly.
				const next = buildDecorations(state.doc, noteId);
				if (next.find().length !== value.find().length) refreshAgentJobsSoon(2500);
				return next;
			},
		},
		props: {
			decorations(state) {
				return agentTagsKey.getState(state);
			},
			handleClick(_view, _pos, event) {
				if (!event.metaKey) return false;
				const target = event.target as HTMLElement | null;
				const pill = target?.closest<HTMLElement>(".agent-tag");
				if (!pill) return false;
				requestOpenQueue(pill.dataset.jobId);
				return true;
			},
		},
		view(view) {
			const unsubscribe = subscribeAgentStore(() => {
				if (view.isDestroyed) return;
				view.dispatch(view.state.tr.setMeta(REFRESH_META, true));
			});
			return { destroy: unsubscribe };
		},
	});
}
