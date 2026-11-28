//! Claude desktop app (Code tab) — `~/Library/Application Support/Claude`,
//! `%APPDATA%\Claude`, or the MSIX-redirected
//! `%LOCALAPPDATA%\Packages\Claude_*\LocalCache\Roaming\Claude`.
//!
//! Verified on the dev Mac (2026-11-28):
//! `claude-code-sessions/<accountId>/<orgId>/local_<uuid>.json` (compact JSON)
//! with `cwd`, `originCwd`, `folderPlace.{cwd,realPath}`, `gitAnchors[].{gitRoot,commonDir}`,
//! `gitAnchorsFolderRealpath`, `shellFolders[]`; `git-worktrees.json`
//! (tab-indented) with path-keyed maps `untrackedDirGc.{cwds,roots,sightings}`,
//! `originUrls` (values carry `commonDir`) and `originPins` (values carry `folder`).
//! Chromium stores (IndexedDB, Local Storage, ...) are never touched.

use super::{mode_of, walk_files, Adapter, Builder};
use crate::env::{Env, Os};
use crate::paths::PathMapping;
use crate::plan::{AdapterPlan, Detection, FileFormat, KeySpec, Options, RewriteMode};
use crate::Result;
use std::path::PathBuf;

pub struct ClaudeDesktop;

pub const SESSION_KEYS: &[&str] = &[
    "cwd",
    "originCwd",
    "gitAnchorsFolderRealpath",
    "realPath",
    "gitRoot",
    "commonDir",
    "shellFolders",
];

fn dirs(env: &Env) -> Vec<PathBuf> {
    env.claude_desktop_dirs()
        .into_iter()
        .filter(|d| {
            d.join("claude-code-sessions").is_dir() || d.join("git-worktrees.json").is_file()
        })
        .collect()
}

impl Adapter for ClaudeDesktop {
    fn id(&self) -> &'static str {
        "claude-desktop"
    }
    fn display_name(&self) -> &'static str {
        "Claude app"
    }
    fn detect(&self, env: &Env) -> Detection {
        let d = dirs(env);
        Detection {
            installed: !d.is_empty(),
            data_dir: d
                .first()
                .cloned()
                .or_else(|| env.claude_desktop_dirs().into_iter().next()),
            notes: if d.len() > 1 {
                vec![format!("{} data folders found", d.len())]
            } else {
                vec![]
            },
        }
    }
    fn process_names(&self, env: &Env) -> Vec<&'static str> {
        match env.os {
            Os::Windows => vec![
                "exe:AnthropicClaude",
                r"exe:\WindowsApps\Claude",
                r"exe:\Packages\Claude_",
                "cowork-svc",
            ],
            _ => vec!["Claude", "exe:Claude.app/Contents/MacOS/Claude"],
        }
    }
    fn running_overridable(&self) -> bool {
        false
    }

    fn scan(&self, env: &Env, map: &PathMapping, opts: &Options) -> Result<AdapterPlan> {
        let mut b = Builder::new(self.id(), map);
        let mode = mode_of(opts);
        for root in dirs(env) {
            for f in walk_files(&root.join("claude-code-sessions"), &["json"]) {
                let is_session = f
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("local_"));
                if !is_session {
                    continue;
                }
                let v: serde_json::Value = match std::fs::read_to_string(&f)
                    .ok()
                    .and_then(|s| serde_json::from_str(&s).ok())
                {
                    Some(v) => v,
                    None => {
                        b.warn(format!("{}: not recognised; left untouched", f.display()));
                        continue;
                    }
                };
                let owns = ["cwd", "originCwd"]
                    .iter()
                    .filter_map(|k| v.get(*k).and_then(|x| x.as_str()))
                    .chain(
                        v.get("folderPlace")
                            .and_then(|p| p.get("cwd"))
                            .and_then(|x| x.as_str()),
                    )
                    .any(|p| map.matches(p));
                if !owns {
                    continue;
                }
                b.plan.sessions_found += 1;
                b.rewrite(&f, FileFormat::Json, mode, KeySpec::values(SESSION_KEYS));
            }
            let gw = root.join("git-worktrees.json");
            if gw.is_file() {
                b.rewrite(
                    &gw,
                    FileFormat::Json,
                    RewriteMode::Structured,
                    KeySpec::values(&["commonDir", "folder"]).with_maps(&[
                        "cwds",
                        "roots",
                        "sightings",
                        "originUrls",
                        "originPins",
                    ]),
                );
            }
        }
        Ok(b.finish())
    }
}
