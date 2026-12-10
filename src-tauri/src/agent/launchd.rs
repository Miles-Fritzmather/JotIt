//! Nightly LaunchAgent for the runner (design doc 12).

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use super::{
    config::{home_dir, parse_schedule_time, AgentConfig},
    opencode::child_path_env,
};

pub fn label(identifier: &str) -> String {
    if identifier == "test" || identifier.is_empty() {
        "com.jotit.agent-runner".into()
    } else {
        format!("com.jotit.agent-runner.{identifier}")
    }
}

pub fn plist_path(label: &str) -> PathBuf {
    home_dir()
        .join("Library/LaunchAgents")
        .join(format!("{label}.plist"))
}

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub fn render_plist(
    label: &str,
    exe: &Path,
    data_dir: &Path,
    agent_dir: &Path,
    hour: u32,
    minute: u32,
) -> String {
    let args = [
        exe.display().to_string(),
        "--agent-run".into(),
        "--data-dir".into(),
        data_dir.display().to_string(),
        "--trigger".into(),
        "nightly".into(),
    ];
    let args_xml: String = args
        .iter()
        .map(|a| format!("\t\t<string>{}</string>\n", xml_escape(a)))
        .collect();
    let log = xml_escape(&agent_dir.join("launchd.log").display().to_string());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{label}</string>
	<key>ProgramArguments</key>
	<array>
{args_xml}	</array>
	<key>StartCalendarInterval</key>
	<dict>
		<key>Hour</key>
		<integer>{hour}</integer>
		<key>Minute</key>
		<integer>{minute}</integer>
	</dict>
	<key>StandardOutPath</key>
	<string>{log}</string>
	<key>StandardErrorPath</key>
	<string>{log}</string>
	<key>EnvironmentVariables</key>
	<dict>
		<key>PATH</key>
		<string>{path}</string>
	</dict>
	<key>ProcessType</key>
	<string>Background</string>
</dict>
</plist>
"#,
        label = xml_escape(label),
        path = xml_escape(&child_path_env()),
    )
}

fn gui_domain() -> String {
    // SAFETY: getuid has no failure mode.
    format!("gui/{}", unsafe { libc::getuid() })
}

fn launchctl(args: &[&str]) -> Result<(), String> {
    let out = Command::new("/bin/launchctl")
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "launchctl {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

pub fn install(
    label: &str,
    exe: &Path,
    data_dir: &Path,
    agent_dir: &Path,
    config: &AgentConfig,
) -> Result<(), String> {
    let (hour, minute) = parse_schedule_time(&config.schedule_time)?;
    let path = plist_path(label);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::create_dir_all(agent_dir).map_err(|e| e.to_string())?;
    fs::write(&path, render_plist(label, exe, data_dir, agent_dir, hour, minute))
        .map_err(|e| e.to_string())?;
    let domain = gui_domain();
    let plist = path.display().to_string();
    let _ = launchctl(&["bootout", &domain, &plist]);
    launchctl(&["bootstrap", &domain, &plist])
}

pub fn uninstall(label: &str) -> Result<(), String> {
    let path = plist_path(label);
    if path.exists() {
        let _ = launchctl(&["bootout", &gui_domain(), &path.display().to_string()]);
        fs::remove_file(&path).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn installed(label: &str) -> bool {
    plist_path(label).is_file()
}

/// Executable recorded in an installed plist (first ProgramArguments string).
pub fn installed_executable(label: &str) -> Option<String> {
    let raw = fs::read_to_string(plist_path(label)).ok()?;
    let after = raw.split("<key>ProgramArguments</key>").nth(1)?;
    let start = after.find("<string>")? + "<string>".len();
    let end = after[start..].find("</string>")?;
    Some(
        after[start..start + end]
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&amp;", "&"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plist_rendering() {
        let p = render_plist(
            "com.jotit.agent-runner",
            Path::new("/Apps/Jot It.app/Contents/MacOS/notetaker"),
            Path::new("/data & stuff"),
            Path::new("/data/agent"),
            1,
            5,
        );
        assert!(p.contains("<string>/Apps/Jot It.app/Contents/MacOS/notetaker</string>"));
        assert!(p.contains("<string>/data &amp; stuff</string>"));
        assert!(p.contains("<integer>1</integer>"));
        assert!(p.contains("<integer>5</integer>"));
        assert!(p.contains("<string>nightly</string>"));
        assert!(p.contains("/data/agent/launchd.log"));
        assert_eq!(label("test"), "com.jotit.agent-runner");
        assert_eq!(label("com.x"), "com.jotit.agent-runner.com.x");
    }
}
