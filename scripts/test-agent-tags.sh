#!/usr/bin/env bash
# Test the agent-tags + markdown-polish feature from its worktree.
#
#   scripts/test-agent-tags.sh            # unit tests, typecheck, dry run, then launch the app
#   scripts/test-agent-tags.sh --live     # also run one real cheap agent job (uses model tokens)
#   MODEL=claude-agent/haiku scripts/test-agent-tags.sh --live
#
# The live run uses a throwaway data dir and ideas dir under $TMPDIR, with GitHub pushing off.
# Your real notes and the nightly schedule are not touched.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
LIVE=0
[[ "${1:-}" == "--live" ]] && LIVE=1
MODEL="${MODEL:-claude-agent/haiku}"

step() { printf '\n\033[1;34m==> %s\033[0m\n' "$*"; }

step "Installing JS deps (if needed)"
[[ -d node_modules ]] || npm ci --no-audit --no-fund

step "Rust unit tests (parser, state lock, classifier, runner with fake opencode, launchd plist)"
(cd src-tauri && cargo test --lib agent::)

step "TypeScript typecheck + production build"
npx tsc --noEmit
npx vite build >/dev/null

step "Building the debug binary"
(cd src-tauri && cargo build)
BIN="$ROOT/src-tauri/target/debug/notetaker"

TMP="$(mktemp -d "${TMPDIR:-/tmp}/jotit-agent-test.XXXXXX")"
mkdir -p "$TMP/data/notes" "$TMP/data/agent" "$TMP/ideas"
cat > "$TMP/data/notes/test1.md" <<'EOF'
# Agent test

## Capital of France @research
Answer in one sentence: what is the capital of France? Keep REPORT.md under 10 lines. Do not use web search.

## Hello script @build
Create a single hello.sh that prints "hello from jotit". No tests needed. Keep it tiny.

```
@build inside a code block is ignored
```
EOF
cat > "$TMP/data/agent/config.json" <<EOF
{"enabled":true,"models":["$MODEL"],"ideasDirectory":"$TMP/ideas","pushToGitHub":false,"maxMinutesPerJob":10}
EOF

step "Dry run (expect 2 tagged sections: research + build)"
"$BIN" --agent-run --data-dir "$TMP/data" --dry-run

if [[ $LIVE == 1 ]]; then
  step "Live run with $MODEL (temp dirs, no GitHub push)"
  "$BIN" --agent-run --data-dir "$TMP/data" --trigger manual
  python3 - "$TMP/data/agent/state.json" <<'PY'
import json, sys
state = json.load(open(sys.argv[1]))
for job in state["jobs"].values():
    run = job["runs"][-1]
    print(f'{job["tag"]:9} {job["status"]:8} {run.get("summary") or run.get("error")}')
PY
  echo
  echo "hello.sh:"; cat "$TMP/ideas/hello-script/hello.sh" || true
  echo; git -C "$TMP/ideas/hello-script" log --oneline --all || true
  test ! -e "$TMP/data/notes/metadata.json" && echo "OK: runner did not touch metadata.json"
fi

echo
echo "Temp data dir: $TMP"

step "Launching the app (npm run tauri dev). Manual checks:"
cat <<'EOF'
  1. Open the notepad (Ctrl+Shift+J) and type "@" in a note. The autocomplete lists @build/@research/@automate.
  2. Put "@research" under a heading. A gray "pending" pill appears. Hover it to see the card.
  3. Press Cmd+Shift+A to open the agent queue. The tagged section is listed as Pending.
  4. Press Cmd+, and check the "Overnight agents" section (opencode found, gh status, model list).
     Leave the schedule OFF unless you want the LaunchAgent installed for this dev binary.
  5. Check the markdown styling: headings, code block (language label, copy on hover),
     tables, nested bullets, checkboxes, quotes, links, and H1/H2 markers when hovering a heading.
EOF
npm run tauri dev
