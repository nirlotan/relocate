//! Running-tool detection.
//!
//! Adapters name processes with small patterns:
//! - `name`      exact process name (case-insensitive on Windows, `.exe` optional)
//! - `cmd:text`  command line contains `text` (node-based CLIs)
//! - `exe:text`  executable path contains `text`

use crate::env::{Env, Os};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcInfo {
    pub pid: u32,
    pub name: String,
    pub exe: String,
    pub cmd: String,
}

pub fn system_processes() -> Vec<ProcInfo> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let mut sys = System::new();
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .with_exe(UpdateKind::OnlyIfNotSet)
            .with_cmd(UpdateKind::OnlyIfNotSet),
    );
    let me = std::process::id();
    sys.processes()
        .iter()
        .filter(|(pid, _)| pid.as_u32() != me)
        .map(|(pid, p)| ProcInfo {
            pid: pid.as_u32(),
            name: p.name().to_string_lossy().to_string(),
            exe: p
                .exe()
                .map(|e| e.to_string_lossy().to_string())
                .unwrap_or_default(),
            cmd: p
                .cmd()
                .iter()
                .map(|s| s.to_string_lossy())
                .collect::<Vec<_>>()
                .join(" "),
        })
        .collect()
}

pub fn matches(os: Os, pattern: &str, p: &ProcInfo) -> bool {
    if let Some(t) = pattern.strip_prefix("cmd:") {
        return p.cmd.contains(t);
    }
    if let Some(t) = pattern.strip_prefix("exe:") {
        return if os == Os::Windows {
            p.exe.to_lowercase().contains(&t.to_lowercase())
        } else {
            p.exe.contains(t)
        };
    }
    if os == Os::Windows {
        let n = p.name.to_lowercase();
        let n = n.strip_suffix(".exe").unwrap_or(&n);
        let pat = pattern.to_lowercase();
        n == pat.strip_suffix(".exe").unwrap_or(&pat)
    } else {
        p.name == pattern
    }
}

/// Processes matching any of `patterns`.
pub fn find_running(env: &Env, patterns: &[&str], all: &[ProcInfo]) -> Vec<ProcInfo> {
    all.iter()
        .filter(|p| patterns.iter().any(|pat| matches(env.os, pat, p)))
        .cloned()
        .collect()
}

pub fn processes(env: &Env) -> Vec<ProcInfo> {
    match &env.processes {
        Some(v) => v.clone(),
        None => system_processes(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(name: &str, exe: &str, cmd: &str) -> ProcInfo {
        ProcInfo {
            pid: 1,
            name: name.into(),
            exe: exe.into(),
            cmd: cmd.into(),
        }
    }

    #[test]
    fn patterns() {
        assert!(matches(Os::Mac, "Code", &p("Code", "", "")));
        assert!(!matches(Os::Mac, "Code", &p("code", "", "")));
        assert!(matches(Os::Windows, "Code", &p("Code.exe", "", "")));
        assert!(matches(
            Os::Mac,
            "cmd:@github/copilot",
            &p("node", "", "node /x/@github/copilot/index.js")
        ));
        assert!(matches(
            Os::Windows,
            "exe:AnthropicClaude",
            &p(
                "claude.exe",
                r"C:\Users\x\AppData\Local\AnthropicClaude\claude.exe",
                ""
            )
        ));
    }
}
