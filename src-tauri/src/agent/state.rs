//! `agent/state.json`: job + run history shared by the runner and the app (design doc 6.2).
//! Every read-modify-write holds an exclusive flock on `agent/state.lock`.

use std::{collections::BTreeMap, fs, fs::File, os::unix::io::AsRawFd, path::Path};

use serde::{Deserialize, Serialize};

use super::{atomic_write, parse::AgentTag, STATE_FILE, STATE_LOCK_FILE};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Pending,
    Running,
    Done,
    Blocked,
    GaveUp,
    Failed,
    Orphaned,
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelAttempt {
    pub model: String,
    pub outcome: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunRecord {
    pub run_id: String,
    pub started_at: u64,
    #[serde(default)]
    pub finished_at: Option<u64>,
    pub content_hash: String,
    #[serde(default)]
    pub models_tried: Vec<ModelAttempt>,
    #[serde(default)]
    pub model_used: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub status: Option<JobStatus>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub blockers: Vec<String>,
    #[serde(default)]
    pub next_steps: Vec<String>,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub repo_url: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub pr_url: Option<String>,
    #[serde(default)]
    pub report_path: Option<String>,
    #[serde(default)]
    pub log_path: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobState {
    pub job_id: String,
    pub tag: AgentTag,
    pub note_id: String,
    pub heading_path: Vec<String>,
    pub status: JobStatus,
    pub first_seen_at: u64,
    pub last_seen_at: u64,
    #[serde(default)]
    pub rerun_requested: bool,
    #[serde(default)]
    pub run_now_requested: bool,
    #[serde(default)]
    pub skipped: bool,
    #[serde(default)]
    pub cancel_requested: bool,
    /// Owned workspace folder (build/automate), stable across runs.
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub runs: Vec<RunRecord>,
}

impl JobState {
    pub fn last_run(&self) -> Option<&RunRecord> {
        self.runs.last()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastRun {
    pub started_at: u64,
    #[serde(default)]
    pub finished_at: Option<u64>,
    pub trigger: String,
    #[serde(default)]
    pub jobs_run: u32,
    #[serde(default)]
    pub current_job_id: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentState {
    #[serde(default = "one")]
    pub version: u32,
    #[serde(default)]
    pub last_run: Option<LastRun>,
    #[serde(default)]
    pub jobs: BTreeMap<String, JobState>,
}

fn one() -> u32 {
    1
}

impl Default for AgentState {
    fn default() -> Self {
        AgentState {
            version: 1,
            last_run: None,
            jobs: BTreeMap::new(),
        }
    }
}

/// Read without locking (writes are atomic renames, so a reader never sees a torn file).
pub fn load_state(agent_dir: &Path) -> AgentState {
    fs::read_to_string(agent_dir.join(STATE_FILE))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

struct FlockGuard(File);

impl FlockGuard {
    fn acquire(path: &Path) -> Result<Self, String> {
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| format!("open {}: {e}", path.display()))?;
        // SAFETY: valid fd owned by `file` for the guard's lifetime.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
        if rc != 0 {
            return Err(format!("flock failed: {}", std::io::Error::last_os_error()));
        }
        Ok(FlockGuard(file))
    }
}

impl Drop for FlockGuard {
    fn drop(&mut self) {
        // SAFETY: fd still valid; unlocking is best-effort (closing also releases).
        unsafe {
            libc::flock(self.0.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

/// Locked read-modify-write. The closure sees the freshest on-disk state.
pub fn update_state<R>(
    agent_dir: &Path,
    f: impl FnOnce(&mut AgentState) -> R,
) -> Result<R, String> {
    fs::create_dir_all(agent_dir).map_err(|e| e.to_string())?;
    let _guard = FlockGuard::acquire(&agent_dir.join(STATE_LOCK_FILE))?;
    let mut state = load_state(agent_dir);
    let result = f(&mut state);
    let raw = serde_json::to_string_pretty(&state).map_err(|e| e.to_string())?;
    atomic_write(&agent_dir.join(STATE_FILE), raw.as_bytes())?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(id: &str) -> JobState {
        JobState {
            job_id: id.into(),
            tag: AgentTag::Build,
            note_id: "n".into(),
            heading_path: vec!["T".into()],
            status: JobStatus::Pending,
            first_seen_at: 1,
            last_seen_at: 1,
            rerun_requested: false,
            run_now_requested: false,
            skipped: false,
            cancel_requested: false,
            workspace: None,
            runs: vec![],
        }
    }

    #[test]
    fn round_trip_and_status_names() {
        let dir = tempfile::tempdir().unwrap();
        update_state(dir.path(), |s| {
            let mut j = job("a");
            j.status = JobStatus::GaveUp;
            s.jobs.insert("a".into(), j);
        })
        .unwrap();
        let raw = fs::read_to_string(dir.path().join(STATE_FILE)).unwrap();
        assert!(raw.contains("\"gave_up\""));
        assert!(raw.contains("\"cancelRequested\""));
        assert_eq!(load_state(dir.path()).jobs["a"].status, JobStatus::GaveUp);
    }

    #[test]
    fn concurrent_updates_are_not_lost() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let handles: Vec<_> = (0..8)
            .map(|t| {
                let p = path.clone();
                std::thread::spawn(move || {
                    for i in 0..10 {
                        update_state(&p, |s| {
                            let id = format!("{t}-{i}");
                            s.jobs.insert(id.clone(), job(&id));
                        })
                        .unwrap();
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(load_state(&path).jobs.len(), 80);
    }
}
