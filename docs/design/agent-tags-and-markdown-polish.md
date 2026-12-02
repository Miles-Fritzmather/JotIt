# Design: Agent Tags (overnight opencode automation) + Notion-style Markdown Polish

Status: Draft v1 · Branch: `feature/agent-tags-markdown-polish` · Worktree: `../JotIt-agent-tags`

## 1. Goals

1. Let the user tag a section of any note with `@build`, `@research`, or `@automate`.
2. A nightly job (macOS LaunchAgent) reads the local note files, finds tagged sections, and runs
   **opencode** (`opencode run`) unattended on each one, with an ordered model fallback list.
3. Results never modify notes. All state lives in a sidecar folder; JotIt shows status as tag pills,
   hover cards, and a Queue panel.
4. `@build` output is pushed to a new **private GitHub repo** per idea, on an agent branch with a PR.
5. Restyle the editor so it reads and feels like Notion (typography, code blocks, tables, quotes,
   lists, links, images, headings, HR).

## 2. Non-goals

- No cloud VM execution (Codespaces/Actions). Agents run locally; only results go to GitHub.
- No editing of note markdown by the runner (no tag rewriting, no appended reports).
- No callouts/admonitions, no separate read-only mode (not selected).
- No automatic re-run when a section's text changes. Re-run is explicit (Queue panel button).
- No Windows/Linux support for the runner (macOS LaunchAgent only).

## 3. Decisions from scope Q&A

| Topic | Decision |
|---|---|
| Tag scope | Heading section containing the tag |
| Build target | New project dir + new private GitHub repo per idea |
| Trigger | launchd nightly (default 01:00) + "Run now" button in Settings |
| Write-back | Sidecar only; notes untouched |
| Agent CLI | `opencode run` (not pi) |
| Models | Ordered list, configurable. Default: `claude-agent/claude-opus-5`, `openai/gpt-5.6-sol`, `ollama/glm-5.2:cloud`. Fall to next on usage/rate-limit/auth/quota failure |
| Agent behavior | Never wait for humans; route around obstacles; work on unblocked parts until all remaining work needs a human; self-terminate if it judges itself unable to do the task correctly |
| Remote | Local build, runner pushes to private GitHub repo via `gh` and opens a PR |
| Tags | `@build`, `@research`, `@automate` |
| UI | Tag pills, `@` autocomplete, Queue panel, Settings section, hover card on pills |
| Re-run | Only via explicit "Re-run" in Queue panel |
| Markdown | Notion-like: typography/spacing, code blocks, tables/quotes/lists, links/images, heading anchors/HR |

## 4. Architecture overview

```
 Notes (*.md)  ──read──►  Runner (Rust, same binary, headless mode)  ──spawn──►  opencode run
 ~/Library/Application Support/<id>/notes      │                                   (cwd = job workspace)
                                               ▼
                              Sidecar: <appData>/agent/
                                 config.json  state.json  runner.lock
                                 runs/<jobId>/<runId>/{prompt.md, opencode.jsonl, result.json, report.md}
                                               ▲
 JotIt app (Tauri) ──commands──────────────────┘  pills, hover cards, Queue panel, Settings
 LaunchAgent plist ──► "<exe> --agent-run --data-dir <appData>"
```

`<appData>` = Tauri `app_data_dir()` (currently `~/Library/Application Support/test` because
`identifier` is `"test"`; the runner never hardcodes it, it is passed via `--data-dir`).

### 4.1 Runner entrypoint

- `main.rs` checks `std::env::args()` **before** `notetaker_lib::run()`. If `--agent-run` is present,
  it calls `notetaker_lib::agent::runner::main(args)` and exits with its code. No Tauri builder,
  no windows, no global shortcuts, no autostart side effects.
- Flags:
  - `--agent-run` (required to enter runner mode)
  - `--data-dir <path>` (required)
  - `--dry-run` print discovered jobs + what would run; no opencode, no git, no state writes
  - `--job <jobId>` run only this job (used by "Re-run" / debugging), ignores nightly cap
  - `--trigger <nightly|manual>` recorded in state for display
- LaunchAgent and "Run now" both invoke the **current executable path** (`std::env::current_exe()`
  at install time). Dev builds therefore point at `src-tauri/target/debug/notetaker`; the Settings
  UI shows the path and a warning if it lives under `target/`.

### 4.2 Module layout (Rust, `src-tauri/src/agent/`)

| File | Responsibility |
|---|---|
| `mod.rs` | Re-exports; shared path helpers (`agent_dir(data_dir)`, `notes_dir(data_dir)`) |
| `parse.rs` | Pure tag/section parser (unit tested) |
| `config.rs` | `AgentConfig` load/save with serde defaults |
| `state.rs` | `AgentState` load/save, atomic write (tmp + rename), job status model |
| `runner.rs` | Orchestration: lock, scan, select, run, fallback, finalize |
| `opencode.rs` | Spawn `opencode run`, stream JSON to log, timeout kill, classify failure |
| `prompts.rs` | Prompt templates per tag |
| `git.rs` | git init/branch/commit + `gh repo create` / push / `gh pr create` |
| `launchd.rs` | Write/remove plist, `launchctl bootstrap/bootout`, status query |
| `commands.rs` | Tauri commands for the UI |

Shared code with `notepad.rs`: the runner reads `notes/*.md` and `notes/metadata.json` directly
(read-only). It does not call `notepad.rs` functions that need an `AppHandle`. Extract a pure
`fn note_title_from_markdown(&str) -> String` if notepad.rs has the logic inline.

## 5. Tag syntax and parsing (`parse.rs`)

### 5.1 Recognised tags

Regex (applied per line, outside code): `(?:^|[\s(\[])@(build|research|automate)(?:\(([^)\n]*)\))?(?=$|[\s.,;:!?)\]])`

- Case-insensitive tag name; normalised to lowercase.
- Optional argument in parens is reserved for future use (e.g. `@build(name=foo)`). v1 supports one
  key: `name=<slug>` to override the generated repo/folder slug. Unknown keys ignored.
- Not matched: inside fenced code blocks (```` ``` ```` / `~~~`), inside inline code spans, inside
  link URLs, when preceded by an alphanumeric char (so `me@build.com` is ignored), and escaped `\@build`.
- Milkdown may serialise `@` unescaped; parser must handle both `@build` and `\@build` (latter = ignore).

### 5.2 Section resolution

Parse ATX headings (`#`..`######`) outside fenced code. For a tag on line L:
- If L is a heading line: section = that heading + everything until the next heading with level
  `<=` its level (or EOF).
- Else: section = nearest preceding heading H + everything until the next heading with level
  `<=` H's level. Nested sub-headings are included.
- If no heading precedes L: section = from start of note up to the first heading (or EOF).
  Its "heading" is the note title (first H1 if it is the first line; otherwise `Untitled section`).
- Multiple distinct tags in one section → one job per tag. Duplicate same tag in one section → one job.
- A tag inside a sub-section belongs to the sub-section only (innermost heading), even if the parent
  section is also tagged with the same tag; both jobs exist independently.

### 5.3 Job identity

```
jobId = "<tag>-<noteId>-<headingSlug>-<shortHash>"
shortHash = first 8 hex of sha256(noteId + "\0" + headingPathText + "\0" + tag)
headingPathText = heading texts from root to the section heading, joined by " / "
```

- Section text (body) is **not** in the id → editing the body does not create a new job.
- Renaming the heading creates a new job (old one becomes `orphaned`, see 6.2).
- `contentHash` = sha256 of the section markdown, stored per run so the UI can show
  "edited since last run".

### 5.4 Output of parse

```rust
pub struct TaggedSection {
    pub tag: Tag,                // Build | Research | Automate
    pub args: HashMap<String, String>,
    pub note_id: String,
    pub note_title: String,
    pub heading_path: Vec<String>,
    pub heading_line: usize,     // 0-based line of the section heading (or 0)
    pub section_markdown: String,
    pub content_hash: String,
    pub job_id: String,
}
```

Same parser is exposed to the UI through a Tauri command so the frontend never re-implements
section logic. The frontend only does lightweight regex matching for pill decoration.

## 6. Sidecar storage

### 6.1 `agent/config.json`

```json
{
  "enabled": false,
  "scheduleTime": "01:00",
  "models": ["claude-agent/claude-opus-5", "openai/gpt-5.6-sol", "ollama/glm-5.2:cloud"],
  "maxJobsPerNight": 3,
  "maxMinutesPerJob": 120,
  "ideasDirectory": "~/Code_Projects/Ideas",
  "pushToGitHub": true,
  "openPullRequest": true,
  "escalateOnGiveUp": true,
  "opencodePath": null,
  "executablePath": null
}
```

- Every field has a serde default; unknown fields preserved is not required.
- `opencodePath: null` → resolve at run time: `$PATH` lookup, then `~/.opencode/bin/opencode`,
  then `/opt/homebrew/bin/opencode`. launchd's PATH is minimal, so the runner sets
  `PATH=~/.opencode/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin` for child processes.
- `executablePath` = path written into the plist (informational; set when installing).

### 6.2 `agent/state.json`

```json
{
  "version": 1,
  "lastRun": { "startedAt": 0, "finishedAt": 0, "trigger": "nightly", "jobsRun": 2, "error": null },
  "jobs": {
    "<jobId>": {
      "jobId": "...", "tag": "build", "noteId": "...", "headingPath": ["Ideas", "Habit tracker"],
      "status": "done",
      "firstSeenAt": 0, "lastSeenAt": 0,
      "rerunRequested": false, "skipped": false,
      "runs": [
        {
          "runId": "20261202-010000", "startedAt": 0, "finishedAt": 0,
          "contentHash": "...", "modelsTried": [{"model": "...", "outcome": "usage_limit"}],
          "modelUsed": "openai/gpt-5.6-sol", "sessionId": "...",
          "status": "done", "summary": "...", "blockers": [],
          "workspace": "/Users/.../Ideas/habit-tracker",
          "repoUrl": "https://github.com/...", "branch": "agent/20261202-010000", "prUrl": "...",
          "reportPath": null, "logPath": ".../runs/<jobId>/<runId>/opencode.jsonl",
          "error": null
        }
      ]
    }
  }
}
```

Job `status` values:

| Status | Meaning |
|---|---|
| `pending` | Tag exists, never run (or re-run requested) |
| `running` | Runner is working on it now |
| `done` | Agent reported full completion |
| `blocked` | Agent finished all unblocked work; remaining items need a human (`blockers[]`) |
| `gave_up` | Agent self-terminated as unable (after escalation if enabled) |
| `failed` | Runner/infra error, all models exhausted by limits, or timeout |
| `orphaned` | Tag/heading no longer found in notes (kept for history; hidden by default) |
| `skipped` | User chose "Skip" in Queue panel; never auto-run |

Writes are atomic (`state.json.tmp` + rename). The app only writes via commands that take the
same lock semantics as the runner (see 7.1) — specifically `rerunRequested`, `skipped`, cancel.

### 6.3 Run artifacts `agent/runs/<jobId>/<runId>/`

- `prompt.md` — exact prompt sent
- `opencode.jsonl` — stdout of `opencode run --format json` (all attempts, separated by a marker line)
- `stderr.log`
- `result.json` — copied from the workspace if the agent wrote one
- `report.md` — for `@research` (copied from workspace)

## 7. Runner algorithm (`runner.rs`)

### 7.1 Locking

- `agent/runner.lock` created with `O_EXCL`, contains `{pid, startedAt}`. If it exists and the pid
  is alive → exit 0 with "already running". If stale (pid dead) → take over.
- App-side mutations of `state.json` (re-run, skip, cancel) read-modify-write with retries; the
  runner re-reads state from disk before each write and merges user flags (`rerunRequested`,
  `skipped`, `cancelRequested`) instead of overwriting them.

### 7.2 Steps

1. Load config. If `trigger=nightly` and `enabled=false` → exit 0.
2. Start `caffeinate -i -w <pid>` so the Mac does not idle-sleep mid-run.
3. Scan notes: every `notes/*.md` → `parse_tagged_sections`. Upsert jobs into state
   (`lastSeenAt`), mark jobs not seen as `orphaned` (unless `running`).
4. Select queue: jobs with status `pending` OR `rerunRequested=true`, not `skipped`/`orphaned`,
   ordered by `firstSeenAt` ascending. Nightly: take at most `maxJobsPerNight`. `--job`: just that one.
5. For each job, sequentially: run it (7.3). Check `cancelRequested` between jobs.
6. Write `lastRun`, remove lock, stop caffeinate.

### 7.3 Running one job

1. Mark `running`, create `runId` (local time `YYYYMMDD-HHMMSS`), artifacts dir.
2. Prepare workspace by tag (section 8).
3. Write per-workspace `opencode.json` permission guardrails (section 9) if not already present.
4. Build prompt (section 10).
5. For each model in `config.models` (in order):
   - First attempt: `opencode run --model <m> --format json --auto --archived --title "JotIt <tag>: <heading>" <prompt>`
     with `cwd = workspace`. Prompt passed via `--file prompt.md` plus a short message
     "Follow the attached instructions." to avoid argv length limits.
   - Subsequent attempts (after a limit failure) continue the same session if one was created:
     `opencode run --session <sessionId> --model <next> --format json --auto "<continue msg>"`.
     Continue message: "The previous model hit a usage limit. Re-read JOTIT_PROGRESS.md and the
     repo state, then continue the task from where it stopped."
   - Kill the process group after `maxMinutesPerJob` total for the job → `failed (timeout)`,
     but still run finalize (commit/push whatever exists).
   - Classify outcome (7.4). `limit`/`auth`/`model_unavailable` → try next model.
     `gave_up` and `escalateOnGiveUp` → try next model once per model (fresh session) with the
     previous `result.json` reason appended to prompt. Otherwise stop.
6. Read `JOTIT_RESULT.json` from workspace (section 10.3). Missing → status `failed`
   ("agent did not write a result"), unless outcome was a limit on the last model → `failed`
   ("all models exhausted").
7. Finalize by tag (section 8), copy artifacts, set final status, clear `rerunRequested`.

### 7.4 Failure classification (`opencode.rs`)

Inputs: exit code, `--format json` event stream (stdout), stderr.
Session id: taken from the first JSON event that carries `sessionID`.

Order:
1. Process killed by timeout → `timeout`.
2. Any error event / stderr matching (case-insensitive)
   `rate.?limit|usage limit|quota|429|insufficient|credit|exceeded your|too many requests|overloaded|529`
   → `limit`.
3. Matching `unauthorized|401|403|invalid api key|not logged in|authentication` → `auth`.
4. Matching `model not found|unknown model|no such model|provider .* not found` → `model_unavailable`.
5. Exit code 0 → `completed` (then result.json decides done/blocked/gave_up).
6. Else → `error`.

The exact JSON event shape from `opencode run --format json` must be confirmed during
implementation (capture a sample run into `src-tauri/src/agent/testdata/`), and the classifier
unit-tested against fixtures. The env var `JOTIT_OPENCODE_BIN` overrides the binary for tests
(a fake script that emits canned JSON / exit codes).

## 8. Per-tag workspace and finalize

### 8.1 `@build`

- Slug: `args.name` or kebab-case of heading (max 48 chars, `[a-z0-9-]`), dedup with `-2`, `-3`
  if a folder exists that does not belong to this job (job owns folder if `.jotit/job.json` matches).
- Workspace: `<ideasDirectory>/<slug>`.
- First run: `git init -b main`, write `SPEC.md` (section markdown + note title + date) and
  `.jotit/job.json`, commit "Initial spec from JotIt" on `main`.
- Every run: `git switch -c agent/<runId>` from `main` (re-runs start from latest `main`; the user
  merges PRs to advance `main`; runner does `git pull --ff-only` first if remote exists).
- Agent commits on that branch (prompt tells it to commit often).
- Finalize (if `pushToGitHub`):
  - If no `origin`: `gh repo create <slug> --private --source . --remote origin` then
    `git push -u origin main`.
  - `git push -u origin agent/<runId>`.
  - If `openPullRequest`: `gh pr create --base main --head agent/<runId> --title "<heading>"
    --body <summary + blockers + model used>`; store `prUrl`.
  - Name collision on GitHub → retry with `<slug>-jotit`, then `<slug>-<shortHash>`.
- If `gh` missing/unauthenticated: status keeps agent outcome, `error` notes "push skipped: …".
- If the branch has no commits beyond `main`, skip push/PR.

### 8.2 `@research`

- Workspace: `<agentDir>/runs/<jobId>/<runId>/workspace` (scratch, not a repo, not pushed).
- Agent writes `REPORT.md` (structured: summary, findings, sources with URLs, open questions).
- Finalize: copy to `report.md` in run dir; `reportPath` set.
- UI: "Open report" opens it in a JotIt read-only modal rendered with the same markdown styles,
  plus "Save as note" which creates a new note via existing `create_note` + `save_note`.

### 8.3 `@automate`

- Same workspace/git/push flow as `@build`, slug suffix `-automation`.
- Agent must produce: the automation script(s), `install.sh` and `uninstall.sh` (idempotent), and
  `README.md` explaining what runs, when, and side effects. Scheduling mechanism is the agent's
  choice (launchd plist or opencode automation).
- **The agent must not activate it.** Guardrails deny `launchctl`, `crontab`, and writing to
  `~/Library/LaunchAgents`. The Queue panel shows an "Activate" button that runs `install.sh`
  after a confirm dialog that displays the README + install.sh contents.

## 9. Agent guardrails (`opencode.json` per workspace)

Runner writes (or merges into) `<workspace>/opencode.json`:

```json
{
  "$schema": "https://opencode.ai/config.json",
  "permission": {
    "external_directory": "deny",
    "bash": {
      "*": "allow",
      "git push*": "deny",
      "gh *": "deny",
      "sudo *": "deny",
      "rm -rf /*": "deny",
      "rm -rf ~*": "deny",
      "launchctl *": "deny",
      "crontab *": "deny",
      "npm install -g*": "deny",
      "brew *": "deny",
      "pip install --user*": "deny"
    },
    "question": "deny"
  }
}
```

- The exact permission key names must be verified against opencode v2.4.3 config schema during
  implementation (fetch `https://opencode.ai/config.json` or opencode docs). If a key is not
  supported, keep the rule in the prompt and note the gap in README.
- `--auto` auto-approves everything not explicitly denied.
- Project-local package installs (`npm install`, `pip install` into a venv, `cargo add`) are allowed.
- Pushing and PRs are done by the runner, never by the agent.
- `opencode.json` is added to the workspace `.gitignore` for `@build`/`@automate`? No — keep it
  committed so the repo documents agent constraints. (Decision: committed.)

## 10. Prompts (`prompts.rs`)

### 10.1 Shared preamble (all tags)

```
You are running unattended overnight, launched by JotIt from a note. No human is available.

Rules:
- Never ask questions or wait for input. Make reasonable assumptions, write them down in
  JOTIT_PROGRESS.md under "Assumptions", and keep going.
- When you hit an obstacle, try alternatives. If something is truly blocked on a human
  (credentials, payment, account signup, a product decision with no sensible default), record it
  under "Blockers" and continue with every other part that is not blocked. Stop only when all
  remaining work needs a human.
- If you judge that you cannot do this task correctly (it is beyond your ability or the spec is
  too ambiguous to produce anything useful), stop early instead of producing low-quality work and
  report status "gave_up" with an honest reason.
- Stay inside the current working directory. Do not push, open PRs, use sudo, or install global
  packages. Project-local dependencies are fine.
- Keep JOTIT_PROGRESS.md updated as you go (done / in progress / next / blockers / assumptions)
  so another model can resume if you are interrupted.
- Before you finish, write JOTIT_RESULT.json (schema below).
```

### 10.2 Tag bodies

- `@build`: "Build the idea in SPEC.md as a working project in this repo. Choose a sensible stack.
  Include a README with how to run it and tests where practical. Commit early and often with clear
  messages on the current branch."
- `@research`: "Research the topic below using web search and fetch. Write REPORT.md with:
  summary, key findings, options/trade-offs, recommendations, sources (URLs), open questions."
- `@automate`: "Create an automation that performs the task below. Deliver scripts, install.sh,
  uninstall.sh, README.md. Do NOT install or activate it." + scheduling guidance.

Followed by: note title, heading path, and the section markdown in a fenced block.
On re-run of `@build`/`@automate`: add "This is a follow-up run. Existing work is on `main`.
Read SPEC.md (updated with the latest section text) and JOTIT_PROGRESS.md, then continue." —
runner rewrites `SPEC.md` with the current section text on `main` before branching if it changed.

### 10.3 `JOTIT_RESULT.json`

```json
{ "status": "done | blocked | gave_up", "summary": "1-3 sentences", "blockers": ["..."],
  "nextSteps": ["..."] }
```

Invalid JSON → treated as missing.

## 11. Tauri commands (`agent/commands.rs`)

| Command | Purpose |
|---|---|
| `agent_get_config` / `agent_set_config(config)` | Settings UI. Saving with `enabled` changes installs/removes the LaunchAgent; changing `scheduleTime` rewrites + reloads plist |
| `agent_list_jobs()` | Scan notes now (parser) + merge with state → `Vec<JobView>` (includes `pending` for never-run, `editedSinceLastRun`) |
| `agent_get_status()` | `{ running: bool, currentJobId, lastRun, launchAgentInstalled, executablePath, opencodeFound, ghAuthed }` |
| `agent_run_now(jobId?: string)` | Spawn `<exe> --agent-run --data-dir <d> --trigger manual [--job id]` detached (setsid), return immediately |
| `agent_rerun(jobId)` | Set `rerunRequested=true` (+ optional `runNow: bool`) |
| `agent_skip(jobId, skipped: bool)` | Toggle skip |
| `agent_cancel(jobId)` | Set `cancelRequested`; if it is the running job, runner polls this flag every 5 s and kills opencode |
| `agent_read_report(jobId, runId)` | Return report markdown |
| `agent_activate_automation(jobId)` | Run `install.sh` in workspace, capture output |
| `agent_list_models()` | Run `opencode models`, return lines (for the Settings model picker) |
| `agent_open_path(path)` | Reveal workspace/log in Finder (via opener plugin) |

Also emit `agent://state-changed` from a lightweight file watcher? v1: **no watcher**; the UI polls
`agent_list_jobs` every 5 s while the Queue panel is open or any pill is `running`, and on window
focus otherwise.

## 12. LaunchAgent (`launchd.rs`)

- Label: `com.jotit.agent-runner` (+ identifier suffix if identifier ≠ `test`, to avoid clashes).
- Path: `~/Library/LaunchAgents/com.jotit.agent-runner.plist`.
- `ProgramArguments`: `[exe, "--agent-run", "--data-dir", dataDir, "--trigger", "nightly"]`.
- `StartCalendarInterval`: `{Hour, Minute}` from `scheduleTime`. launchd runs missed jobs on wake.
- `StandardOutPath`/`StandardErrorPath`: `<agentDir>/launchd.log`.
- `EnvironmentVariables.PATH` as in 6.1.
- Install: write plist, `launchctl bootout gui/<uid> <plist>` (ignore error), then
  `launchctl bootstrap gui/<uid> <plist>`. Uninstall: bootout + delete file.
- On app launch, if `enabled` and plist's exe path ≠ current exe → rewrite + reload (keeps it valid
  after moving the app to /Applications).

## 13. Frontend

### 13.1 Tag pills (ProseMirror decoration plugin, `src/notepad/markdown/agentTags.ts`)

- Inline decoration over every regex match of `@(build|research|automate)` in text nodes, skipping
  `code_block`, inline `code` marks, and link marks.
- Class: `agent-tag agent-tag--<tag> agent-tag--<status>`; `data-job-id` when resolvable.
- Status per pill: frontend asks `agent_list_jobs` (cached in a small store,
  `src/notepad/agent/useAgentJobs.ts`) and maps a pill to its job by `noteId` + nearest preceding
  heading path computed from the ProseMirror doc (same rules as 5.2, simple TS port limited to
  headings → only used for display; authority is Rust).
- Visual: rounded-full chip, 11px semibold, small leading icon (lucide: Hammer / Search / Workflow),
  tag color by status: pending = neutral gray, running = accent + pulse dot, done = green,
  blocked = orange, gave_up = amber, failed = red, skipped = gray strikethrough.
- Text stays editable (decoration only, not a node) so markdown on disk is still `@build`.
- Hover (300 ms) → hover card (absolutely positioned React portal): tag, status, model used,
  last run time, summary, blockers, links (PR / repo / report / log), buttons Re-run / Skip.
- Click while holding ⌘ → open Queue panel focused on the job.

### 13.2 `@` autocomplete (`src/notepad/markdown/agentTagSuggest.ts`)

- Triggers when `@` is typed at word start (prev char whitespace/start of block) outside code.
- Popup lists `@build — Build this idea overnight`, `@research — Research and write a report`,
  `@automate — Create an automation script`; filters as you type; ↑/↓, Enter/Tab inserts
  `@<tag> `, Esc closes. Must not interfere with Crepe's slash menu or existing keymaps
  (plugin is prepended; returns false when inactive).
- Styled like existing palette (`src/notepad` search panel) for consistency.

### 13.3 Queue panel (`src/notepad/agent/QueuePanel.tsx`)

- Opened via new shortcut action `agentQueue` (default `Cmd+Shift+A`, configurable in existing
  `ShortcutSettings`) and a navbar button (lucide `Bot`).
- Overlay like the existing ⌘P picker. Header: last run time/result, "Run now" button, running
  indicator.
- Grouped: Running, Pending, Needs attention (blocked/failed/gave_up), Done, (toggle) Skipped/Orphaned.
- Row: tag pill, heading path, note title, status, model used, time, "edited since last run" dot.
- Row actions: Open note at heading (switch note + scroll to heading), Re-run, Run now (this job),
  Skip/Unskip, Cancel (running), Open PR / repo / workspace / log, Open report (research),
  Activate (automate, with confirm modal).

### 13.4 Settings section (`src/app/App.tsx`, new `AgentSettings.tsx`)

- Toggle "Overnight agents" (installs/removes LaunchAgent).
- Time picker `scheduleTime`.
- Ideas directory (text + "Choose…" via dialog plugin).
- Ordered model list: rows with up/down/remove, "Add model" dropdown from `agent_list_models`
  plus free-text entry. Must have ≥ 1 model.
- Max jobs per night (1–20), max minutes per job (10–480).
- Toggles: Push to GitHub, Open pull request, Escalate on give-up.
- Status block: opencode found (path), gh authenticated, LaunchAgent installed, executable path
  (warning if dev build), last run summary, "Run now", "Open logs folder".

## 14. Markdown polish (Notion-style)

All in `src/notepad/styling/markdown.css` (+ small JS where noted). Dark glass theme stays; colors
are Notion-dark equivalents adapted to the translucent backdrop. Respect existing zoom
(`editorZoom.ts`) by using `em`/`rem` relative to the editor font size.

### 14.1 Typography & spacing
- Font stack: `ui-sans-serif, -apple-system, BlinkMacSystemFont, "Segoe UI", Helvetica, sans-serif`
  (Notion default). Body 15px at zoom 100% (was 13px base), line-height 1.5, color
  `rgba(255,255,255,0.86)`; muted `rgba(255,255,255,0.46)`.
- Reading measure: content max-width `min(100%, 720px)` centered, side padding 24px (narrow window
  falls back to full width).
- Block rhythm: paragraphs `margin: 2px 0; padding: 3px 0` (Notion block spacing).
- Headings: h1 1.875em/700/line-height 1.3/margin-top 1.6em; h2 1.5em/600/margin-top 1.4em;
  h3 1.25em/600/margin-top 1em; letter-spacing -0.01em on h1/h2. First block has no top margin.

### 14.2 Code
- Inline code: `rgba(135,131,120,0.15)` bg, `#EB5757`-ish text (Notion), radius 4px, padding
  `0.2em 0.4em`, 85% size, SF Mono/Menlo stack.
- Code blocks (Crepe CodeMirror): bg `rgba(255,255,255,0.04)`, radius 6px, padding 32px 16px 16px,
  no heavy border; language selector restyled as small muted label top-left; copy button top-right
  shown on hover only (keep existing "Copied!" flash). Syntax theme: Notion-like palette
  (keywords purple, strings green, numbers orange, comments muted italic) via CodeMirror token
  classes / CSS variables.
- Monofont block keeps existing behavior, restyled consistently.

### 14.3 Tables, quotes, lists, tasks
- Tables: full-width, `1px solid rgba(255,255,255,0.09)` cell borders, no outer radius, header row
  bg `rgba(255,255,255,0.03)` + 600 weight, cell padding `7px 9px`, horizontal scroll wrapper.
- Blockquote: `3px solid currentColor` left border, padding-left 14px, font-size 1.05em, no bg.
- Bullets cycle by depth: disc → circle → square; ordered: decimal → lower-alpha → lower-roman.
  Bullet color muted; list item spacing 2px.
- Task checkbox: 16px square, radius 3px, 1.5px muted border; checked = accent fill + white check
  icon; checked text muted + strikethrough only if `strikeCompletedTasks` is on (existing setting).

### 14.4 Links & images
- Links: text color inherit, `border-bottom: 1px solid rgba(255,255,255,0.25)`, hover border
  becomes accent; external-link cursor pointer (existing click handler unchanged).
- Images: radius 6px, max-width 100%, subtle shadow; Crepe image caption styled muted, centered,
  0.875em; selected image gets accent outline.

### 14.5 Headings anchors & HR
- On hover over a heading, a muted `H1`/`H2`/`H3` level marker appears in the left gutter (next to
  existing fold chevron, which must keep working). Clicking it copies a `#heading-slug` reference
  to clipboard (slug same algorithm as TOC). Implement via a widget decoration in
  `headingFold.ts` or a sibling plugin.
- HR: `1px solid rgba(255,255,255,0.12)`, margin `1.25em 0`, no default inset styling.

## 15. Testing & verification

Rust unit tests (`cargo test`):
- `parse.rs`: heading sections, nested headings, no-heading notes, code fences, inline code,
  emails, escaped tags, multiple tags, `@build(name=x)`, job id stability across body edits.
- `opencode.rs`: classifier against fixture JSONL/stderr for limit/auth/model/ok/error.
- `config.rs`/`state.rs`: defaults, round-trip, merge of user flags.
- `runner.rs`: end-to-end with `JOTIT_OPENCODE_BIN` fake script + temp data dir: fallback from
  limited model to next model, session continuation, result.json handling, timeout, `--dry-run`.
  Git/gh steps behind a trait so tests use a fake (no network).
- `launchd.rs`: plist rendering snapshot (no launchctl in tests).

Frontend: `npm run build` (tsc) passes. Manual checks listed in the test script.

Manual verification script (delivered at end): builds the worktree app, seeds a test note with
tags into a **temporary** data dir, runs `--agent-run --dry-run`, runs a real job against a tiny
`@research` section, and launches `npm run tauri dev` for UI checks.

## 16. Implementation order (commits)

1. Design doc.
2. `agent::parse` + tests.
3. `agent::config` / `agent::state` + tests.
4. `agent::opencode` spawn + classifier + fixtures.
5. `agent::prompts`, `agent::git`, `agent::runner` + `main.rs` `--agent-run` + dry-run.
6. `agent::launchd` + Tauri commands.
7. Frontend: jobs store, tag pills + hover card.
8. Frontend: `@` autocomplete.
9. Frontend: Queue panel + shortcut.
10. Frontend: Settings section.
11. Markdown polish (typography → code → tables/lists/tasks → links/images → heading markers/HR).
12. README update, test script.

## 17. Risks / open items

- `opencode run --format json` event schema and error surfacing unverified → capture fixtures first.
- opencode permission keys in `opencode.json` need verification for v2.4.3.
- `opencode run` uses the background service by default; under launchd prefer `--standalone` if the
  service is not running. Runner tries default, falls back to `--standalone` on connection error.
- Agents with `--auto` can still do damage inside the workspace or via allowed commands; guardrails
  reduce but do not eliminate risk. Documented in README.
- Mac asleep at 01:00 → runs at next wake (launchd behavior); laptop lid closed on battery may delay.
- `identifier: "test"` makes data dir and plist label generic; out of scope to change here.
