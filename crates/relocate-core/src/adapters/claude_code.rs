//! Claude Code CLI — `~/.claude` (or `CLAUDE_CONFIG_DIR`) and `~/.claude.json`.
//!
//! Verified on the dev Mac (2026-11-28): `projects/<encoded>/` holds
//! `<sessionId>.jsonl`, `<sessionId>/subagents/*.jsonl`, `memory/*.md`; lines
//! carry `cwd` plus the other path keys below; a dir may hold sessions with
//! several cwds (its identity is the cwd that encodes to the dir name).
//! Encoding (`sanitizePath`, 200-char limit + hash) per the CLI source.

use super::{mode_of, walk_files, Adapter, Builder};
use crate::env::Env;
use crate::paths::{claude_dir_matches, claude_encode, PathMapping, CLAUDE_MAX_SANITIZED};
use crate::plan::{AdapterPlan, ChangeKind, Detection, FileFormat, KeySpec, Options, RewriteMode};
use crate::Result;
use std::collections::BTreeSet;
use std::io::BufRead;
use std::path::Path;

pub struct ClaudeCode;

/// Keys whose values are paths in transcript lines (observed).
pub const TRANSCRIPT_KEYS: &[&str] = &[
    "cwd",
    "relocatedCwd",
    "realParentDir",
    "filePath",
    "file_path",
    "workingDirectory",
    "additionalWorkingDirectories",
    "root",
    "live_cwd",
    "trackingPath",
];

pub fn transcript_keys() -> KeySpec {
    KeySpec::values(TRANSCRIPT_KEYS).with_maps(&["trackedFileBackups"])
}

/// First `cwd` of each top-level session file in a project dir.
fn session_cwds(dir: &Path) -> (usize, Vec<String>) {
    let mut n = 0;
    let mut cwds = Vec::new();
    for f in super::files_with_ext(dir, "jsonl") {
        n += 1;
        let Ok(file) = std::fs::File::open(&f) else {
            continue;
        };
        for line in std::io::BufReader::new(file).lines().take(2000) {
            let Ok(line) = line else { break };
            if !line.contains("\"cwd\"") {
                continue;
            }
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) {
                if let Some(c) = v.get("cwd").and_then(|c| c.as_str()) {
                    cwds.push(c.to_string());
                    break;
                }
            }
        }
    }
    (n, cwds)
}

impl Adapter for ClaudeCode {
    fn id(&self) -> &'static str {
        "claude-code"
    }
    fn display_name(&self) -> &'static str {
        "Claude Code"
    }
    fn detect(&self, env: &Env) -> Detection {
        let d = env.claude_config_dir();
        Detection {
            installed: d.join("projects").is_dir() || env.claude_json().is_file(),
            data_dir: Some(d),
            notes: vec![],
        }
    }
    fn process_names(&self, _env: &Env) -> Vec<&'static str> {
        vec![
            "claude",
            "cmd:@anthropic-ai/claude-code",
            "cmd:claude-code/cli.js",
        ]
    }

    fn scan(&self, env: &Env, map: &PathMapping, opts: &Options) -> Result<AdapterPlan> {
        let mut b = Builder::new(self.id(), map);
        let mode = mode_of(opts);
        let projects = env.claude_config_dir().join("projects");
        let mut planned_targets: BTreeSet<String> = BTreeSet::new();
        let mut dirs: Vec<_> = std::fs::read_dir(&projects)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().is_dir())
            .collect();
        dirs.sort_by_key(|e| e.file_name());
        let olds: Vec<&String> = std::iter::once(&map.old)
            .chain(map.old_aliases.iter())
            .collect();
        for e in dirs {
            let name = e.file_name().to_string_lossy().to_string();
            let dir = e.path();
            let (n_sessions, cwds) = session_cwds(&dir);
            let identity = cwds
                .iter()
                .find(|c| claude_dir_matches(&name, c))
                .cloned()
                .or_else(|| {
                    olds.iter()
                        .find(|o| claude_dir_matches(&name, o))
                        .map(|o| o.to_string())
                });
            let Some(identity) = identity else {
                if cwds.is_empty()
                    && olds
                        .iter()
                        .any(|o| name.starts_with(&format!("{}-", claude_encode(o))))
                {
                    b.warn(format!(
                        "{} has no sessions, so its project path cannot be determined; left untouched",
                        dir.display()
                    ));
                }
                continue;
            };
            let Some(new_identity) = map.map_path(&identity) else {
                continue;
            };
            b.plan.sessions_found += n_sessions;
            for f in walk_files(&dir, &["jsonl"]) {
                b.rewrite(&f, FileFormat::Jsonl, mode, transcript_keys());
            }
            if mode == RewriteMode::Full {
                for f in walk_files(&dir.join("memory"), &["md"]) {
                    b.rewrite(&f, FileFormat::Text, mode, KeySpec::default());
                }
            }
            let new_name = claude_encode(&new_identity);
            if new_name.len() > CLAUDE_MAX_SANITIZED {
                b.warn(format!(
                    "{new_identity} is longer than Claude Code's {CLAUDE_MAX_SANITIZED}-character limit; \
                     the directory gets a hash suffix that Claude Code finds by prefix"
                ));
            }
            if new_name == name {
                continue;
            }
            let target = projects.join(&new_name);
            if target.exists() || planned_targets.contains(&new_name) {
                b.push(
                    ChangeKind::MergeDir {
                        from: dir.clone(),
                        to: target.clone(),
                        only: vec![],
                    },
                    format!("Merge project history {name} into existing {new_name}"),
                    false,
                );
            } else {
                b.push(
                    ChangeKind::RenamePath {
                        from: dir.clone(),
                        to: target,
                    },
                    format!("Rename project history {name} → {new_name}"),
                    false,
                );
            }
            planned_targets.insert(new_name);
        }

        let cj = env.claude_json();
        if cj.is_file() {
            b.rewrite(
                &cj,
                FileFormat::Json,
                RewriteMode::Structured,
                KeySpec::default().with_maps(&["projects"]),
            );
        }
        let hist = env.claude_config_dir().join("history.jsonl");
        if hist.is_file() {
            b.rewrite(
                &hist,
                FileFormat::Jsonl,
                RewriteMode::Structured,
                KeySpec::values(&["project"]),
            );
        }
        Ok(b.finish())
    }
}
