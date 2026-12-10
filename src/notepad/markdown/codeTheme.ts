/**
 * Notion-like dark CodeMirror theme for code blocks (design doc 14.2). Replaces Crepe's default
 * oneDark: transparent surface, muted gutter, purple keywords, green strings, orange numbers.
 */
import { HighlightStyle, syntaxHighlighting } from "@codemirror/language";
import { EditorView } from "@codemirror/view";
import { tags as t } from "@lezer/highlight";

const base = EditorView.theme(
	{
		"&": {
			backgroundColor: "transparent",
			color: "rgb(255 255 255 / 0.86)",
		},
		".cm-content": { caretColor: "var(--color-accent)" },
		".cm-cursor, .cm-dropCursor": { borderLeftColor: "var(--color-accent)" },
		"&.cm-focused .cm-selectionBackground, .cm-selectionBackground, .cm-content ::selection":
			{
				backgroundColor: "color-mix(in srgb, var(--color-accent) 30%, transparent)",
			},
		".cm-activeLine": { backgroundColor: "transparent" },
		".cm-activeLineGutter": { backgroundColor: "transparent", color: "rgb(255 255 255 / 0.55)" },
		".cm-gutters": {
			backgroundColor: "transparent",
			color: "rgb(255 255 255 / 0.25)",
			border: "none",
		},
		".cm-matchingBracket": {
			backgroundColor: "rgb(255 255 255 / 0.1)",
			outline: "none",
		},
	},
	{ dark: true },
);

const highlight = HighlightStyle.define([
	{ tag: [t.keyword, t.controlKeyword, t.moduleKeyword, t.operatorKeyword], color: "#c792ea" },
	{ tag: [t.definitionKeyword, t.modifier], color: "#c792ea" },
	{ tag: [t.string, t.special(t.string), t.regexp], color: "#a5d6a7" },
	{ tag: [t.number, t.bool, t.null, t.atom], color: "#f7a76c" },
	{ tag: [t.comment, t.lineComment, t.blockComment], color: "rgb(255 255 255 / 0.4)", fontStyle: "italic" },
	{ tag: [t.function(t.variableName), t.function(t.propertyName)], color: "#82aaff" },
	{ tag: [t.typeName, t.className, t.namespace], color: "#ffcb6b" },
	{ tag: [t.propertyName, t.attributeName], color: "#89ddff" },
	{ tag: [t.tagName], color: "#f07178" },
	{ tag: [t.operator, t.punctuation, t.bracket], color: "rgb(255 255 255 / 0.6)" },
	{ tag: [t.variableName], color: "rgb(255 255 255 / 0.88)" },
	{ tag: t.heading, fontWeight: "600", color: "#fff" },
	{ tag: t.link, textDecoration: "underline" },
	{ tag: t.invalid, color: "#f87171" },
]);

export const notionCodeTheme = [base, syntaxHighlighting(highlight)];
