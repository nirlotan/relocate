//! Injectable environment: home directory, config dirs, OS flavour.
//!
//! Everything that locates a tool's store goes through [`Env`], so tests can
//! point the whole engine at a fake home inside a temp directory.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Operating system flavour used for path logic (separators, case rules,
/// URI forms, store locations).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Os {
    Mac,
    Windows,
    Linux,
}

impl Os {
    pub fn current() -> Os {
        if cfg!(target_os = "macos") {
            Os::Mac
        } else if cfg!(windows) {
            Os::Windows
        } else {
            Os::Linux
        }
    }

    pub fn sep(self) -> char {
        match self {
            Os::Windows => '\\',
            _ => '/',
        }
    }
}

/// The environment the engine runs against.
#[derive(Debug, Clone)]
pub struct Env {
    pub os: Os,
    /// User home directory.
    pub home: PathBuf,
    /// Relocate's own data dir (journals, backups).
    pub data_dir: PathBuf,
    /// Environment variables that influence store locations
    /// (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `COPILOT_HOME`, `APPDATA`, ...).
    pub vars: BTreeMap<String, String>,
    /// Injected process list for the running-tool preflight;
    /// `None` = query the real system.
    pub processes: Option<Vec<crate::procs::ProcInfo>>,
}

const VARS: &[&str] = &[
    "CLAUDE_CONFIG_DIR",
    "CODEX_HOME",
    "CODEX_SQLITE_HOME",
    "COPILOT_HOME",
    "APPDATA",
    "LOCALAPPDATA",
    "XDG_CONFIG_HOME",
];

impl Env {
    /// Environment of the current user on the current machine.
    pub fn real() -> Env {
        let os = Os::current();
        let home = home_dir();
        let mut vars = BTreeMap::new();
        for v in VARS {
            if let Ok(val) = std::env::var(v) {
                if !val.is_empty() {
                    vars.insert((*v).to_string(), val);
                }
            }
        }
        let data_dir = match os {
            Os::Mac => home.join("Library/Application Support/Relocate"),
            Os::Windows => vars
                .get("APPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join("AppData").join("Roaming"))
                .join("Relocate"),
            Os::Linux => vars
                .get("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".config"))
                .join("relocate"),
        };
        Env {
            os,
            home,
            data_dir,
            vars,
            processes: None,
        }
    }

    /// A fake environment rooted at `home` (tests, dry runs against copies).
    /// Relocate's data dir is `<home>/.relocate-data`.
    pub fn fake(home: impl Into<PathBuf>, os: Os) -> Env {
        let home = home.into();
        Env {
            os,
            data_dir: home.join(".relocate-data"),
            home,
            vars: BTreeMap::new(),
            processes: Some(Vec::new()),
        }
    }

    pub fn var(&self, k: &str) -> Option<&str> {
        self.vars
            .get(k)
            .map(|s| s.as_str())
            .filter(|s| !s.is_empty())
    }

    fn app_data_roaming(&self) -> PathBuf {
        match self.var("APPDATA") {
            Some(a) => PathBuf::from(a),
            None => self.home.join("AppData").join("Roaming"),
        }
    }

    pub fn local_app_data(&self) -> PathBuf {
        match self.var("LOCALAPPDATA") {
            Some(a) => PathBuf::from(a),
            None => self.home.join("AppData").join("Local"),
        }
    }

    /// Per-OS "application support" directory for Electron-style apps.
    pub fn app_support(&self) -> PathBuf {
        match self.os {
            Os::Mac => self.home.join("Library").join("Application Support"),
            Os::Windows => self.app_data_roaming(),
            Os::Linux => match self.var("XDG_CONFIG_HOME") {
                Some(x) => PathBuf::from(x),
                None => self.home.join(".config"),
            },
        }
    }

    /// `CLAUDE_CONFIG_DIR` or `~/.claude`.
    pub fn claude_config_dir(&self) -> PathBuf {
        match self.var("CLAUDE_CONFIG_DIR") {
            Some(d) => PathBuf::from(d),
            None => self.home.join(".claude"),
        }
    }

    /// `$CLAUDE_CONFIG_DIR/.claude.json` when the variable is set, else `~/.claude.json`
    /// (documented at code.claude.com/docs/en/claude-directory).
    pub fn claude_json(&self) -> PathBuf {
        match self.var("CLAUDE_CONFIG_DIR") {
            Some(d) => Path::new(d).join(".claude.json"),
            None => self.home.join(".claude.json"),
        }
    }

    /// Candidate data dirs of the Claude desktop app (first existing wins in detection).
    pub fn claude_desktop_dirs(&self) -> Vec<PathBuf> {
        let mut v = vec![self.app_support().join("Claude")];
        if self.os == Os::Windows {
            // MSIX installs redirect %APPDATA%\Claude to
            // %LOCALAPPDATA%\Packages\Claude_<publisher>\LocalCache\Roaming\Claude
            let pk = self.local_app_data().join("Packages");
            if let Ok(rd) = std::fs::read_dir(&pk) {
                let mut found: Vec<PathBuf> = rd
                    .flatten()
                    .filter(|e| e.file_name().to_string_lossy().starts_with("Claude_"))
                    .map(|e| e.path().join("LocalCache").join("Roaming").join("Claude"))
                    .collect();
                found.sort();
                v.extend(found);
            }
        }
        v
    }

    /// `CODEX_HOME` or `~/.codex` (codex-rs/utils/home-dir/src/lib.rs).
    pub fn codex_home(&self) -> PathBuf {
        match self.var("CODEX_HOME") {
            Some(d) => PathBuf::from(d),
            None => self.home.join(".codex"),
        }
    }

    /// `COPILOT_HOME` or `~/.copilot` (docs.github.com cli-config-dir-reference).
    pub fn copilot_home(&self) -> PathBuf {
        match self.var("COPILOT_HOME") {
            Some(d) => PathBuf::from(d),
            None => self.home.join(".copilot"),
        }
    }

    /// VS Code stable `User` dir.
    pub fn vscode_user_dir(&self) -> PathBuf {
        self.app_support().join("Code").join("User")
    }

    /// VS Code stable application-shared storage DB
    /// (`~/.vscode-shared/sharedStorage/state.vscdb`, observed on macOS).
    pub fn vscode_shared_storage(&self) -> PathBuf {
        self.home
            .join(".vscode-shared")
            .join("sharedStorage")
            .join("state.vscdb")
    }

    pub fn journal_root(&self) -> PathBuf {
        self.data_dir.join("journal")
    }
}

fn home_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(p) = std::env::var("USERPROFILE") {
            return PathBuf::from(p);
        }
    }
    std::env::var("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_locations() {
        let mut e = Env::fake("C:\\Users\\x", Os::Windows);
        e.vars
            .insert("APPDATA".into(), "C:\\Users\\x\\AppData\\Roaming".into());
        assert_eq!(
            e.vscode_user_dir(),
            PathBuf::from("C:\\Users\\x\\AppData\\Roaming")
                .join("Code")
                .join("User")
        );
        assert_eq!(
            e.claude_json(),
            PathBuf::from("C:\\Users\\x").join(".claude.json")
        );
    }

    #[test]
    fn claude_config_dir_override_moves_claude_json() {
        let mut e = Env::fake("/h", Os::Mac);
        e.vars.insert("CLAUDE_CONFIG_DIR".into(), "/cfg".into());
        assert_eq!(e.claude_config_dir(), PathBuf::from("/cfg"));
        assert_eq!(e.claude_json(), PathBuf::from("/cfg/.claude.json"));
    }

    #[test]
    fn mac_locations() {
        let e = Env::fake("/h", Os::Mac);
        assert_eq!(
            e.vscode_user_dir(),
            PathBuf::from("/h/Library/Application Support/Code/User")
        );
        assert_eq!(e.codex_home(), PathBuf::from("/h/.codex"));
        assert_eq!(e.copilot_home(), PathBuf::from("/h/.copilot"));
    }
}
