//! OpenAI Codex — `~/.codex` (or `CODEX_HOME`).
//!
//! Not installed on the dev Mac; formats taken from github.com/openai/codex
//! `main` @ 065e18b0 (2026-11-28):
//! - `codex-rs/utils/home-dir/src/lib.rs` — `CODEX_HOME` / `~/.codex`.
//! - `codex-rs/rollout/src/recorder.rs`, `rollout_file_name.rs` —
//!   `sessions/YYYY/MM/DD/rollout-<ts>-<uuid>.jsonl`, flat `archived_sessions/`.
//! - `codex-rs/history/src/lib.rs` (`RolloutLine`), `codex-rs/protocol/src/protocol.rs`
//!   (`SessionMeta`, `TurnContextItem`) — lines are
//!   `{"timestamp", "type": "session_meta"|"turn_context"|..., "payload": {...}}`;
//!   `payload.cwd`, `runtime_workspace_roots`, `sandbox_policy.writable_roots`,
//!   `permission_profile...entries[].path.path`; `exec_command_begin.cwd` is a `file://` URI.
//! - `codex-rs/rollout/src/compression.rs` — optional `.jsonl.zst` (feature-gated, off by
//!   default): reported and skipped.
//! - `codex-rs/config/src/loader/mod.rs` — `[projects."<path>"] trust_level`;
//!   keys lowercased on Windows.
//! - `codex-rs/state/migrations/0001_threads.sql`, `0049_projects.sql` —
//!   `state_5.sqlite`: `threads.cwd`, `threads.sandbox_policy` (JSON), `project_roots.path`.
//! - `thread_history_1.sqlite` stores byte offsets into rollouts for paginated
//!   history; rollouts with projection rows are reported and skipped, because
//!   rewriting would invalidate the offsets.

use super::{mode_of, walk_files, Adapter, Builder};
use crate::env::{Env, Os};
use crate::paths::PathMapping;
use crate::plan::{
    AdapterPlan, Detection, FileFormat, KeySpec, Options, RewriteMode, SqlEdit, ValueTransform,
};
use crate::Result;
use std::collections::BTreeSet;
use std::io::BufRead;
use std::path::{Path, PathBuf};

pub struct Codex;

pub const ROLLOUT_KEYS: &[&str] = &[
    "cwd",
    "writable_roots",
    "runtime_workspace_roots",
    "path",
    "workdir",
];
pub const STATE_DB: &str = "state_5.sqlite";
pub const THREAD_HISTORY_DB: &str = "thread_history_1.sqlite";

fn sqlite_home(env: &Env, home: &Path) -> PathBuf {
    if let Some(d) = env.var("CODEX_SQLITE_HOME") {
        return PathBuf::from(d);
    }
    if let Ok(raw) = std::fs::read_to_string(home.join("config.toml")) {
        if let Ok(doc) = raw.parse::<toml_edit::DocumentMut>() {
            if let Some(s) = doc.get("sqlite_home").and_then(|i| i.as_str()) {
                return PathBuf::from(s);
            }
        }
    }
    home.to_path_buf()
}

/// `(thread id, cwd)` from a rollout's `session_meta` line.
fn rollout_meta(f: &Path) -> Option<(String, String)> {
    let file = std::fs::File::open(f).ok()?;
    for line in std::io::BufReader::new(file).lines().take(50) {
        let line = line.ok()?;
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        if v.get("type").and_then(|t| t.as_str()) == Some("session_meta") {
            let p = v.get("payload")?;
            let cwd = p.get("cwd")?.as_str()?.to_string();
            let id = p
                .get("id")
                .or_else(|| p.get("session_id"))
                .and_then(|i| i.as_str())
                .unwrap_or_default()
                .to_string();
            return Some((id, cwd));
        }
    }
    None
}

fn projected_threads(db: &Path) -> BTreeSet<String> {
    let mut s = BTreeSet::new();
    let Ok(c) =
        rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
    else {
        return s;
    };
    if let Ok(mut st) = c.prepare("SELECT DISTINCT thread_id FROM thread_history_projection_state")
    {
        if let Ok(rows) = st.query_map([], |r| r.get::<_, String>(0)) {
            s.extend(rows.flatten());
        }
    }
    s
}

impl Adapter for Codex {
    fn id(&self) -> &'static str {
        "codex"
    }
    fn display_name(&self) -> &'static str {
        "Codex"
    }
    fn detect(&self, env: &Env) -> Detection {
        let h = env.codex_home();
        Detection {
            installed: h.join("sessions").is_dir()
                || h.join("config.toml").is_file()
                || h.join(STATE_DB).is_file(),
            data_dir: Some(h),
            notes: vec!["Format from upstream source; not verified against a local install".into()],
        }
    }
    fn process_names(&self, _env: &Env) -> Vec<&'static str> {
        vec![
            "codex",
            "codex-app-server",
            "cmd:@openai/codex",
            "exe:Codex.app/",
        ]
    }

    fn scan(&self, env: &Env, map: &PathMapping, opts: &Options) -> Result<AdapterPlan> {
        let mut b = Builder::new(self.id(), map);
        let mode = mode_of(opts);
        let home = env.codex_home();
        let sq = sqlite_home(env, &home);
        let projected = projected_threads(&sq.join(THREAD_HISTORY_DB));
        let mut thread_ids: Vec<String> = Vec::new();
        let mut files = walk_files(&home.join("sessions"), &["jsonl", "zst"]);
        files.extend(walk_files(
            &home.join("archived_sessions"),
            &["jsonl", "zst"],
        ));
        for f in files {
            let name = f
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_string();
            if !name.starts_with("rollout-") {
                continue;
            }
            if name.ends_with(".zst") {
                b.warn(format!(
                    "{}: compressed rollout (.jsonl.zst) is not supported; left untouched",
                    f.display()
                ));
                continue;
            }
            let Some((id, cwd)) = rollout_meta(&f) else {
                b.warn(format!(
                    "{}: no session_meta line found; left untouched",
                    f.display()
                ));
                continue;
            };
            if !map.matches(&cwd) {
                continue;
            }
            b.plan.sessions_found += 1;
            if !id.is_empty() {
                thread_ids.push(id.clone());
            }
            if projected.contains(&id) {
                b.warn(format!(
                    "{}: thread uses paginated history (byte offsets in {THREAD_HISTORY_DB}); \
                     transcript left untouched, index still updated",
                    f.display()
                ));
                continue;
            }
            b.rewrite(&f, FileFormat::Jsonl, mode, KeySpec::values(ROLLOUT_KEYS));
        }

        let cfg = home.join("config.toml");
        if cfg.is_file() {
            let mut keys = KeySpec::default().with_maps(&["projects"]);
            keys.lowercase_new_keys = env.os == Os::Windows;
            b.rewrite(&cfg, FileFormat::Toml, RewriteMode::Structured, keys);
        }

        // unknown state DB versions are reported, never guessed at
        if let Ok(rd) = std::fs::read_dir(&sq) {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().to_string();
                if n.starts_with("state_") && n.ends_with(".sqlite") && n != STATE_DB {
                    b.warn(format!(
                        "{}: unknown Codex state DB version; left untouched",
                        e.path().display()
                    ));
                }
            }
        }
        let db = sq.join(STATE_DB);
        if db.is_file() {
            let mut edits = vec![
                SqlEdit {
                    table: "threads".into(),
                    column: "cwd".into(),
                    transform: ValueTransform::Path,
                    filter_column: None,
                    filter_values: vec![],
                },
                SqlEdit {
                    table: "threads".into(),
                    column: "sandbox_policy".into(),
                    transform: ValueTransform::Json {
                        mode: RewriteMode::Structured,
                        keys: KeySpec::values(&["writable_roots"]),
                    },
                    filter_column: None,
                    filter_values: vec![],
                },
                SqlEdit {
                    table: "project_roots".into(),
                    column: "path".into(),
                    transform: ValueTransform::Path,
                    filter_column: None,
                    filter_values: vec![],
                },
            ];
            if mode == RewriteMode::Full && !thread_ids.is_empty() {
                for col in ["title", "first_user_message", "preview"] {
                    edits.push(SqlEdit {
                        table: "threads".into(),
                        column: col.into(),
                        transform: ValueTransform::Text,
                        filter_column: Some("id".into()),
                        filter_values: thread_ids.clone(),
                    });
                }
            }
            b.sqlite(&db, edits, None);
        }
        Ok(b.finish())
    }
}
