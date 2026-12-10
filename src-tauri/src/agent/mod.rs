//! Agent tags: overnight opencode automation driven by `@build`, `@research`, `@automate` tags in
//! notes. See docs/design/agent-tags-and-markdown-polish.md.

pub mod commands;
pub mod config;
pub mod git;
pub mod launchd;
pub mod opencode;
pub mod parse;
pub mod prompts;
pub mod runner;
pub mod state;

use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

pub const AGENT_DIR: &str = "agent";
pub const NOTES_DIR: &str = "notes";
pub const AGENT_CONFIG_FILE: &str = "config.json";
pub const STATE_FILE: &str = "state.json";
pub const STATE_LOCK_FILE: &str = "state.lock";
pub const RUNNER_LOCK_FILE: &str = "runner.lock";
pub const RUNS_DIR: &str = "runs";

pub fn agent_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(AGENT_DIR)
}

pub fn notes_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(NOTES_DIR)
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
}

/// Write to a unique temp file next to `path`, then rename over it.
pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp-{}-{n}", std::process::id()));
    fs::write(&tmp, bytes).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    fs::rename(&tmp, path).map_err(|e| format!("rename {}: {e}", path.display()))
}
