import type { EditorView } from "@milkdown/kit/prose/view";
import { TextSelection } from "@milkdown/kit/prose/state";
import { getEditorView } from "../markdown/editorBridge";
import { cleanHeadingText } from "../markdown/agentTags";

/**
 * Scroll the editor to the `nth` heading whose text equals the last segment of `path`.
 * Pass the editor view that was mounted before switching notes as `staleView`: the helper waits
 * (up to ~2 s) for a different view to mount before searching.
 */
export function scrollToHeading(path: string[], nth: number, staleView?: EditorView) {
	const target = path[path.length - 1];
	const deadline = performance.now() + 2000;
	const attempt = () => {
		const view = getEditorView();
		if (view && !view.isDestroyed && view !== staleView) {
			const matches: number[] = [];
			view.state.doc.forEach((node, offset) => {
				if (node.type.name === "heading" && cleanHeadingText(node.textContent) === target) {
					matches.push(offset);
				}
			});
			const pos = matches[Math.min(nth, matches.length - 1)];
			if (pos !== undefined) {
				view.dispatch(
					view.state.tr
						.setSelection(TextSelection.near(view.state.doc.resolve(pos + 1)))
						.scrollIntoView(),
				);
				view.focus();
				const dom = view.nodeDOM(pos);
				if (dom instanceof HTMLElement) dom.scrollIntoView({ block: "start" });
				return;
			}
		}
		if (performance.now() < deadline) window.requestAnimationFrame(attempt);
	};
	window.requestAnimationFrame(attempt);
}
