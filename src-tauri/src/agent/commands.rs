//! Tauri commands for the agent UI (design doc 11). All commands are `async` so blocking file,
//! git and process work runs off the main thread.

use std::{
    collections::HashSet,
    fs,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use serde::Serialize;
use tauri::{AppHandle, Manager, Runtime};

use super::{
    agent_dir,
    config::AgentConfig,
    git, launchd, now_secs,
    opencode::{child_path_env, resolve_opencode},
    parse::{AgentTag, TaggedSection},
    runner::{active_runner_pid, resting_status, scan_notes, sync_jobs},
    state::{self, JobState, JobStatus, LastRun, RunRecord},
};

fn data_dir<R: Runtime>(app: &AppHandle<R>) -> Result<PathBuf, String> {
    app.path().app_data_dir().map_err(|e| e.to_string())
}

fn launch_label<R: Runtime>(app: &AppHandle<R>) -> String {
    launchd::label(&app.config().identifier)
}

fn current_exe() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------------------------
// Config

#[tauri::command]
pub async fn agent_get_config<R: Runtime>(app: AppHandle<R>) -> Result<AgentConfig, String> {
    Ok(AgentConfig::load(&agent_dir(&data_dir(&app)?)))
}

#[tauri::command]
pub async fn agent_set_config<R: Runtime>(
    app: AppHandle<R>,
    config: AgentConfig,
) -> Result<AgentConfig, String> {
    let data = data_dir(&app)?;
    let agent = agent_dir(&data);
    let mut config = config;
    config.validate()?;
    let label = launch_label(&app);
    if config.enabled {
        let exe = current_exe()?;
        launchd::install(&label, &exe, &data, &agent, &config)?;
        config.executable_path = Some(exe.display().to_string());
    } else {
        launchd::uninstall(&label)?;
    }
    config.save(&agent)?;
    Ok(config)
}

/// Called during app setup: keep the LaunchAgent pointing at the current executable.
pub fn sync_launch_agent<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    let data = data_dir(app)?;
    let agent = agent_dir(&data);
    let config = AgentConfig::load(&agent);
    let label = launch_label(app);
    if !config.enabled {
        return Ok(());
    }
    let exe = current_exe()?;
    if launchd::installed_executable(&label).as_deref() != Some(&*exe.display().to_string()) {
        launchd::install(&label, &exe, &data, &agent, &config)?;
        let mut config = config;
        config.executable_path = Some(exe.display().to_string());
        config.save(&agent)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Jobs

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobView {
    job_id: String,
    tag: AgentTag,
    note_id: String,
    note_title: Option<String>,
    heading_path: Vec<String>,
    heading_line: Option<usize>,
    occurrence: Option<usize>,
    status: JobStatus,
    in_note: bool,
    edited_since_last_run: bool,
    rerun_requested: bool,
    run_now_requested: bool,
    skipped: bool,
    cancel_requested: bool,
    first_seen_at: u64,
    workspace: Option<String>,
    run_count: usize,
    last_run: Option<RunRecord>,
}

fn view(job: Option<&JobState>, section: Option<&TaggedSection>) -> Option<JobView> {
    let (job_id, tag, note_id, heading_path) = match (job, section) {
        (_, Some(s)) => (s.job_id.clone(), s.tag, s.note_id.clone(), s.heading_path.clone()),
        (Some(j), None) => (j.job_id.clone(), j.tag, j.note_id.clone(), j.heading_path.clone()),
        (None, None) => return None,
    };
    let last_run = job.and_then(|j| j.last_run().cloned());
    let status = match (job, section) {
        (None, _) => JobStatus::Pending,
        (Some(_), None) => JobStatus::Orphaned,
        (Some(j), Some(_)) if j.status == JobStatus::Orphaned => {
            if j.skipped {
                JobStatus::Skipped
            } else {
                resting_status(j)
            }
        }
        (Some(j), Some(_)) => j.status,
    };
    Some(JobView {
        job_id,
        tag,
        note_id,
        note_title: section.map(|s| s.note_title.clone()),
        heading_path,
        heading_line: section.map(|s| s.heading_line),
        occurrence: section.map(|s| s.occurrence),
        status,
        in_note: section.is_some(),
        edited_since_last_run: match (&last_run, section) {
            (Some(r), Some(s)) => r.content_hash != s.content_hash,
            _ => false,
        },
        rerun_requested: job.map(|j| j.rerun_requested).unwrap_or(false),
        run_now_requested: job.map(|j| j.run_now_requested).unwrap_or(false),
        skipped: job.map(|j| j.skipped).unwrap_or(false),
        cancel_requested: job.map(|j| j.cancel_requested).unwrap_or(false),
        first_seen_at: job.map(|j| j.first_seen_at).unwrap_or_else(now_secs),
        workspace: job.and_then(|j| j.workspace.clone()),
        run_count: job.map(|j| j.runs.len()).unwrap_or(0),
        last_run,
    })
}

/// Read-only merge of the current notes with state (does not write state).
#[tauri::command]
pub async fn agent_list_jobs<R: Runtime>(app: AppHandle<R>) -> Result<Vec<JobView>, String> {
    let data = data_dir(&app)?;
    let sections = scan_notes(&data);
    let st = state::load_state(&agent_dir(&data));
    let mut seen = HashSet::new();
    let mut out: Vec<JobView> = Vec::new();
    for s in &sections {
        seen.insert(s.job_id.clone());
        out.extend(view(st.jobs.get(&s.job_id), Some(s)));
    }
    for job in st.jobs.values() {
        if !seen.contains(&job.job_id) {
            out.extend(view(Some(job), None));
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentStatus {
    running: bool,
    current_job_id: Option<String>,
    last_run: Option<LastRun>,
    launch_agent_installed: bool,
    installed_executable: Option<String>,
    executable_path: String,
    is_dev_build: bool,
    opencode_path: Option<String>,
    gh_authenticated: bool,
    agent_directory: String,
}

#[tauri::command]
pub async fn agent_get_status<R: Runtime>(app: AppHandle<R>) -> Result<AgentStatus, String> {
    let data = data_dir(&app)?;
    let agent = agent_dir(&data);
    let config = AgentConfig::load(&agent);
    let st = state::load_state(&agent);
    let running = active_runner_pid(&agent).is_some();
    let exe = current_exe()?.display().to_string();
    let label = launch_label(&app);
    Ok(AgentStatus {
        running,
        current_job_id: if running {
            st.last_run.as_ref().and_then(|r| r.current_job_id.clone())
        } else {
            None
        },
        last_run: st.last_run,
        launch_agent_installed: launchd::installed(&label),
        installed_executable: launchd::installed_executable(&label),
        is_dev_build: exe.contains("/target/debug/") || exe.contains("/target/release/"),
        executable_path: exe,
        opencode_path: resolve_opencode(&config).map(|p| p.display().to_string()),
        gh_authenticated: git::gh_authenticated(),
        agent_directory: agent.display().to_string(),
    })
}

/// Make sure every tagged section has a state entry before mutating flags on it.
fn with_job<T>(
    data: &Path,
    job_id: &str,
    f: impl FnOnce(&mut JobState) -> T,
) -> Result<T, String> {
    let sections = scan_notes(data);
    state::update_state(&agent_dir(data), |st| {
        sync_jobs(st, &sections, now_secs());
        st.jobs
            .get_mut(job_id)
            .map(f)
            .ok_or_else(|| format!("Unknown job {job_id}"))
    })?
}

fn spawn_runner(data: &Path, job: Option<&str>) -> Result<(), String> {
    let agent = agent_dir(data);
    fs::create_dir_all(&agent).map_err(|e| e.to_string())?;
    let log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(agent.join("manual.log"))
        .map_err(|e| e.to_string())?;
    let mut cmd = Command::new(current_exe()?);
    cmd.args(["--agent-run", "--data-dir"])
        .arg(data)
        .args(["--trigger", "manual"]);
    if let Some(id) = job {
        cmd.args(["--job", id]);
    }
    let mut child = cmd
        .env("PATH", child_path_env())
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone().map_err(|e| e.to_string())?))
        .stderr(Stdio::from(log))
        .process_group(0)
        .spawn()
        .map_err(|e| format!("Failed to start runner: {e}"))?;
    // Reap the child so it does not linger as a zombie.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[tauri::command]
pub async fn agent_run_now<R: Runtime>(
    app: AppHandle<R>,
    job_id: Option<String>,
) -> Result<(), String> {
    let data = data_dir(&app)?;
    match &job_id {
        Some(id) => with_job(&data, id, |j| {
            j.run_now_requested = true;
            if !matches!(j.status, JobStatus::Pending) {
                j.rerun_requested = true;
            }
        })?,
        None => {
            let sections = scan_notes(&data);
            state::update_state(&agent_dir(&data), |st| {
                sync_jobs(st, &sections, now_secs());
                for j in st.jobs.values_mut() {
                    if !j.skipped && (j.status == JobStatus::Pending || j.rerun_requested) {
                        j.run_now_requested = true;
                    }
                }
            })?
        }
    }
    spawn_runner(&data, job_id.as_deref())
}

#[tauri::command]
pub async fn agent_rerun<R: Runtime>(
    app: AppHandle<R>,
    job_id: String,
    run_now: bool,
) -> Result<(), String> {
    let data = data_dir(&app)?;
    with_job(&data, &job_id, |j| {
        j.rerun_requested = true;
        j.skipped = false;
        if j.status == JobStatus::Skipped {
            j.status = resting_status(j);
        }
        if run_now {
            j.run_now_requested = true;
        }
    })?;
    if run_now {
        spawn_runner(&data, Some(&job_id))?;
    }
    Ok(())
}

#[tauri::command]
pub async fn agent_skip<R: Runtime>(
    app: AppHandle<R>,
    job_id: String,
    skipped: bool,
) -> Result<(), String> {
    let data = data_dir(&app)?;
    with_job(&data, &job_id, |j| {
        j.skipped = skipped;
        if j.status != JobStatus::Running {
            j.status = if skipped {
                JobStatus::Skipped
            } else {
                resting_status(j)
            };
        }
        if skipped {
            j.rerun_requested = false;
            j.run_now_requested = false;
        }
    })
}

#[tauri::command]
pub async fn agent_cancel<R: Runtime>(app: AppHandle<R>, job_id: String) -> Result<(), String> {
    let data = data_dir(&app)?;
    with_job(&data, &job_id, |j| {
        if j.status == JobStatus::Running {
            j.cancel_requested = true;
        }
        j.run_now_requested = false;
        j.rerun_requested = false;
    })
}

fn find_job(data: &Path, job_id: &str) -> Result<JobState, String> {
    state::load_state(&agent_dir(data))
        .jobs
        .remove(job_id)
        .ok_or_else(|| format!("Unknown job {job_id}"))
}

fn find_run<'a>(job: &'a JobState, run_id: Option<&str>) -> Result<&'a RunRecord, String> {
    match run_id {
        Some(id) => job.runs.iter().find(|r| r.run_id == id),
        None => job.runs.last(),
    }
    .ok_or_else(|| "No run found".to_string())
}

#[tauri::command]
pub async fn agent_read_report<R: Runtime>(
    app: AppHandle<R>,
    job_id: String,
    run_id: Option<String>,
) -> Result<String, String> {
    let data = data_dir(&app)?;
    let job = find_job(&data, &job_id)?;
    let run = find_run(&job, run_id.as_deref())?;
    let path = run.report_path.as_deref().ok_or("This run has no report")?;
    let path = PathBuf::from(path);
    if !path.starts_with(agent_dir(&data)) {
        return Err("Report path is outside the agent directory".into());
    }
    fs::read_to_string(path).map_err(|e| e.to_string())
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationPreview {
    workspace: String,
    readme: Option<String>,
    install_script: Option<String>,
}

fn automation_workspace(data: &Path, job_id: &str) -> Result<PathBuf, String> {
    let job = find_job(data, job_id)?;
    if job.tag != AgentTag::Automate {
        return Err("Only @automate jobs can be activated".into());
    }
    job.workspace
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .ok_or_else(|| "Automation workspace not found".into())
}

#[tauri::command]
pub async fn agent_automation_preview<R: Runtime>(
    app: AppHandle<R>,
    job_id: String,
) -> Result<AutomationPreview, String> {
    let ws = automation_workspace(&data_dir(&app)?, &job_id)?;
    Ok(AutomationPreview {
        workspace: ws.display().to_string(),
        readme: fs::read_to_string(ws.join("README.md")).ok(),
        install_script: fs::read_to_string(ws.join("install.sh")).ok(),
    })
}

#[tauri::command]
pub async fn agent_activate_automation<R: Runtime>(
    app: AppHandle<R>,
    job_id: String,
) -> Result<String, String> {
    let ws = automation_workspace(&data_dir(&app)?, &job_id)?;
    if !ws.join("install.sh").is_file() {
        return Err("install.sh not found in the automation workspace".into());
    }
    let out = Command::new("/bin/bash")
        .arg("install.sh")
        .current_dir(&ws)
        .env("PATH", child_path_env())
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if out.status.success() {
        Ok(text)
    } else {
        Err(format!("install.sh failed ({}):\n{text}", out.status))
    }
}

#[tauri::command]
pub async fn agent_list_models<R: Runtime>(app: AppHandle<R>) -> Result<Vec<String>, String> {
    let config = AgentConfig::load(&agent_dir(&data_dir(&app)?));
    let bin = resolve_opencode(&config).ok_or("opencode not found")?;
    let out = Command::new(bin)
        .arg("models")
        .env("PATH", child_path_env())
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        // Model ids are `provider/model`; skip banners and warnings.
        .filter(|l| l.contains('/') && !l.starts_with(|c: char| c.is_whitespace()))
        .map(str::to_string)
        .collect())
}

/// Open/reveal something belonging to a job. Paths come from state, never from the UI.
#[tauri::command]
pub async fn agent_open_path<R: Runtime>(
    app: AppHandle<R>,
    job_id: Option<String>,
    kind: String,
) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let data = data_dir(&app)?;
    let opener = app.opener();
    if kind == "agentDir" {
        let dir = agent_dir(&data);
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        return opener
            .open_path(dir.display().to_string(), None::<&str>)
            .map_err(|e| e.to_string());
    }
    let job = find_job(&data, job_id.as_deref().ok_or("jobId is required")?)?;
    let run = job.runs.last();
    let err = |what: &str| format!("No {what} for this job");
    match kind.as_str() {
        "workspace" => {
            let ws = job
                .workspace
                .clone()
                .or_else(|| run.and_then(|r| r.workspace.clone()))
                .ok_or_else(|| err("workspace"))?;
            opener
                .open_path(ws, None::<&str>)
                .map_err(|e| e.to_string())
        }
        "log" => {
            let log = run.and_then(|r| r.log_path.clone()).ok_or_else(|| err("log"))?;
            opener.reveal_item_in_dir(log).map_err(|e| e.to_string())
        }
        "report" => {
            let report = run
                .and_then(|r| r.report_path.clone())
                .ok_or_else(|| err("report"))?;
            opener
                .open_path(report, None::<&str>)
                .map_err(|e| e.to_string())
        }
        "pr" | "repo" => {
            let url = run
                .and_then(|r| {
                    if kind == "pr" {
                        r.pr_url.clone()
                    } else {
                        r.repo_url.clone()
                    }
                })
                .filter(|u| u.starts_with("https://"))
                .ok_or_else(|| err(&kind))?;
            opener.open_url(url, None::<&str>).map_err(|e| e.to_string())
        }
        other => Err(format!("Unknown kind {other}")),
    }
}
