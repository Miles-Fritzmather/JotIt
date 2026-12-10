#!/usr/bin/env bash
# Build this worktree and replace the installed app with it, then relaunch.
#
#   scripts/update-installed-app.sh           # build once, install, relaunch
#   scripts/update-installed-app.sh --watch   # keep watching src/ and src-tauri/ and redeploy on save
#
# Env:
#   APP_PATH=/Applications/notetaker.app   installed app to replace (default shown)
#   POLL_SECONDS=3                         how often --watch checks for changes
#
# The first install keeps a backup at "<APP_PATH>.backup" (never overwritten afterwards), so you
# can restore the original with:
#   rm -rf /Applications/notetaker.app && mv /Applications/notetaker.app.backup /Applications/notetaker.app
#
# Notes and settings live in ~/Library/Application Support/test and are not touched.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
APP_PATH="${APP_PATH:-/Applications/notetaker.app}"
POLL_SECONDS="${POLL_SECONDS:-3}"
BUILT_APP="$ROOT/src-tauri/target/release/bundle/macos/notetaker.app"
BIN_NAME="notetaker"

step() { printf '\n\033[1;34m==> %s\033[0m\n' "$*"; }
cd "$ROOT"

build() {
	step "Building release app from $(git rev-parse --abbrev-ref HEAD) ($(git rev-parse --short HEAD)$(git diff --quiet || echo ', uncommitted changes'))"
	[[ -d node_modules ]] || npm ci --no-audit --no-fund
	npm run tauri build -- --bundles app
}

install_app() {
	[[ -d "$BUILT_APP" ]] || { echo "Build output not found: $BUILT_APP" >&2; return 1; }

	step "Quitting the running app"
	# Match the installed binary path only, so dev builds and the agent runner are left alone.
	local exe="$APP_PATH/Contents/MacOS/$BIN_NAME"
	osascript -e 'tell application id "test" to quit' >/dev/null 2>&1 || true
	for _ in {1..20}; do
		pgrep -f "^$exe\$" >/dev/null || break
		sleep 0.25
	done
	pkill -f "^$exe\$" 2>/dev/null || true

	if [[ -d "$APP_PATH" && ! -d "$APP_PATH.backup" ]]; then
		step "Backing up the original app to $APP_PATH.backup"
		cp -R "$APP_PATH" "$APP_PATH.backup"
	fi

	step "Installing to $APP_PATH"
	rm -rf "$APP_PATH"
	cp -R "$BUILT_APP" "$APP_PATH"

	step "Relaunching"
	open "$APP_PATH"
	echo "Updated at $(date '+%H:%M:%S'). Press Ctrl+Shift+J to open the notepad."
}

deploy() {
	if build; then
		install_app
	else
		echo "Build failed; the installed app was left as it was." >&2
		return 1
	fi
}

# Fingerprint of every source file that affects the app (paths + mtimes).
fingerprint() {
	find src src-tauri/src src-tauri/Cargo.toml src-tauri/tauri.conf.json src-tauri/capabilities \
		index.html floating-note.html package.json vite.config.ts \
		-type f -not -path '*/testdata/*' -exec stat -f '%N %m' {} + 2>/dev/null | sort | shasum | cut -d' ' -f1
}

deploy || true

if [[ "${1:-}" == "--watch" ]]; then
	step "Watching for changes (every ${POLL_SECONDS}s). Ctrl+C to stop."
	last="$(fingerprint)"
	while true; do
		sleep "$POLL_SECONDS"
		now="$(fingerprint)"
		if [[ "$now" != "$last" ]]; then
			# Let a burst of saves settle before building.
			sleep 1
			last="$(fingerprint)"
			deploy || true
			step "Watching for changes. Ctrl+C to stop."
		fi
	done
fi
