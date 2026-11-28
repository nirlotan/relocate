//! Tool adapters. Adapters only *describe* changes; the executor applies them.

use crate::env::Env;
use crate::paths::PathMapping;
use crate::plan::{
    AdapterPlan, Change, ChangeKind, Detection, FileFormat, KeySpec, Options, RewriteMode, SqlEdit,
    Warning,
};
use crate::rewrite;
use crate::Result;
use std::path::{Path, PathBuf};

pub mod claude_code;
pub mod claude_desktop;
pub mod codex;
pub mod copilot_cli;
pub mod vscode;

pub trait Adapter: Send + Sync {
    fn id(&self) -> &'static str;
    fn display_name(&self) -> &'static str;
    fn detect(&self, env: &Env) -> Detection;
    /// Process patterns (see [`crate::procs`]) that must not be running.
    fn process_names(&self, env: &Env) -> Vec<&'static str>;
    /// Whether "tool is running" may be overridden by the user.
    fn running_overridable(&self) -> bool {
        true
    }
    fn scan(&self, env: &Env, map: &PathMapping, opts: &Options) -> Result<AdapterPlan>;
    /// Resolve a [`ChangeKind::LateBound`] placeholder after the folder move.
    fn resolve_late(
        &self,
        _env: &Env,
        _map: &PathMapping,
        _opts: &Options,
        _token: &str,
    ) -> Result<AdapterPlan> {
        Ok(AdapterPlan::default())
    }
}

pub fn all() -> Vec<Box<dyn Adapter>> {
    vec![
        Box::new(claude_code::ClaudeCode),
        Box::new(claude_desktop::ClaudeDesktop),
        Box::new(codex::Codex),
        Box::new(vscode::VsCode),
        Box::new(copilot_cli::CopilotCli),
    ]
}

pub fn by_id(id: &str) -> Option<Box<dyn Adapter>> {
    all().into_iter().find(|a| a.id() == id)
}

pub fn mode_of(opts: &Options) -> RewriteMode {
    if opts.deep_rewrite {
        RewriteMode::Full
    } else {
        RewriteMode::Structured
    }
}

/// Helper that accumulates changes/warnings for one adapter.
pub struct Builder<'a> {
    pub id: &'static str,
    pub map: &'a PathMapping,
    pub plan: AdapterPlan,
}

impl<'a> Builder<'a> {
    pub fn new(id: &'static str, map: &'a PathMapping) -> Self {
        Builder {
            id,
            map,
            plan: AdapterPlan::default(),
        }
    }

    pub fn warn(&mut self, msg: impl Into<String>) {
        self.plan.warnings.push(Warning::new(self.id, msg));
    }

    pub fn push(&mut self, kind: ChangeKind, summary: impl Into<String>, late_bound: bool) {
        self.plan.changes.push(Change {
            adapter: self.id.to_string(),
            kind,
            summary: summary.into(),
            late_bound,
        });
    }

    /// Scan a file and add a `RewriteFile` change if it has hits. Parse
    /// failures are reported and the file is left untouched.
    pub fn rewrite(
        &mut self,
        path: &Path,
        format: FileFormat,
        mode: RewriteMode,
        keys: KeySpec,
    ) -> usize {
        match rewrite::scan_file(path, format, mode, &keys, self.map) {
            Ok(o) => {
                for n in &o.notes {
                    self.warn(format!("{}: {}", path.display(), n));
                }
                if o.hits > 0 {
                    self.push(
                        ChangeKind::RewriteFile {
                            path: path.to_path_buf(),
                            format,
                            mode,
                            keys,
                            hits: o.hits,
                        },
                        format!("Update {} path reference(s) in {}", o.hits, path.display()),
                        false,
                    );
                }
                o.hits
            }
            Err(e) => {
                self.warn(format!(
                    "{}: not recognised ({e}); left untouched",
                    path.display()
                ));
                0
            }
        }
    }

    /// Scan a SQLite DB and add a `SqliteUpdate` if it has hits.
    pub fn sqlite(
        &mut self,
        db: &Path,
        edits: Vec<SqlEdit>,
        refresh_copy: Option<PathBuf>,
    ) -> usize {
        if let Some(w) = wal_note(db) {
            self.warn(w);
        }
        match rewrite::sqlite_apply(db, &edits, self.map, false) {
            Ok(o) => {
                for n in &o.notes {
                    self.warn(n.clone());
                }
                if o.hits > 0 {
                    self.push(
                        ChangeKind::SqliteUpdate {
                            db: db.to_path_buf(),
                            statements: edits,
                            hits: o.hits,
                            refresh_copy,
                        },
                        format!("Update {} value(s) in database {}", o.hits, db.display()),
                        false,
                    );
                }
                o.hits
            }
            Err(e) => {
                self.warn(format!(
                    "{}: could not read database ({e}); left untouched",
                    db.display()
                ));
                0
            }
        }
    }

    pub fn finish(self) -> AdapterPlan {
        self.plan
    }
}

/// A non-empty `-wal` file means un-checkpointed writes (often: app running).
pub fn wal_note(db: &Path) -> Option<String> {
    let wal = PathBuf::from(format!("{}-wal", db.display()));
    match std::fs::metadata(&wal) {
        Ok(m) if m.len() > 0 => Some(format!(
            "{} has an active write-ahead log; make sure the app that owns it is closed",
            db.display()
        )),
        _ => None,
    }
}

/// Paths of the SQLite sidecar files that must be backed up with a DB.
pub fn sqlite_sidecars(db: &Path) -> Vec<PathBuf> {
    vec![
        db.to_path_buf(),
        PathBuf::from(format!("{}-wal", db.display())),
        PathBuf::from(format!("{}-shm", db.display())),
        PathBuf::from(format!("{}-journal", db.display())),
    ]
}

/// Files directly in `dir` with extension `ext` (sorted).
pub fn files_with_ext(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|e| e == ext))
        .collect();
    v.sort();
    v
}

/// All files under `dir` (recursive) with one of the extensions (sorted).
pub fn walk_files(dir: &Path, exts: &[&str]) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = walkdir::WalkDir::new(dir)
        .follow_links(false)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
        .map(|e| e.into_path())
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| exts.contains(&e))
        })
        .collect();
    v.sort();
    v
}
