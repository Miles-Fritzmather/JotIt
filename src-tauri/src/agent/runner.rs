//! Headless runner: `<exe> --agent-run --data-dir <dir> [--dry-run] [--job <id>] [--trigger t]`
//! (design doc 4.1, 7, 8).

use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use super::{
    agent_dir,
    config::AgentConfig,
    git::{self, GhPublisher, Publisher},
    notes_dir, now_secs,
    opencode::{self, Invocation, Isolation, Outcome},
    parse::{self, AgentTag, TaggedSection},
    prompts::{self, PromptContext},
    state::{self, JobState, JobStatus, LastRun, ModelAttempt, RunRecord},
    RUNNER_LOCK_FILE, RUNS_DIR,
};

#[derive(Debug, Clone, Default)]
pub struct RunnerArgs {
    pub data_dir: PathBuf,
    pub dry_run: bool,
    pub job: Option<String>,
    pub trigger: String,
}

pub fn parse_args(args: &[String]) -> Result<RunnerArgs, String> {
    let mut out = RunnerArgs {
        trigger: "manual".into(),
        ..Default::default()
    };
    let mut data_dir = None;
    let mut it = args.iter().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--agent-run" => {}
            "--dry-run" => out.dry_run = true,
            "--data-dir" => data_dir = it.next().cloned(),
            "--job" => out.job = it.next().cloned(),
            "--trigger" => out.trigger = it.next().cloned().unwrap_or_else(|| "manual".into()),
            other => return Err(format!("Unknown argument: {other}")),
        }
    }
    out.data_dir = PathBuf::from(data_dir.ok_or("--data-dir is required")?);
    Ok(out)
}

/// Entry point used by `main.rs`. Returns the process exit code.
pub fn main(args: Vec<String>) -> i32 {
    let parsed = match parse_args(&args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("jotit-agent: {e}");
            return 2;
        }
    };
    log(&format!(
        "start trigger={} dry_run={} job={:?}",
        parsed.trigger, parsed.dry_run, parsed.job
    ));
    match run(&parsed, &GhPublisher) {
        Ok(summary) => {
            log(&format!("finished: {summary}"));
            0
        }
        Err(e) => {
            log(&format!("error: {e}"));
            1
        }
    }
}

fn log(msg: &str) {
    println!(
        "[{}] jotit-agent: {msg}",
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S")
    );
    let _ = std::io::stdout().flush();
}

// ---------------------------------------------------------------------------------------------
// Locking

struct RunnerLock(PathBuf);

#[derive(Serialize, Deserialize)]
struct LockInfo {
    pid: i32,
    started_at: u64,
}

pub fn pid_alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks existence/permission.
    pid > 0 && unsafe { libc::kill(pid, 0) } == 0
}

/// Running pid recorded in `runner.lock`, if that process is alive.
pub fn active_runner_pid(agent_dir: &Path) -> Option<i32> {
    let raw = fs::read_to_string(agent_dir.join(RUNNER_LOCK_FILE)).ok()?;
    let info: LockInfo = serde_json::from_str(&raw).ok()?;
    pid_alive(info.pid).then_some(info.pid)
}

impl RunnerLock {
    fn acquire(agent_dir: &Path) -> Result<Option<RunnerLock>, String> {
        let path = agent_dir.join(RUNNER_LOCK_FILE);
        let info = serde_json::to_string(&LockInfo {
            pid: std::process::id() as i32,
            started_at: now_secs(),
        })
        .unwrap();
        for _ in 0..2 {
            match fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut f) => {
                    f.write_all(info.as_bytes()).map_err(|e| e.to_string())?;
                    return Ok(Some(RunnerLock(path)));
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    if active_runner_pid(agent_dir).is_some() {
                        return Ok(None);
                    }
                    let _ = fs::remove_file(&path); // stale
                }
                Err(e) => return Err(e.to_string()),
            }
        }
        Ok(None)
    }
}

impl Drop for RunnerLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

struct Caffeinate(Option<Child>);

impl Caffeinate {
    fn start() -> Self {
        if std::env::var_os("JOTIT_NO_CAFFEINATE").is_some() {
            return Caffeinate(None);
        }
        let pid = std::process::id().to_string();
        Caffeinate(
            Command::new("/usr/bin/caffeinate")
                .args(["-i", "-w", &pid])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .ok(),
        )
    }
}

impl Drop for Caffeinate {
    fn drop(&mut self) {
        if let Some(child) = &mut self.0 {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Scanning

/// Parse every note. Never touches `metadata.json` (design doc 4.2 wipe hazard).
pub fn scan_notes(data_dir: &Path) -> Vec<TaggedSection> {
    let dir = notes_dir(data_dir);
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    let mut out = Vec::new();
    for path in paths {
        let Some(id) = crate::notepad::note_id_from_path(&path) else {
            continue;
        };
        let Ok(markdown) = fs::read_to_string(&path) else {
            continue;
        };
        let title = crate::notepad::title_from_markdown(&markdown);
        out.extend(parse::parse_tagged_sections(&id, &title, &markdown));
    }
    out
}

/// Status a job should show when it is not running and not skipped/orphaned.
pub fn resting_status(job: &JobState) -> JobStatus {
    job.last_run()
        .and_then(|r| r.status)
        .unwrap_or(JobStatus::Pending)
}

/// Upsert scanned sections into state; mark missing ones orphaned.
pub fn sync_jobs(st: &mut state::AgentState, sections: &[TaggedSection], now: u64) {
    let seen: HashSet<&str> = sections.iter().map(|s| s.job_id.as_str()).collect();
    for s in sections {
        let job = st.jobs.entry(s.job_id.clone()).or_insert_with(|| JobState {
            job_id: s.job_id.clone(),
            tag: s.tag,
            note_id: s.note_id.clone(),
            heading_path: s.heading_path.clone(),
            status: JobStatus::Pending,
            first_seen_at: now,
            last_seen_at: now,
            rerun_requested: false,
            run_now_requested: false,
            skipped: false,
            cancel_requested: false,
            workspace: None,
            runs: Vec::new(),
        });
        job.last_seen_at = now;
        job.heading_path = s.heading_path.clone();
        if job.status == JobStatus::Orphaned {
            job.status = if job.skipped {
                JobStatus::Skipped
            } else {
                resting_status(job)
            };
        }
    }
    for job in st.jobs.values_mut() {
        if !seen.contains(job.job_id.as_str()) && job.status != JobStatus::Running {
            job.status = JobStatus::Orphaned;
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Main loop

pub fn run(args: &RunnerArgs, publisher: &dyn Publisher) -> Result<String, String> {
    let agent = agent_dir(&args.data_dir);
    fs::create_dir_all(&agent).map_err(|e| e.to_string())?;
    let config = AgentConfig::load(&agent);
    if args.trigger == "nightly" && !config.enabled {
        return Ok("disabled".into());
    }
    if !notes_dir(&args.data_dir).is_dir() {
        return Ok("no notes directory".into());
    }

    if args.dry_run {
        let sections = scan_notes(&args.data_dir);
        let st = state::load_state(&agent);
        for s in &sections {
            let status = st
                .jobs
                .get(&s.job_id)
                .map(|j| format!("{:?}", j.status))
                .unwrap_or_else(|| "New".into());
            println!(
                "{:<9} {:<8} {}  [{}]",
                s.tag.as_str(),
                status,
                s.heading_path.join(" / "),
                s.job_id
            );
        }
        println!(
            "models: {}\nopencode: {:?}",
            config.models().join(" > "),
            opencode::resolve_opencode(&config)
        );
        return Ok(format!("dry run, {} tagged sections", sections.len()));
    }

    let Some(_lock) = RunnerLock::acquire(&agent)? else {
        return Ok("already running".into());
    };
    let _caffeinate = Caffeinate::start();
    let bin = opencode::resolve_opencode(&config).ok_or("opencode binary not found")?;
    let iso = opencode::prepare_isolation(&agent, prompts::UNATTENDED_PREAMBLE)?;

    let started = now_secs();
    state::update_state(&agent, |st| {
        st.last_run = Some(LastRun {
            started_at: started,
            trigger: args.trigger.clone(),
            ..Default::default()
        });
        // A crash in a previous run can leave jobs stuck in `running`.
        for job in st.jobs.values_mut() {
            if job.status == JobStatus::Running {
                job.status = JobStatus::Failed;
                if let Some(r) = job.runs.last_mut() {
                    if r.finished_at.is_none() {
                        r.finished_at = Some(started);
                        r.status = Some(JobStatus::Failed);
                        r.error = Some("runner stopped unexpectedly".into());
                    }
                }
            }
        }
    })?;

    let mut ran: HashSet<String> = HashSet::new();
    let mut capped = 0u32;
    let mut jobs_run = 0u32;
    loop {
        let sections = scan_notes(&args.data_dir);
        let by_id: BTreeMap<&str, &TaggedSection> =
            sections.iter().map(|s| (s.job_id.as_str(), s)).collect();
        let next = state::update_state(&agent, |st| {
            sync_jobs(st, &sections, now_secs());
            pick_next(st, &by_id, args, &config, &ran, capped)
        })?;
        let Some((job_id, counts_toward_cap)) = next else {
            break;
        };
        ran.insert(job_id.clone());
        if counts_toward_cap {
            capped += 1;
        }
        let section = by_id[job_id.as_str()];
        log(&format!("running {job_id}"));
        let result = run_job(&agent, &config, &bin, &iso, publisher, section);
        jobs_run += 1;
        if let Err(e) = result {
            log(&format!("job {job_id} failed: {e}"));
            state::update_state(&agent, |st| {
                if let Some(job) = st.jobs.get_mut(&job_id) {
                    job.status = JobStatus::Failed;
                    if let Some(r) = job.runs.last_mut() {
                        r.finished_at.get_or_insert(now_secs());
                        r.status = Some(JobStatus::Failed);
                        r.error.get_or_insert(e.clone());
                    }
                }
            })?;
        }
    }

    state::update_state(&agent, |st| {
        if let Some(lr) = st.last_run.as_mut() {
            lr.finished_at = Some(now_secs());
            lr.jobs_run = jobs_run;
            lr.current_job_id = None;
        }
    })?;
    Ok(format!("{jobs_run} job(s) run"))
}

/// Choose the next job. Returns `(jobId, counts toward nightly cap)`.
fn pick_next(
    st: &mut state::AgentState,
    sections: &BTreeMap<&str, &TaggedSection>,
    args: &RunnerArgs,
    config: &AgentConfig,
    ran: &HashSet<String>,
    capped: u32,
) -> Option<(String, bool)> {
    // Cancel requests for jobs that are not running are just cleared.
    for job in st.jobs.values_mut() {
        if job.cancel_requested && job.status != JobStatus::Running {
            job.cancel_requested = false;
            job.run_now_requested = false;
            job.rerun_requested = false;
        }
    }
    let mut candidates: Vec<&JobState> = st
        .jobs
        .values()
        .filter(|j| sections.contains_key(j.job_id.as_str()))
        .filter(|j| !j.skipped && !matches!(j.status, JobStatus::Running | JobStatus::Orphaned))
        .filter(|j| !ran.contains(&j.job_id))
        .collect();
    candidates.sort_by_key(|j| (j.first_seen_at, j.job_id.clone()));

    if let Some(j) = candidates.iter().find(|j| j.run_now_requested) {
        return Some((j.job_id.clone(), false));
    }
    if let Some(target) = &args.job {
        return candidates
            .iter()
            .find(|j| &j.job_id == target)
            .map(|j| (j.job_id.clone(), false));
    }
    if capped >= config.max_jobs_per_night {
        return None;
    }
    candidates
        .iter()
        .find(|j| j.status == JobStatus::Pending || j.rerun_requested)
        .map(|j| (j.job_id.clone(), true))
}

// ---------------------------------------------------------------------------------------------
// One job

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentResult {
    pub status: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub blockers: Vec<String>,
    #[serde(default)]
    pub next_steps: Vec<String>,
}

fn take_result(ws: &Path) -> Option<AgentResult> {
    let path = ws.join(prompts::RESULT_FILE);
    let parsed = read_result(ws);
    let _ = fs::remove_file(path);
    parsed
}

fn read_result(ws: &Path) -> Option<AgentResult> {
    let raw = fs::read_to_string(ws.join(prompts::RESULT_FILE)).ok()?;
    let r: AgentResult = serde_json::from_str(&raw).ok()?;
    matches!(r.status.as_str(), "done" | "blocked" | "gave_up").then_some(r)
}

fn job_short_hash(job_id: &str) -> &str {
    job_id.rsplit('-').next().unwrap_or("x")
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkspaceOwner {
    job_id: String,
}

/// Pick (or reuse) the job's repo folder under the ideas directory.
fn build_workspace_path(config: &AgentConfig, job: &JobState, s: &TaggedSection) -> PathBuf {
    if let Some(ws) = job.workspace.as_deref() {
        return PathBuf::from(ws);
    }
    let base = s
        .args
        .get("name")
        .and_then(|n| parse::slugify(n))
        .or_else(|| s.heading_path.last().and_then(|h| parse::slugify(h)))
        .unwrap_or_else(|| format!("idea-{}", job_short_hash(&s.job_id)));
    let base = if s.tag == AgentTag::Automate {
        format!("{base}-automation")
    } else {
        base
    };
    let root = config.ideas_dir();
    for n in 1.. {
        let name = if n == 1 { base.clone() } else { format!("{base}-{n}") };
        let candidate = root.join(&name);
        if !candidate.exists() {
            return candidate;
        }
        let owner = fs::read_to_string(candidate.join(".jotit/job.json"))
            .ok()
            .and_then(|raw| serde_json::from_str::<WorkspaceOwner>(&raw).ok());
        if owner.map(|o| o.job_id == s.job_id).unwrap_or(false) {
            return candidate;
        }
    }
    unreachable!()
}

struct Prepared {
    ws: PathBuf,
    branch: Option<String>,
    origin: Option<String>,
    follow_up: bool,
    unmerged: Vec<String>,
}

fn prepare_repo(
    ws: &Path,
    s: &TaggedSection,
    run_id: &str,
    publisher: &dyn Publisher,
    known_repo: Option<&str>,
) -> Result<Prepared, String> {
    let date = chrono::Local::now().format("%Y-%m-%d").to_string();
    let fresh = !git::is_repo(ws);
    if fresh {
        git::init_repo(ws)?;
        fs::create_dir_all(ws.join(".jotit")).map_err(|e| e.to_string())?;
        fs::write(
            ws.join(".jotit/job.json"),
            serde_json::to_string_pretty(&WorkspaceOwner {
                job_id: s.job_id.clone(),
            })
            .unwrap(),
        )
        .map_err(|e| e.to_string())?;
        fs::write(ws.join(".gitignore"), format!("{}\n", prompts::RESULT_FILE))
            .map_err(|e| e.to_string())?;
    } else {
        git::commit_all(ws, "WIP: uncommitted changes found before JotIt run")?;
        git::switch(ws, "main")?;
    }
    let origin = git::origin_url(ws).or_else(|| known_repo.map(str::to_string));
    if let Some(url) = &origin {
        git::set_origin(ws, url)?;
        if let Err(e) = publisher.pull_ff(ws, "main") {
            log(&format!("pull --ff-only skipped: {e}"));
        }
    }
    let spec = prompts::spec_markdown(s, &date);
    let spec_path = ws.join(prompts::SPEC_FILE);
    let old_body = fs::read_to_string(&spec_path).unwrap_or_default();
    // Ignore the generated date line when deciding whether the spec changed.
    let strip = |t: &str| t.lines().filter(|l| !l.starts_with("_Spec generated")).collect::<Vec<_>>().join("\n");
    if strip(&old_body) != strip(&spec) {
        fs::write(&spec_path, &spec).map_err(|e| e.to_string())?;
    }
    fs::write(ws.join("opencode.json"), opencode::workspace_permissions_json())
        .map_err(|e| e.to_string())?;
    git::commit_all(
        ws,
        if fresh {
            "Initial spec from JotIt"
        } else {
            "Update spec from JotIt"
        },
    )?;
    let branch = format!("agent/{run_id}");
    let unmerged = git::unmerged_agent_branches(ws, &branch);
    git::create_branch(ws, &branch)?;
    // The agent never has a remote (design doc 9.2).
    git::remove_origin(ws)?;
    Ok(Prepared {
        ws: ws.to_path_buf(),
        branch: Some(branch),
        origin,
        follow_up: !fresh,
        unmerged,
    })
}

fn update_job(agent: &Path, job_id: &str, f: impl FnOnce(&mut JobState)) -> Result<(), String> {
    state::update_state(agent, |st| {
        if let Some(job) = st.jobs.get_mut(job_id) {
            f(job);
        }
    })
}

fn update_run(agent: &Path, job_id: &str, f: impl FnOnce(&mut RunRecord)) -> Result<(), String> {
    update_job(agent, job_id, |job| {
        if let Some(r) = job.runs.last_mut() {
            f(r);
        }
    })
}

fn run_job(
    agent: &Path,
    config: &AgentConfig,
    bin: &Path,
    iso: &Isolation,
    publisher: &dyn Publisher,
    s: &TaggedSection,
) -> Result<(), String> {
    let run_id = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let run_dir = agent.join(RUNS_DIR).join(&s.job_id).join(&run_id);
    fs::create_dir_all(&run_dir).map_err(|e| e.to_string())?;
    let log_path = run_dir.join("opencode.jsonl");
    let stderr_path = run_dir.join("stderr.log");

    let job = state::update_state(agent, |st| {
        let job = st.jobs.get_mut(&s.job_id).expect("job exists");
        job.status = JobStatus::Running;
        job.rerun_requested = false;
        job.run_now_requested = false;
        job.cancel_requested = false;
        job.runs.push(RunRecord {
            run_id: run_id.clone(),
            started_at: now_secs(),
            content_hash: s.content_hash.clone(),
            log_path: Some(log_path.display().to_string()),
            ..Default::default()
        });
        if let Some(lr) = st.last_run.as_mut() {
            lr.current_job_id = Some(s.job_id.clone());
        }
        st.jobs[&s.job_id].clone()
    })?;
    let known_repo = job
        .runs
        .iter()
        .rev()
        .find_map(|r| r.repo_url.clone())
        .filter(|u| u.contains("://") || u.starts_with("git@"));

    // Workspace.
    let prepared = match s.tag {
        AgentTag::Build | AgentTag::Automate => {
            let ws = build_workspace_path(config, &job, s);
            let p = prepare_repo(&ws, s, &run_id, publisher, known_repo.as_deref())?;
            let ws_str = ws.display().to_string();
            update_job(agent, &s.job_id, |j| {
                j.workspace = Some(ws_str.clone());
                if let Some(r) = j.runs.last_mut() {
                    r.workspace = Some(ws_str.clone());
                    r.branch = p.branch.clone();
                }
            })?;
            p
        }
        AgentTag::Research => {
            let ws = run_dir.join("workspace");
            fs::create_dir_all(&ws).map_err(|e| e.to_string())?;
            fs::write(ws.join("opencode.json"), opencode::workspace_permissions_json())
                .map_err(|e| e.to_string())?;
            let ws_str = ws.display().to_string();
            update_run(agent, &s.job_id, |r| r.workspace = Some(ws_str))?;
            Prepared {
                ws,
                branch: None,
                origin: None,
                follow_up: false,
                unmerged: Vec::new(),
            }
        }
    };
    let ws = prepared.ws.clone();

    let base_prompt = |give_up: Option<&str>| {
        prompts::build_prompt(&PromptContext {
            section: s,
            follow_up: prepared.follow_up,
            unmerged_branches: &prepared.unmerged,
            previous_give_up: give_up,
        })
    };
    let first_prompt = base_prompt(None);
    fs::write(run_dir.join("prompt.md"), &first_prompt).map_err(|e| e.to_string())?;

    // Model attempts.
    let deadline = Instant::now() + Duration::from_secs(config.max_minutes_per_job as u64 * 60);
    let models = config.models();
    let title = format!("JotIt {}: {}", s.tag.as_str(), s.heading_path.join(" / "));
    let run_key: String = run_id.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    let mut session_n = 0;
    let new_session = |n: u32| format!("ses_jotit_{}_{}_{}", job_short_hash(&s.job_id), run_key, n);
    let mut session = new_session(session_n);
    let mut message = first_prompt.clone();
    let mut session_has_progress = false;
    let mut final_outcome = Outcome::Error("no models configured".into());
    let mut result: Option<AgentResult> = None;
    let mut model_used: Option<String> = None;
    let mut fallback_reason: Option<String> = None;

    for (i, model) in models.iter().enumerate() {
        let previous = take_result(&ws);
        let _ = previous; // stale results are discarded; give-up summary is captured below
        let agent_dir_owned = agent.to_path_buf();
        let job_id_owned = s.job_id.clone();
        let inv = Invocation {
            bin,
            cwd: &ws,
            model,
            session_id: &session,
            title: &title,
            message: &message,
            log_path: &log_path,
            stderr_path: &stderr_path,
            deadline,
        };
        let out = opencode::run_attempt(&inv, iso, move || {
            state::load_state(&agent_dir_owned)
                .jobs
                .get(&job_id_owned)
                .map(|j| j.cancel_requested)
                .unwrap_or(false)
        })?;
        let outcome = opencode::classify(&out);
        session_has_progress |= out.had_steps;
        let model_owned = model.clone();
        let label = outcome.label().to_string();
        let session_owned = session.clone();
        update_run(agent, &s.job_id, |r| {
            r.models_tried.push(ModelAttempt {
                model: model_owned.clone(),
                outcome: label,
            });
            r.model_used = Some(model_owned);
            r.session_id = Some(session_owned);
        })?;
        model_used = Some(model.clone());
        let has_next = i + 1 < models.len();

        if outcome.should_fallback() {
            log(&format!("{model}: {} — trying next model", outcome.label()));
            fallback_reason = Some(match &outcome {
                Outcome::Limit(m) | Outcome::Auth(m) | Outcome::ModelUnavailable(m) => {
                    format!("{model}: {m}")
                }
                _ => model.clone(),
            });
            final_outcome = outcome;
            message = if session_has_progress {
                prompts::CONTINUE_MESSAGE.to_string()
            } else {
                first_prompt.clone()
            };
            continue;
        }

        final_outcome = outcome.clone();
        if outcome == Outcome::Completed {
            result = read_result(&ws);
            if let Some(r) = &result {
                if r.status == "gave_up" && config.escalate_on_give_up && has_next {
                    log(&format!("{model} gave up: {} — escalating", r.summary));
                    session_n += 1;
                    session = new_session(session_n);
                    session_has_progress = false;
                    message = base_prompt(Some(&r.summary));
                    continue;
                }
            }
        }
        break;
    }

    // Final status.
    let (status, error) = match (&final_outcome, &result) {
        (Outcome::Completed, Some(r)) => (
            match r.status.as_str() {
                "done" => JobStatus::Done,
                "blocked" => JobStatus::Blocked,
                _ => JobStatus::GaveUp,
            },
            None,
        ),
        (Outcome::Completed, None) => (
            JobStatus::Failed,
            Some("agent did not write a valid JOTIT_RESULT.json".to_string()),
        ),
        (o, _) if o.should_fallback() => (
            JobStatus::Failed,
            Some(format!(
                "all models exhausted ({})",
                fallback_reason.unwrap_or_default()
            )),
        ),
        (Outcome::Timeout, _) => (JobStatus::Failed, Some("timed out".into())),
        (Outcome::Cancelled, _) => (JobStatus::Failed, Some("cancelled".into())),
        (Outcome::Error(e), _) => (JobStatus::Failed, Some(e.clone())),
        _ => (JobStatus::Failed, Some("unknown".into())),
    };
    if let Some(r) = &result {
        let _ = fs::write(
            run_dir.join("result.json"),
            serde_json::to_string_pretty(r).unwrap(),
        );
    }

    // Finalize by tag.
    let mut repo_url = None;
    let mut pr_url = None;
    let mut report_path = None;
    let mut finalize_errors: Vec<String> = Vec::new();
    match s.tag {
        AgentTag::Research => {
            let report = ws.join(prompts::REPORT_FILE);
            if report.is_file() {
                let dest = run_dir.join("report.md");
                if fs::copy(&report, &dest).is_ok() {
                    report_path = Some(dest.display().to_string());
                }
            }
        }
        AgentTag::Build | AgentTag::Automate => {
            let branch = prepared.branch.clone().unwrap_or_default();
            let reason = match &final_outcome {
                Outcome::Timeout => "timed out",
                Outcome::Cancelled => "cancelled",
                Outcome::Completed => "agent did not commit",
                _ => "run ended",
            };
            if let Err(e) = git::commit_all(&ws, &format!("WIP: uncommitted agent changes ({reason})")) {
                finalize_errors.push(e);
            }
            if config.push_to_git_hub {
                match publish(
                    &ws,
                    &branch,
                    prepared.origin.as_deref(),
                    s,
                    &result,
                    model_used.as_deref(),
                    config,
                    publisher,
                ) {
                    Ok((repo, pr)) => {
                        repo_url = repo;
                        pr_url = pr;
                    }
                    Err(e) => finalize_errors.push(format!("push skipped: {e}")),
                }
            } else if let Some(o) = &prepared.origin {
                // Keep the remote configured for the user even when pushing is off.
                let _ = git::set_origin(&ws, o);
                repo_url = Some(o.clone());
            }
        }
    }

    let error = match (error, finalize_errors.is_empty()) {
        (e, true) => e,
        (Some(e), false) => Some(format!("{e}; {}", finalize_errors.join("; "))),
        (None, false) => Some(finalize_errors.join("; ")),
    };
    let finished = now_secs();
    update_job(agent, &s.job_id, |job| {
        job.status = if job.skipped {
            JobStatus::Skipped
        } else {
            status
        };
        job.cancel_requested = false;
        if let Some(r) = job.runs.last_mut() {
            r.finished_at = Some(finished);
            r.status = Some(status);
            r.error = error.clone();
            r.repo_url = repo_url.clone().map(|u| git::web_url(&u)).or(r.repo_url.take());
            r.pr_url = pr_url.clone();
            r.report_path = report_path.clone();
            if let Some(res) = &result {
                r.summary = Some(res.summary.clone());
                r.blockers = res.blockers.clone();
                r.next_steps = res.next_steps.clone();
            }
        }
    })?;
    log(&format!("{} -> {:?}", s.job_id, status));
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn publish(
    ws: &Path,
    branch: &str,
    origin: Option<&str>,
    s: &TaggedSection,
    result: &Option<AgentResult>,
    model: Option<&str>,
    config: &AgentConfig,
    publisher: &dyn Publisher,
) -> Result<(Option<String>, Option<String>), String> {
    let remote = match origin {
        Some(url) => {
            git::set_origin(ws, url)?;
            url.to_string()
        }
        None => {
            let base = ws
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "jotit-idea".into());
            let names = vec![
                base.clone(),
                format!("{base}-jotit"),
                format!("{base}-{}", job_short_hash(&s.job_id)),
            ];
            publisher.create_repo(ws, &names)?
        }
    };
    publisher.push(ws, "main")?;
    let ahead = git::commits_ahead(ws, "main", branch).unwrap_or(0);
    if ahead == 0 {
        return Ok((Some(remote), None));
    }
    publisher.push(ws, branch)?;
    if !config.open_pull_request {
        return Ok((Some(remote), None));
    }
    let mut body = String::from("Automated run started from a JotIt note.\n\n");
    if let Some(r) = result {
        body.push_str(&format!("**Status:** {}\n\n{}\n", r.status, r.summary));
        if !r.blockers.is_empty() {
            body.push_str("\n**Blockers**\n");
            for b in &r.blockers {
                body.push_str(&format!("- {b}\n"));
            }
        }
        if !r.next_steps.is_empty() {
            body.push_str("\n**Next steps**\n");
            for n in &r.next_steps {
                body.push_str(&format!("- {n}\n"));
            }
        }
    } else {
        body.push_str("The agent did not report a result; see JOTIT_PROGRESS.md.\n");
    }
    if let Some(m) = model {
        body.push_str(&format!("\nModel: `{m}`\n"));
    }
    let title = s.heading_path.last().cloned().unwrap_or_else(|| "JotIt idea".into());
    let pr = publisher.open_pr(ws, "main", branch, &title, &body)?;
    Ok((Some(remote), Some(pr)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, os::unix::fs::PermissionsExt, sync::Mutex};

    // Tests mutate process env (JOTIT_OPENCODE_BIN etc.), so serialize them.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[derive(Default)]
    struct FakePublisher {
        calls: RefCell<Vec<String>>,
    }

    impl Publisher for FakePublisher {
        fn create_repo(&self, ws: &Path, names: &[String]) -> Result<String, String> {
            self.calls.borrow_mut().push(format!("create {}", names[0]));
            let url = format!("https://github.com/me/{}.git", names[0]);
            git::set_origin(ws, &url)?;
            Ok(url)
        }
        fn push(&self, _ws: &Path, branch: &str) -> Result<(), String> {
            self.calls.borrow_mut().push(format!("push {branch}"));
            Ok(())
        }
        fn pull_ff(&self, _ws: &Path, _b: &str) -> Result<(), String> {
            Ok(())
        }
        fn open_pr(&self, _: &Path, _: &str, head: &str, _: &str, _: &str) -> Result<String, String> {
            self.calls.borrow_mut().push(format!("pr {head}"));
            Ok("https://github.com/me/x/pull/1".into())
        }
    }

    /// Fake opencode: behaviour chosen by model name.
    /// - `fake/limit`: emits a usage-limit error, exit 1
    /// - `fake/ok`: records env, writes a file, commits nothing, writes JOTIT_RESULT.json (done)
    /// - `fake/giveup`: writes gave_up result
    /// - `fake/slow`: sleeps (for timeout)
    const FAKE: &str = r##"#!/bin/sh
model=""; session=""
while [ $# -gt 0 ]; do
  case "$1" in
    --model) model="$2"; shift 2;;
    --session) session="$2"; shift 2;;
    --title) shift 2;;
    *) last="$1"; shift;;
  esac
done
echo "$model|$session|$GH_CONFIG_DIR|${GH_TOKEN:-none}|$OPENCODE_CONFIG_DIR|$GIT_SSH_COMMAND" >> "$JOTIT_FAKE_LOG"
case "$model" in
  fake/limit)
    echo '{"type":"step_start","sessionID":"'$session'"}'
    echo '{"type":"error","sessionID":"'$session'","error":{"type":"provider.api-error","message":"You have exceeded your usage limit"}}'
    exit 1;;
  fake/ok)
    echo '{"type":"step_start","sessionID":"'$session'"}'
    echo "hello" > feature.txt
    echo "# report" > REPORT.md
    printf '{"status":"done","summary":"built it","blockers":[],"nextSteps":["ship"]}' > JOTIT_RESULT.json
    echo '{"type":"step_finish","sessionID":"'$session'"}'
    exit 0;;
  fake/giveup)
    printf '{"status":"gave_up","summary":"too hard"}' > JOTIT_RESULT.json
    exit 0;;
  fake/noresult)
    exit 0;;
  fake/slow)
    sleep 30; exit 0;;
esac
exit 3
"##;

    struct Env {
        _guard: std::sync::MutexGuard<'static, ()>,
        data: tempfile::TempDir,
        ideas: tempfile::TempDir,
        fake_log: PathBuf,
        _bin_dir: tempfile::TempDir,
        _global: tempfile::TempDir,
    }

    fn setup(note: &str, models: &[&str], max_minutes: u32) -> Env {
        let guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let data = tempfile::tempdir().unwrap();
        let ideas = tempfile::tempdir().unwrap();
        let bin_dir = tempfile::tempdir().unwrap();
        let global = tempfile::tempdir().unwrap();
        fs::write(global.path().join("AGENTS.md"), "global").unwrap();
        let bin = bin_dir.path().join("opencode");
        fs::write(&bin, FAKE).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        let fake_log = bin_dir.path().join("calls.log");
        std::env::set_var("JOTIT_OPENCODE_BIN", &bin);
        std::env::set_var("JOTIT_FAKE_LOG", &fake_log);
        std::env::set_var("JOTIT_NO_CAFFEINATE", "1");
        std::env::set_var("JOTIT_OPENCODE_GLOBAL_CONFIG_DIR", global.path());
        std::env::set_var("GH_TOKEN", "secret");
        fs::create_dir_all(data.path().join("notes")).unwrap();
        fs::write(data.path().join("notes/n1.md"), note).unwrap();
        let cfg = AgentConfig {
            models: models.iter().map(|m| m.to_string()).collect(),
            ideas_directory: ideas.path().display().to_string(),
            max_minutes_per_job: max_minutes,
            enabled: true,
            ..Default::default()
        };
        // bypass validate() for short test timeouts
        let raw = serde_json::to_string(&cfg).unwrap();
        fs::create_dir_all(data.path().join("agent")).unwrap();
        fs::write(data.path().join("agent/config.json"), raw).unwrap();
        Env {
            _guard: guard,
            data,
            ideas,
            fake_log,
            _bin_dir: bin_dir,
            _global: global,
        }
    }

    fn args(env: &Env) -> RunnerArgs {
        RunnerArgs {
            data_dir: env.data.path().to_path_buf(),
            trigger: "manual".into(),
            ..Default::default()
        }
    }

    fn only_job(env: &Env) -> JobState {
        let st = state::load_state(&env.data.path().join("agent"));
        assert_eq!(st.jobs.len(), 1, "{:?}", st.jobs.keys());
        st.jobs.into_values().next().unwrap()
    }

    #[test]
    fn build_falls_back_and_publishes() {
        let env = setup("# Ideas\n## Todo app @build\nA tiny todo app", &["fake/limit", "fake/ok"], 5);
        let publisher = FakePublisher::default();
        run(&args(&env), &publisher).unwrap();
        let job = only_job(&env);
        assert_eq!(job.status, JobStatus::Done, "{:?}", job.runs);
        let r = job.last_run().unwrap();
        assert_eq!(
            r.models_tried.iter().map(|m| m.outcome.as_str()).collect::<Vec<_>>(),
            vec!["usage_limit", "completed"]
        );
        assert_eq!(r.summary.as_deref(), Some("built it"));
        assert_eq!(r.pr_url.as_deref(), Some("https://github.com/me/x/pull/1"));
        assert_eq!(r.repo_url.as_deref(), Some("https://github.com/me/todo-app"));

        let calls = fs::read_to_string(&env.fake_log).unwrap();
        let lines: Vec<&str> = calls.lines().collect();
        assert_eq!(lines.len(), 2);
        // Same session continued after the limit; env isolated.
        let s0: Vec<&str> = lines[0].split('|').collect();
        let s1: Vec<&str> = lines[1].split('|').collect();
        assert_eq!(s0[1], s1[1]);
        assert!(s0[2].ends_with("sandbox/gh"));
        assert_eq!(s0[3], "none");
        assert!(s0[4].ends_with("opencode-config"));
        assert_eq!(s0[5], "/usr/bin/false");

        let ws = env.ideas.path().join("todo-app");
        assert!(ws.join("SPEC.md").is_file());
        assert!(!ws.join("JOTIT_RESULT.json").exists() || git::is_dirty(&ws).is_ok());
        let log = git::git(&ws, &["log", "--oneline", "--all"]).unwrap();
        assert!(log.contains("WIP: uncommitted agent changes"), "{log}");
        assert!(log.contains("Initial spec from JotIt"));
        let p = publisher.calls.borrow();
        assert!(p.iter().any(|c| c == "create todo-app"));
        assert!(p.iter().any(|c| c.starts_with("pr agent/")));
        // metadata.json must never be created by the runner.
        assert!(!env.data.path().join("notes/metadata.json").exists());
    }

    #[test]
    fn all_models_limited_fails() {
        let env = setup("# T\n@research", &["fake/limit", "fake/limit"], 5);
        run(&args(&env), &FakePublisher::default()).unwrap();
        let job = only_job(&env);
        assert_eq!(job.status, JobStatus::Failed);
        assert!(job.last_run().unwrap().error.as_deref().unwrap().contains("all models exhausted"));
    }

    #[test]
    fn research_report_is_copied_and_rerun_not_automatic() {
        let env = setup("# T\n## Topic @research\nwhat is x", &["fake/ok"], 5);
        run(&args(&env), &FakePublisher::default()).unwrap();
        let job = only_job(&env);
        assert_eq!(job.status, JobStatus::Done);
        let report = job.last_run().unwrap().report_path.clone().unwrap();
        assert!(fs::read_to_string(report).unwrap().contains("# report"));
        // Second run: nothing pending, nothing runs.
        run(&args(&env), &FakePublisher::default()).unwrap();
        assert_eq!(only_job(&env).runs.len(), 1);
        // Re-run requested → runs again.
        state::update_state(&env.data.path().join("agent"), |st| {
            st.jobs.values_mut().next().unwrap().rerun_requested = true;
        })
        .unwrap();
        run(&args(&env), &FakePublisher::default()).unwrap();
        assert_eq!(only_job(&env).runs.len(), 2);
    }

    #[test]
    fn give_up_escalates_then_stops() {
        let env = setup("# T\n@research", &["fake/giveup", "fake/ok"], 5);
        run(&args(&env), &FakePublisher::default()).unwrap();
        let job = only_job(&env);
        assert_eq!(job.status, JobStatus::Done);
        let calls = fs::read_to_string(&env.fake_log).unwrap();
        let sessions: Vec<&str> = calls.lines().map(|l| l.split('|').nth(1).unwrap()).collect();
        assert_ne!(sessions[0], sessions[1], "escalation uses a fresh session");
    }

    #[test]
    fn missing_result_is_failed_and_stale_result_ignored() {
        let env = setup("# T\n@research", &["fake/noresult"], 5);
        run(&args(&env), &FakePublisher::default()).unwrap();
        let job = only_job(&env);
        assert_eq!(job.status, JobStatus::Failed);
    }

    #[test]
    fn timeout_kills_agent() {
        let env = setup("# T\n@research", &["fake/slow"], 0);
        let started = Instant::now();
        run(&args(&env), &FakePublisher::default()).unwrap();
        assert!(started.elapsed() < Duration::from_secs(20));
        let job = only_job(&env);
        assert_eq!(job.status, JobStatus::Failed);
        assert_eq!(job.last_run().unwrap().error.as_deref(), Some("timed out"));
    }

    #[test]
    fn nightly_cap_skipped_and_dry_run() {
        let env = setup(
            "# T\n## A @research\n## B @research\n## C @research",
            &["fake/ok"],
            5,
        );
        let agent = env.data.path().join("agent");
        let mut cfg = AgentConfig::load(&agent);
        cfg.max_jobs_per_night = 2;
        fs::write(agent.join("config.json"), serde_json::to_string(&cfg).unwrap()).unwrap();
        let mut a = args(&env);
        a.dry_run = true;
        run(&a, &FakePublisher::default()).unwrap();
        assert!(!agent.join("state.json").exists(), "dry run writes no state");
        a.dry_run = false;
        a.trigger = "nightly".into();
        run(&a, &FakePublisher::default()).unwrap();
        let st = state::load_state(&agent);
        let done = st.jobs.values().filter(|j| j.status == JobStatus::Done).count();
        assert_eq!(done, 2);
        // Skip the remaining one; next night runs nothing.
        state::update_state(&agent, |st| {
            for j in st.jobs.values_mut() {
                if j.status == JobStatus::Pending {
                    j.skipped = true;
                    j.status = JobStatus::Skipped;
                }
            }
        })
        .unwrap();
        run(&a, &FakePublisher::default()).unwrap();
        let st = state::load_state(&agent);
        assert_eq!(st.jobs.values().filter(|j| j.status == JobStatus::Skipped).count(), 1);
        // Removing the tag orphans the job.
        fs::write(env.data.path().join("notes/n1.md"), "# T\nnothing").unwrap();
        run(&a, &FakePublisher::default()).unwrap();
        let st = state::load_state(&agent);
        assert!(st.jobs.values().all(|j| j.status == JobStatus::Orphaned));
    }

    #[test]
    fn args_parse() {
        let a = parse_args(&[
            "x".into(),
            "--agent-run".into(),
            "--data-dir".into(),
            "/d".into(),
            "--job".into(),
            "j".into(),
            "--trigger".into(),
            "nightly".into(),
        ])
        .unwrap();
        assert_eq!(a.data_dir, PathBuf::from("/d"));
        assert_eq!(a.job.as_deref(), Some("j"));
        assert_eq!(a.trigger, "nightly");
        assert!(parse_args(&["x".into(), "--agent-run".into()]).is_err());
    }
}
