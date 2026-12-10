//! Spawning `opencode --standalone run`, isolating its environment, and classifying failures
//! (design doc 7.3, 7.4, 9.1, 9.2).

use std::{
    fs,
    io::{Read, Seek, SeekFrom, Write},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::OnceLock,
    time::{Duration, Instant},
};

use regex::Regex;
use serde_json::Value;

use super::config::{home_dir, AgentConfig};

pub const CHILD_PATH: &str = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";

/// Keys removed from the mirrored global opencode config (they could weaken guardrails or bring
/// back global instructions).
const STRIPPED_CONFIG_KEYS: [&str; 5] =
    ["permission", "permissions", "instructions", "agent", "policies"];
const MIRRORED_ENTRIES: [&str; 4] = ["package.json", "package-lock.json", "node_modules", "plugins"];

pub fn child_path_env() -> String {
    format!("{}:{}", home_dir().join(".opencode/bin").display(), CHILD_PATH)
}

/// Locate the opencode binary. `JOTIT_OPENCODE_BIN` wins (tests), then config, PATH, known dirs.
pub fn resolve_opencode(config: &AgentConfig) -> Option<PathBuf> {
    if let Some(bin) = std::env::var_os("JOTIT_OPENCODE_BIN") {
        return Some(PathBuf::from(bin));
    }
    if let Some(p) = config.opencode_path.as_deref().filter(|p| !p.trim().is_empty()) {
        let p = super::config::expand_tilde(p);
        if p.is_file() {
            return Some(p);
        }
    }
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    dirs.push(home_dir().join(".opencode/bin"));
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    dirs.into_iter()
        .map(|d| d.join("opencode"))
        .find(|p| p.is_file())
}

fn global_opencode_config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("JOTIT_OPENCODE_GLOBAL_CONFIG_DIR") {
        return PathBuf::from(dir);
    }
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".config"))
        .join("opencode")
}

/// Minimal JSONC → JSON: drops `//` and `/* */` comments outside strings and trailing commas.
pub fn strip_jsonc(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    let mut in_str = false;
    while i < chars.len() {
        let c = chars[i];
        if in_str {
            out.push(c);
            if c == '\\' && i + 1 < chars.len() {
                out.push(chars[i + 1]);
                i += 2;
                continue;
            }
            if c == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match (c, chars.get(i + 1)) {
            ('"', _) => {
                in_str = true;
                out.push(c);
                i += 1;
            }
            ('/', Some('/')) => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            }
            ('/', Some('*')) => {
                i += 2;
                while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                    i += 1;
                }
                i += 2;
            }
            (',', _) => {
                let mut j = i + 1;
                while j < chars.len() && chars[j].is_whitespace() {
                    j += 1;
                }
                // Trailing comma: also look past comments.
                let rest: String = chars[j..].iter().take(2).collect();
                if chars.get(j) == Some(&'}') || chars.get(j) == Some(&']') {
                    i += 1;
                } else if rest.starts_with("//") || rest.starts_with("/*") {
                    let stripped_rest = strip_jsonc(&chars[j..].iter().collect::<String>());
                    let next = stripped_rest.trim_start().chars().next();
                    if next == Some('}') || next == Some(']') {
                        i += 1;
                    } else {
                        out.push(c);
                        i += 1;
                    }
                } else {
                    out.push(c);
                    i += 1;
                }
            }
            _ => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

/// Paths of the isolated environment shared by every agent invocation in one runner process.
#[derive(Debug, Clone)]
pub struct Isolation {
    pub config_dir: PathBuf,
    pub gh_dir: PathBuf,
    pub gitconfig: PathBuf,
}

/// Build `<agentDir>/opencode-config` (mirror of global config without instructions/skills) and
/// the credential sandbox (design doc 9.1, 9.2).
pub fn prepare_isolation(agent_dir: &Path, agents_md: &str) -> Result<Isolation, String> {
    let config_dir = agent_dir.join("opencode-config");
    let sandbox = agent_dir.join("sandbox");
    let gh_dir = sandbox.join("gh");
    let gitconfig = sandbox.join("gitconfig");

    if config_dir.exists() {
        fs::remove_dir_all(&config_dir).map_err(|e| e.to_string())?;
    }
    fs::create_dir_all(&config_dir).map_err(|e| e.to_string())?;
    if gh_dir.exists() {
        fs::remove_dir_all(&gh_dir).map_err(|e| e.to_string())?;
    }
    fs::create_dir_all(&gh_dir).map_err(|e| e.to_string())?;

    let global = global_opencode_config_dir();
    let source = ["opencode.jsonc", "opencode.json"]
        .iter()
        .map(|n| global.join(n))
        .find(|p| p.is_file());
    let mut cfg: serde_json::Map<String, Value> = match source {
        Some(path) => {
            let raw = fs::read_to_string(&path).map_err(|e| e.to_string())?;
            match serde_json::from_str::<Value>(&strip_jsonc(&raw)) {
                Ok(Value::Object(map)) => map,
                _ => return Err(format!("Could not parse {}", path.display())),
            }
        }
        None => serde_json::Map::new(),
    };
    for key in STRIPPED_CONFIG_KEYS {
        cfg.remove(key);
    }
    fs::write(
        config_dir.join("opencode.json"),
        serde_json::to_string_pretty(&Value::Object(cfg)).unwrap(),
    )
    .map_err(|e| e.to_string())?;
    for entry in MIRRORED_ENTRIES {
        let src = global.join(entry);
        if src.exists() {
            std::os::unix::fs::symlink(&src, config_dir.join(entry)).map_err(|e| e.to_string())?;
        }
    }
    fs::write(config_dir.join("AGENTS.md"), agents_md).map_err(|e| e.to_string())?;

    let mut git = String::from("[user]\n");
    for key in ["name", "email"] {
        if let Some(value) = git_global(&format!("user.{key}")) {
            git.push_str(&format!("\t{key} = {}\n", value.replace('\n', " ")));
        }
    }
    git.push_str("[credential]\n\thelper =\n[init]\n\tdefaultBranch = main\n");
    fs::write(&gitconfig, git).map_err(|e| e.to_string())?;

    Ok(Isolation {
        config_dir,
        gh_dir,
        gitconfig,
    })
}

fn git_global(key: &str) -> Option<String> {
    let out = Command::new("git")
        .args(["config", "--global", "--get", key])
        .env("PATH", child_path_env())
        .output()
        .ok()?;
    let value = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!value.is_empty()).then_some(value)
}

const REMOVED_ENV: [&str; 6] = [
    "GH_TOKEN",
    "GITHUB_TOKEN",
    "GH_ENTERPRISE_TOKEN",
    "GITHUB_ENTERPRISE_TOKEN",
    "SSH_AUTH_SOCK",
    "OPENCODE_CONFIG",
];

/// Apply the isolated environment to a command (design doc 9.1/9.2).
pub fn apply_isolated_env(cmd: &mut Command, iso: &Isolation) {
    for key in REMOVED_ENV {
        cmd.env_remove(key);
    }
    cmd.env("PATH", child_path_env())
        .env("OPENCODE_CONFIG_DIR", &iso.config_dir)
        .env("OPENCODE_DISABLE_CLAUDE_CODE_PROMPT", "1")
        .env("OPENCODE_DISABLE_CLAUDE_CODE_SKILLS", "1")
        .env("OPENCODE_DISABLE_AUTOUPDATE", "1")
        .env("GH_CONFIG_DIR", &iso.gh_dir)
        .env("GIT_CONFIG_GLOBAL", &iso.gitconfig)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "/usr/bin/false")
        .env("GIT_SSH_COMMAND", "/usr/bin/false");
}

/// Workspace `opencode.json` guardrails (design doc 9.3; last match wins, verified in spike).
pub fn workspace_permissions_json() -> String {
    let deny_shell = [
        "git push*",
        "git remote add*",
        "git remote set-url*",
        "gh *",
        "sudo *",
        "launchctl *",
        "crontab *",
        "brew *",
        "npm install -g*",
        "npm i -g*",
        "pip install --user*",
    ];
    let mut rules = vec![
        serde_json::json!({"action": "*", "resource": "*", "effect": "allow"}),
        serde_json::json!({"action": "external_directory", "resource": "*", "effect": "deny"}),
        serde_json::json!({"action": "question", "resource": "*", "effect": "deny"}),
        serde_json::json!({"action": "doom_loop", "resource": "*", "effect": "deny"}),
        serde_json::json!({"action": "skill", "resource": "*", "effect": "deny"}),
    ];
    for pattern in deny_shell {
        rules.push(serde_json::json!({"action": "shell", "resource": pattern, "effect": "deny"}));
    }
    serde_json::to_string_pretty(&serde_json::json!({
        "$schema": "https://opencode.ai/config.json",
        "permissions": rules,
    }))
    .unwrap()
        + "\n"
}

#[derive(Debug, Clone)]
pub struct Invocation<'a> {
    pub bin: &'a Path,
    pub cwd: &'a Path,
    pub model: &'a str,
    pub session_id: &'a str,
    pub title: &'a str,
    pub message: &'a str,
    pub log_path: &'a Path,
    pub stderr_path: &'a Path,
    pub deadline: Instant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Completed,
    Limit(String),
    Auth(String),
    ModelUnavailable(String),
    Timeout,
    Cancelled,
    Error(String),
}

impl Outcome {
    pub fn label(&self) -> &'static str {
        match self {
            Outcome::Completed => "completed",
            Outcome::Limit(_) => "usage_limit",
            Outcome::Auth(_) => "auth",
            Outcome::ModelUnavailable(_) => "model_unavailable",
            Outcome::Timeout => "timeout",
            Outcome::Cancelled => "cancelled",
            Outcome::Error(_) => "error",
        }
    }

    /// Whether the runner should move on to the next model.
    pub fn should_fallback(&self) -> bool {
        matches!(
            self,
            Outcome::Limit(_) | Outcome::Auth(_) | Outcome::ModelUnavailable(_)
        )
    }
}

#[derive(Debug, Clone, Default)]
pub struct AttemptOutput {
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub cancelled: bool,
    /// (error.type, error.message) from `type:"error"` events.
    pub errors: Vec<(String, String)>,
    pub stderr: String,
    /// The model started at least one step (so the session holds useful context).
    pub had_steps: bool,
}

/// Run one opencode invocation, appending stdout JSONL to `log_path`.
pub fn run_attempt(
    inv: &Invocation,
    iso: &Isolation,
    mut should_cancel: impl FnMut() -> bool,
) -> Result<AttemptOutput, String> {
    let mut log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(inv.log_path)
        .map_err(|e| e.to_string())?;
    writeln!(
        log,
        "{{\"type\":\"jotit_attempt\",\"model\":{},\"sessionID\":{}}}",
        serde_json::to_string(inv.model).unwrap(),
        serde_json::to_string(inv.session_id).unwrap()
    )
    .map_err(|e| e.to_string())?;
    let start_offset = log.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
    let stderr_file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(inv.stderr_path)
        .map_err(|e| e.to_string())?;
    let stderr_offset = stderr_file.metadata().map(|m| m.len()).unwrap_or(0);

    let mut cmd = Command::new(inv.bin);
    cmd.args([
        "--standalone",
        "run",
        "--format",
        "json",
        "--auto",
        "--archived",
        "--model",
        inv.model,
        "--session",
        inv.session_id,
        "--title",
        inv.title,
        inv.message,
    ])
    .current_dir(inv.cwd)
    .stdin(Stdio::null())
    .stdout(Stdio::from(log.try_clone().map_err(|e| e.to_string())?))
    .stderr(Stdio::from(stderr_file))
    .process_group(0);
    apply_isolated_env(&mut cmd, iso);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to start opencode: {e}"))?;
    let pgid = child.id() as i32;
    let mut out = AttemptOutput::default();
    let mut last_cancel_check = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status;
        }
        let now = Instant::now();
        if now >= inv.deadline {
            out.timed_out = true;
        } else if now.duration_since(last_cancel_check) >= Duration::from_secs(5) {
            last_cancel_check = now;
            if should_cancel() {
                out.cancelled = true;
            }
        }
        if out.timed_out || out.cancelled {
            break terminate_group(&mut child, pgid)?;
        }
        std::thread::sleep(Duration::from_millis(250));
    };
    out.exit_code = status.code();

    let mut tail = String::new();
    let mut f = fs::File::open(inv.log_path).map_err(|e| e.to_string())?;
    f.seek(SeekFrom::Start(start_offset)).map_err(|e| e.to_string())?;
    f.read_to_string(&mut tail).ok();
    out.errors = error_events(&tail);
    out.had_steps = tail.contains("\"step_start\"");
    let mut err_text = String::new();
    if let Ok(mut ef) = fs::File::open(inv.stderr_path) {
        ef.seek(SeekFrom::Start(stderr_offset)).ok();
        ef.read_to_string(&mut err_text).ok();
    }
    out.stderr = err_text;
    Ok(out)
}

fn terminate_group(
    child: &mut std::process::Child,
    pgid: i32,
) -> Result<std::process::ExitStatus, String> {
    // SAFETY: signalling our own child's process group.
    unsafe {
        libc::kill(-pgid, libc::SIGTERM);
    }
    let grace = Instant::now() + Duration::from_secs(10);
    while Instant::now() < grace {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            // Make sure stragglers in the group are gone too.
            unsafe {
                libc::kill(-pgid, libc::SIGKILL);
            }
            return Ok(status);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    unsafe {
        libc::kill(-pgid, libc::SIGKILL);
    }
    child.wait().map_err(|e| e.to_string())
}

/// Extract `(error.type, error.message)` from `type:"error"` JSONL events only.
pub fn error_events(jsonl: &str) -> Vec<(String, String)> {
    jsonl
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
        .filter(|v| v.get("type").and_then(Value::as_str) == Some("error"))
        .map(|v| {
            let err = v.get("error").cloned().unwrap_or(Value::Null);
            let kind = err
                .get("type")
                .or_else(|| err.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let message = err
                .get("message")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| err.get("data").map(|d| d.to_string()))
                .unwrap_or_else(|| err.to_string());
            (kind, message)
        })
        .collect()
}

fn re(pattern: &'static str, cell: &'static OnceLock<Regex>) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).unwrap())
}

pub fn classify(out: &AttemptOutput) -> Outcome {
    static LIMIT: OnceLock<Regex> = OnceLock::new();
    static AUTH: OnceLock<Regex> = OnceLock::new();
    static MODEL: OnceLock<Regex> = OnceLock::new();
    if out.cancelled {
        return Outcome::Cancelled;
    }
    if out.timed_out {
        return Outcome::Timeout;
    }
    for (kind, message) in &out.errors {
        match kind.as_str() {
            "provider.no-route" | "provider.model-not-found" => {
                return Outcome::ModelUnavailable(message.clone())
            }
            k if k.contains("rate-limit")
                || k.contains("rate_limit")
                || k.contains("ratelimit")
                || k.contains("quota")
                || k.contains("usage-limit") =>
            {
                return Outcome::Limit(message.clone())
            }
            k if k.contains("auth") => return Outcome::Auth(message.clone()),
            _ => {}
        }
    }
    let limit = re(
        r"(?i)rate.?limit|usage limit|quota|\b429\b|insufficient|credit|exceeded your|too many requests|overloaded|\b529\b",
        &LIMIT,
    );
    let auth = re(
        r"(?i)unauthori[sz]ed|\b401\b|\b403\b|invalid api key|not logged in|authentication",
        &AUTH,
    );
    let model = re(
        r"(?i)model unavailable|model not found|unknown model|no such model",
        &MODEL,
    );
    let mut texts: Vec<&str> = out.errors.iter().map(|(_, m)| m.as_str()).collect();
    texts.push(out.stderr.as_str());
    for text in &texts {
        if limit.is_match(text) {
            return Outcome::Limit(first_line(text));
        }
    }
    for text in &texts {
        if auth.is_match(text) {
            return Outcome::Auth(first_line(text));
        }
        if model.is_match(text) {
            return Outcome::ModelUnavailable(first_line(text));
        }
    }
    if out.exit_code == Some(0) && out.errors.is_empty() {
        return Outcome::Completed;
    }
    let detail = out
        .errors
        .first()
        .map(|(k, m)| format!("{k}: {m}"))
        .unwrap_or_else(|| {
            format!(
                "exit {:?}: {}",
                out.exit_code,
                first_line(out.stderr.trim())
            )
        });
    Outcome::Error(detail)
}

fn first_line(text: &str) -> String {
    text.lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .chars()
        .take(300)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("src/agent/testdata").join(name),
        )
        .unwrap()
    }

    fn output(jsonl: &str, exit: i32, stderr: &str) -> AttemptOutput {
        AttemptOutput {
            exit_code: Some(exit),
            errors: error_events(jsonl),
            stderr: stderr.into(),
            ..Default::default()
        }
    }

    #[test]
    fn success_fixture_is_completed() {
        let out = output(&fixture("success_with_denied_tool.jsonl"), 0, "");
        assert_eq!(classify(&out), Outcome::Completed);
    }

    #[test]
    fn model_unavailable_fixture() {
        let out = output(&fixture("model_unavailable.jsonl"), 1, "");
        assert!(matches!(classify(&out), Outcome::ModelUnavailable(_)));
    }

    #[test]
    fn rate_limit_fixture() {
        let out = output(&fixture("rate_limit_synthetic.jsonl"), 1, "");
        let o = classify(&out);
        assert!(matches!(o, Outcome::Limit(_)), "{o:?}");
        assert!(o.should_fallback());
    }

    #[test]
    fn tool_output_is_not_classified() {
        let out = output(&fixture("tool_output_mentions_429.jsonl"), 0, "");
        assert_eq!(classify(&out), Outcome::Completed);
    }

    #[test]
    fn stderr_auth_and_generic_error() {
        assert!(matches!(
            classify(&output("", 1, "Error: 401 Unauthorized")),
            Outcome::Auth(_)
        ));
        assert!(matches!(
            classify(&output("", 2, "segfault")),
            Outcome::Error(_)
        ));
        let mut t = output("", 0, "");
        t.timed_out = true;
        assert_eq!(classify(&t), Outcome::Timeout);
    }

    #[test]
    fn jsonc_stripping() {
        let raw = r#"{
  // comment
  "a": "x // not a comment", /* block */
  "b": { "c": [1, 2,], },
  "d": 1, // trailing
}"#;
        let v: Value = serde_json::from_str(&strip_jsonc(raw)).unwrap();
        assert_eq!(v["a"], "x // not a comment");
        assert_eq!(v["b"]["c"][1], 2);
        assert_eq!(v["d"], 1);
    }

    #[test]
    fn isolation_mirrors_config_and_strips_keys() {
        let global = tempfile::tempdir().unwrap();
        fs::write(
            global.path().join("opencode.jsonc"),
            r#"{ "providers": {"x": {}}, "instructions": ["a"], "permission": "allow", // c
            }"#,
        )
        .unwrap();
        fs::write(global.path().join("AGENTS.md"), "global rules").unwrap();
        fs::create_dir(global.path().join("plugins")).unwrap();
        fs::create_dir(global.path().join("skills")).unwrap();
        std::env::set_var("JOTIT_OPENCODE_GLOBAL_CONFIG_DIR", global.path());
        let agent = tempfile::tempdir().unwrap();
        let iso = prepare_isolation(agent.path(), "unattended").unwrap();
        std::env::remove_var("JOTIT_OPENCODE_GLOBAL_CONFIG_DIR");
        let cfg: Value =
            serde_json::from_str(&fs::read_to_string(iso.config_dir.join("opencode.json")).unwrap())
                .unwrap();
        assert!(cfg.get("providers").is_some());
        assert!(cfg.get("instructions").is_none());
        assert!(cfg.get("permission").is_none());
        assert_eq!(
            fs::read_to_string(iso.config_dir.join("AGENTS.md")).unwrap(),
            "unattended"
        );
        assert!(iso.config_dir.join("plugins").exists());
        assert!(!iso.config_dir.join("skills").exists());
        let gitcfg = fs::read_to_string(&iso.gitconfig).unwrap();
        assert!(gitcfg.contains("helper ="));
    }
}
