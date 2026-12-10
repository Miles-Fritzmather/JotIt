//! Runner-side git + GitHub operations (design doc 8.1). These run with the user's normal
//! credentials; the agent itself never gets them.

use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

use super::opencode::child_path_env;

pub fn git(ws: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(ws)
        .env("PATH", child_path_env())
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|e| format!("git {}: {e}", args.join(" ")))?;
    output_to_result("git", args, out)
}

fn output_to_result(prog: &str, args: &[&str], out: Output) -> Result<String, String> {
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(format!(
            "{prog} {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

pub fn is_repo(ws: &Path) -> bool {
    ws.join(".git").exists()
}

pub fn init_repo(ws: &Path) -> Result<(), String> {
    fs::create_dir_all(ws).map_err(|e| e.to_string())?;
    git(ws, &["init", "-q", "-b", "main"])?;
    Ok(())
}

pub fn is_dirty(ws: &Path) -> Result<bool, String> {
    Ok(!git(ws, &["status", "--porcelain"])?.is_empty())
}

pub fn commit_all(ws: &Path, message: &str) -> Result<bool, String> {
    if !is_dirty(ws)? {
        return Ok(false);
    }
    git(ws, &["add", "-A"])?;
    git(ws, &["commit", "-q", "--no-verify", "-m", message])?;
    Ok(true)
}

pub fn switch(ws: &Path, branch: &str) -> Result<(), String> {
    git(ws, &["switch", "-q", branch]).map(|_| ())
}

pub fn create_branch(ws: &Path, branch: &str) -> Result<(), String> {
    git(ws, &["switch", "-q", "-c", branch]).map(|_| ())
}

pub fn origin_url(ws: &Path) -> Option<String> {
    git(ws, &["remote", "get-url", "origin"]).ok().filter(|u| !u.is_empty())
}

pub fn remove_origin(ws: &Path) -> Result<(), String> {
    if origin_url(ws).is_some() {
        git(ws, &["remote", "remove", "origin"])?;
    }
    Ok(())
}

pub fn set_origin(ws: &Path, url: &str) -> Result<(), String> {
    if origin_url(ws).is_some() {
        git(ws, &["remote", "set-url", "origin", url]).map(|_| ())
    } else {
        git(ws, &["remote", "add", "origin", url]).map(|_| ())
    }
}

pub fn commits_ahead(ws: &Path, base: &str, branch: &str) -> Result<u32, String> {
    git(ws, &["rev-list", "--count", &format!("{base}..{branch}")])?
        .parse()
        .map_err(|e| format!("rev-list: {e}"))
}

/// Local `agent/*` branches not merged into `main`, excluding `current`.
pub fn unmerged_agent_branches(ws: &Path, current: &str) -> Vec<String> {
    git(ws, &["branch", "--no-merged", "main", "--format=%(refname:short)", "--list", "agent/*"])
        .map(|s| {
            s.lines()
                .map(str::trim)
                .filter(|b| !b.is_empty() && *b != current)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Pushing / PR creation, behind a trait so tests never touch the network.
pub trait Publisher {
    /// Create a private remote repo for `ws`, trying `names` in order. Returns the remote URL.
    fn create_repo(&self, ws: &Path, names: &[String]) -> Result<String, String>;
    fn push(&self, ws: &Path, branch: &str) -> Result<(), String>;
    fn pull_ff(&self, ws: &Path, branch: &str) -> Result<(), String>;
    fn open_pr(&self, ws: &Path, base: &str, head: &str, title: &str, body: &str)
        -> Result<String, String>;
}

pub struct GhPublisher;

fn gh(ws: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("gh")
        .args(args)
        .current_dir(ws)
        .env("PATH", child_path_env())
        .env("GH_PROMPT_DISABLED", "1")
        .output()
        .map_err(|e| format!("gh {}: {e}", args.join(" ")))?;
    output_to_result("gh", args, out)
}

pub fn gh_authenticated() -> bool {
    Command::new("gh")
        .args(["auth", "status"])
        .env("PATH", child_path_env())
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

impl Publisher for GhPublisher {
    fn create_repo(&self, ws: &Path, names: &[String]) -> Result<String, String> {
        let mut last_err = String::from("no repo names to try");
        for name in names {
            match gh(
                ws,
                &["repo", "create", name, "--private", "--source", ".", "--remote", "origin"],
            ) {
                Ok(_) => {
                    return origin_url(ws).ok_or_else(|| "gh did not add origin".to_string());
                }
                Err(e) => {
                    let _ = remove_origin(ws);
                    last_err = e;
                    if !last_err.to_lowercase().contains("already exists") {
                        break;
                    }
                }
            }
        }
        Err(last_err)
    }

    fn push(&self, ws: &Path, branch: &str) -> Result<(), String> {
        git(ws, &["push", "-q", "-u", "origin", branch]).map(|_| ())
    }

    fn pull_ff(&self, ws: &Path, branch: &str) -> Result<(), String> {
        git(ws, &["pull", "-q", "--ff-only", "origin", branch]).map(|_| ())
    }

    fn open_pr(
        &self,
        ws: &Path,
        base: &str,
        head: &str,
        title: &str,
        body: &str,
    ) -> Result<String, String> {
        gh(
            ws,
            &["pr", "create", "--base", base, "--head", head, "--title", title, "--body", body],
        )
        .map(|out| out.lines().last().unwrap_or("").trim().to_string())
    }
}

/// Repo URL for display: `git@github.com:o/r.git` / `https://github.com/o/r.git` → https URL.
pub fn web_url(remote: &str) -> String {
    let trimmed = remote.trim().trim_end_matches(".git");
    if let Some(rest) = trimmed.strip_prefix("git@github.com:") {
        return format!("https://github.com/{rest}");
    }
    trimmed.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_git_flow() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path();
        init_repo(ws).unwrap();
        git(ws, &["config", "user.email", "t@example.com"]).unwrap();
        git(ws, &["config", "user.name", "T"]).unwrap();
        fs::write(ws.join("a.txt"), "a").unwrap();
        assert!(commit_all(ws, "init").unwrap());
        assert!(!commit_all(ws, "noop").unwrap());
        create_branch(ws, "agent/1").unwrap();
        fs::write(ws.join("b.txt"), "b").unwrap();
        commit_all(ws, "b").unwrap();
        assert_eq!(commits_ahead(ws, "main", "agent/1").unwrap(), 1);
        switch(ws, "main").unwrap();
        assert_eq!(unmerged_agent_branches(ws, "agent/2"), vec!["agent/1".to_string()]);
        set_origin(ws, "https://example.com/x.git").unwrap();
        assert_eq!(origin_url(ws).as_deref(), Some("https://example.com/x.git"));
        remove_origin(ws).unwrap();
        assert!(origin_url(ws).is_none());
    }

    #[test]
    fn web_urls() {
        assert_eq!(web_url("git@github.com:me/x.git"), "https://github.com/me/x");
        assert_eq!(web_url("https://github.com/me/x.git"), "https://github.com/me/x");
    }
}
