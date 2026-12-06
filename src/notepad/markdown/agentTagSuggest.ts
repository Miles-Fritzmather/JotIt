/**
 * `@` autocomplete for agent tags (design doc 13.2). Plain-DOM popup positioned at the caret.
 * Returns false from key handlers when inactive so other keymaps (slash menu etc.) still work.
 */
import { Plugin, PluginKey, type EditorState } from "@milkdown/kit/prose/state";
import type { EditorView } from "@milkdown/kit/prose/view";
import { TAG_INFO, type AgentTag } from "../agent/api";

const TAGS = Object.keys(TAG_INFO) as AgentTag[];

interface SuggestState {
	active: boolean;
	from: number;
	to: number;
	query: string;
	index: number;
	/** Position of a dismissed `@` so Escape keeps the popup closed while typing on. */
	dismissedAt: number | null;
}

const INACTIVE: SuggestState = {
	active: false,
	from: 0,
	to: 0,
	query: "",
	index: 0,
	dismissedAt: null,
};

export const agentTagSuggestKey = new PluginKey<SuggestState>("agentTagSuggest");

function matchesFor(query: string) {
	const q = query.toLowerCase();
	return TAGS.filter((tag) => tag.startsWith(q));
}

function detect(state: EditorState, previous: SuggestState): SuggestState {
	const { selection } = state;
	if (!selection.empty) return { ...INACTIVE, dismissedAt: previous.dismissedAt };
	const $from = selection.$from;
	const parent = $from.parent;
	if (!parent.isTextblock || parent.type.spec.code) return INACTIVE;
	if ($from.marks().some((m) => m.type.name === "inlineCode")) return INACTIVE;
	const textBefore = parent.textBetween(
		Math.max(0, $from.parentOffset - 20),
		$from.parentOffset,
		undefined,
		"￼",
	);
	const match = /(^|[\s(])@([a-zA-Z]*)$/.exec(textBefore);
	if (!match) return INACTIVE;
	const query = match[2];
	const from = $from.pos - query.length - 1;
	if (previous.dismissedAt === from) return { ...INACTIVE, dismissedAt: from };
	if (matchesFor(query).length === 0) return INACTIVE;
	const index =
		previous.active && previous.from === from
			? Math.min(previous.index, matchesFor(query).length - 1)
			: 0;
	return { active: true, from, to: $from.pos, query, index, dismissedAt: null };
}

function insertTag(view: EditorView, s: SuggestState, tag: AgentTag) {
	const tr = view.state.tr.insertText(`@${tag} `, s.from, s.to);
	view.dispatch(tr.scrollIntoView());
	view.focus();
}

class SuggestView {
	private el: HTMLDivElement;

	constructor(private view: EditorView) {
		this.el = document.createElement("div");
		this.el.className = "agent-tag-suggest";
		this.el.setAttribute("role", "listbox");
		this.el.style.display = "none";
		// Inside the notepad root so its scoped styles apply.
		(document.getElementById("floating-note-editor") ?? document.body).appendChild(
			this.el,
		);
		this.el.addEventListener("mousedown", (event) => {
			event.preventDefault();
			const item = (event.target as HTMLElement).closest<HTMLElement>("[data-tag]");
			const s = agentTagSuggestKey.getState(this.view.state);
			if (item && s?.active) insertTag(this.view, s, item.dataset.tag as AgentTag);
		});
		this.update(view);
	}

	update(view: EditorView) {
		this.view = view;
		const s = agentTagSuggestKey.getState(view.state);
		if (!s?.active) {
			this.el.style.display = "none";
			return;
		}
		const items = matchesFor(s.query);
		this.el.innerHTML = "";
		items.forEach((tag, i) => {
			const row = document.createElement("div");
			row.className = `agent-tag-suggest__item${i === s.index ? " is-active" : ""}`;
			row.dataset.tag = tag;
			row.setAttribute("role", "option");
			const pill = document.createElement("span");
			pill.className = `agent-tag agent-tag--${tag} agent-tag--pending`;
			pill.textContent = TAG_INFO[tag].label;
			const desc = document.createElement("span");
			desc.className = "agent-tag-suggest__desc";
			desc.textContent = TAG_INFO[tag].description;
			row.append(pill, desc);
			this.el.appendChild(row);
		});
		const coords = view.coordsAtPos(s.from);
		const host = this.el.parentElement!.getBoundingClientRect();
		this.el.style.display = "block";
		const top = coords.bottom - host.top + 6;
		const maxLeft = host.width - 280;
		this.el.style.left = `${Math.max(8, Math.min(coords.left - host.left, maxLeft))}px`;
		this.el.style.top = `${top}px`;
	}

	destroy() {
		this.el.remove();
	}
}

export function createAgentTagSuggestPlugin() {
	return new Plugin<SuggestState>({
		key: agentTagSuggestKey,
		state: {
			init: () => INACTIVE,
			apply(tr, value, _old, state) {
				const meta = tr.getMeta(agentTagSuggestKey) as Partial<SuggestState> | undefined;
				if (meta) return { ...value, ...meta };
				if (!tr.docChanged && !tr.selectionSet) return value;
				return detect(state, value);
			},
		},
		props: {
			handleKeyDown(view, event) {
				const s = agentTagSuggestKey.getState(view.state);
				if (!s?.active) return false;
				const items = matchesFor(s.query);
				const move = (delta: number) => {
					const index = (s.index + delta + items.length) % items.length;
					view.dispatch(view.state.tr.setMeta(agentTagSuggestKey, { index }));
				};
				switch (event.key) {
					case "ArrowDown":
						move(1);
						return true;
					case "ArrowUp":
						move(-1);
						return true;
					case "Enter":
					case "Tab":
						insertTag(view, s, items[s.index]);
						return true;
					case "Escape":
						view.dispatch(
							view.state.tr.setMeta(agentTagSuggestKey, {
								...INACTIVE,
								dismissedAt: s.from,
							}),
						);
						event.stopPropagation();
						return true;
					default:
						return false;
				}
			},
			handleDOMEvents: {
				blur(view) {
					const s = agentTagSuggestKey.getState(view.state);
					if (s?.active) {
						view.dispatch(
							view.state.tr.setMeta(agentTagSuggestKey, {
								...INACTIVE,
								dismissedAt: s.from,
							}),
						);
					}
					return false;
				},
			},
		},
		view: (view) => new SuggestView(view),
	});
}
