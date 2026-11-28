//! GitHub Copilot CLI — `~/.copilot` (or `COPILOT_HOME`; XDG locations are
//! no longer used per docs.github.com cli-config-dir-reference).
//!
//! Verified on the dev Mac (2026-11-28):
//! - `session-state/<uuid>/workspace.yaml`: flat `key: value` lines; path keys
//!   `cwd` (always) and `git_root` (when in a repo).
//! - `session-store.db` (schema_version 10): `sessions.cwd`,
//!   `session_files.file_path`, `forge_skill_proposals.git_root_path`
//!   (plus an FTS5 `search_index`, which is not touched).
//! - `permissions-config.json`: `{"locations": {"<abs path>": {...}}}`.
//! - `sidebar-sessions-state/<sha256(cwd)>.json`: `{schemaVersion, cwd, sessionIds}`.
//! - Full mode adds `events.jsonl`, `vscode.metadata.json`,
//!   `vscode.requests.metadata.json`, `rewind-snapshots/index.json` and
//!   `vscode.session.metadata.cache.json`.

use super::{mode_of, Adapter, Builder};
use crate::env::Env;
use crate::paths::PathMapping;
use crate::plan::{
    AdapterPlan, ChangeKind, Detection, FileFormat, KeySpec, Options, RewriteMode, SqlEdit,
    ValueTransform,
};
use crate::Result;
use sha2::Digest;
use std::path::Path;

pub struct CopilotCli;

pub const YAML_KEYS: &[&str] = &["cwd", "git_root"];

fn yaml_value(raw: &str, key: &str) -> Option<String> {
    for line in raw.lines() {
        if let Some(v) = line.strip_prefix(key).and_then(|r| r.strip_prefix(':')) {
            let v = v.trim();
            let v = if (v.starts_with('\'') && v.ends_with('\''))
                || (v.starts_with('"') && v.ends_with('"'))
            {
                &v[1..v.len().saturating_sub(1).max(1)]
            } else {
                v
            };
            return Some(v.to_string());
        }
    }
    None
}

pub fn sidebar_name(cwd: &str) -> String {
    let d = sha2::Sha256::digest(cwd.as_bytes());
    let h: String = d.iter().map(|b| format!("{b:02x}")).collect();
    format!("{h}.json")
}

fn db_session_ids(db: &Path, map: &PathMapping) -> Vec<String> {
    let Ok(c) =
        rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
    else {
        return vec![];
    };
    let Ok(mut st) = c.prepare("SELECT id, cwd FROM sessions") else {
        return vec![];
    };
    let rows = st.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
    });
    match rows {
        Ok(r) => r
            .flatten()
            .filter(|(_, cwd)| cwd.as_deref().is_some_and(|c| map.matches(c)))
            .map(|(id, _)| id)
            .collect(),
        Err(_) => vec![],
    }
}

impl Adapter for CopilotCli {
    fn id(&self) -> &'static str {
        "copilot-cli"
    }
    fn display_name(&self) -> &'static str {
        "GitHub Copilot CLI"
    }
    fn detect(&self, env: &Env) -> Detection {
        let h = env.copilot_home();
        Detection {
            installed: h.join("session-state").is_dir() || h.join("session-store.db").is_file(),
            data_dir: Some(h),
            notes: vec![],
        }
    }
    fn process_names(&self, _env: &Env) -> Vec<&'static str> {
        vec!["copilot", "cmd:@github/copilot"]
    }

    fn scan(&self, env: &Env, map: &PathMapping, opts: &Options) -> Result<AdapterPlan> {
        let mut b = Builder::new(self.id(), map);
        let mode = mode_of(opts);
        let home = env.copilot_home();
        let mut ids: Vec<String> = Vec::new();
        let mut dirs: Vec<_> = std::fs::read_dir(home.join("session-state"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();
        for d in dirs {
            let ws = d.join("workspace.yaml");
            let Ok(raw) = std::fs::read_to_string(&ws) else {
                continue;
            };
            let Some(cwd) = yaml_value(&raw, "cwd") else {
                b.warn(format!("{}: no cwd; left untouched", ws.display()));
                continue;
            };
            if !map.matches(&cwd) {
                continue;
            }
            b.plan.sessions_found += 1;
            if let Some(id) = d.file_name().and_then(|n| n.to_str()) {
                ids.push(id.to_string());
            }
            b.rewrite(
                &ws,
                FileFormat::Yaml,
                RewriteMode::Structured,
                KeySpec::values(YAML_KEYS),
            );
            if mode == RewriteMode::Full {
                let ev = d.join("events.jsonl");
                if ev.is_file() {
                    b.rewrite(
                        &ev,
                        FileFormat::Jsonl,
                        RewriteMode::Full,
                        KeySpec::default(),
                    );
                }
                for f in [
                    d.join("vscode.metadata.json"),
                    d.join("vscode.requests.metadata.json"),
                    d.join("rewind-snapshots").join("index.json"),
                ] {
                    if f.is_file() {
                        b.rewrite(&f, FileFormat::Json, RewriteMode::Full, KeySpec::default());
                    }
                }
            }
        }

        let db = home.join("session-store.db");
        if db.is_file() {
            for id in db_session_ids(&db, map) {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
            let mut edits = vec![
                SqlEdit {
                    table: "sessions".into(),
                    column: "cwd".into(),
                    transform: ValueTransform::Path,
                    filter_column: None,
                    filter_values: vec![],
                },
                SqlEdit {
                    table: "forge_skill_proposals".into(),
                    column: "git_root_path".into(),
                    transform: ValueTransform::Path,
                    filter_column: None,
                    filter_values: vec![],
                },
            ];
            if !ids.is_empty() {
                edits.push(SqlEdit {
                    table: "session_files".into(),
                    column: "file_path".into(),
                    transform: ValueTransform::Path,
                    filter_column: Some("session_id".into()),
                    filter_values: ids.clone(),
                });
            }
            b.sqlite(&db, edits, None);
        }

        let perms = home.join("permissions-config.json");
        if perms.is_file() {
            b.rewrite(
                &perms,
                FileFormat::Json,
                RewriteMode::Structured,
                KeySpec::default().with_maps(&["locations"]),
            );
        }

        let side = home.join("sidebar-sessions-state");
        for f in super::files_with_ext(&side, "json") {
            let Some(cwd) = std::fs::read_to_string(&f)
                .ok()
                .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                .and_then(|v| v.get("cwd").and_then(|c| c.as_str()).map(String::from))
            else {
                continue;
            };
            let Some(new_cwd) = map.map_path(&cwd) else {
                continue;
            };
            let target = side.join(sidebar_name(&new_cwd));
            if f.file_name().and_then(|n| n.to_str()) != Some(sidebar_name(&cwd).as_str()) {
                b.warn(format!(
                    "{}: file name is not sha256(cwd); left untouched",
                    f.display()
                ));
                continue;
            }
            if target.exists() {
                b.warn(format!(
                    "{} already exists; sidebar state for {cwd} left untouched",
                    target.display()
                ));
                continue;
            }
            b.rewrite(
                &f,
                FileFormat::Json,
                RewriteMode::Structured,
                KeySpec::values(&["cwd"]),
            );
            b.push(
                ChangeKind::RenamePath {
                    from: f.clone(),
                    to: target,
                },
                format!("Re-key Copilot sidebar state for {new_cwd}"),
                false,
            );
        }

        if mode == RewriteMode::Full {
            let cache = home.join("vscode.session.metadata.cache.json");
            if cache.is_file() {
                b.rewrite(
                    &cache,
                    FileFormat::Json,
                    RewriteMode::Full,
                    KeySpec::default(),
                );
            }
        }
        Ok(b.finish())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yaml_values() {
        let y = "id: a\ncwd: /x/y\ngit_root: '/x'\n";
        assert_eq!(yaml_value(y, "cwd").as_deref(), Some("/x/y"));
        assert_eq!(yaml_value(y, "git_root").as_deref(), Some("/x"));
        assert_eq!(yaml_value(y, "nope"), None);
    }
}
