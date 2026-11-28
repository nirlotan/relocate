//! Journaled executor with rollback, and undo.

use crate::adapters;
use crate::env::Env;
use crate::journal::{self, Journal, Saved, Status, Step};
use crate::plan::{Change, ChangeKind, Mode, Plan, Warning};
use crate::{fsmove, rewrite, scan, Error, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Progress {
    Phase {
        name: String,
    },
    Step {
        done: usize,
        total: usize,
        summary: String,
    },
    Copy {
        files_done: u64,
        files_total: u64,
    },
}

#[derive(Default)]
pub struct Hooks<'a> {
    /// Test hook: fail right after the k-th journaled step (1-based).
    pub fail_after_step: Option<usize>,
    pub progress: Option<&'a mut dyn FnMut(Progress)>,
    /// Set to request cancellation; honoured until the commit point (the
    /// journal is rolled back).
    pub cancel: Option<&'a std::sync::atomic::AtomicBool>,
}

impl Hooks<'_> {
    fn cancelled(&self) -> bool {
        self.cancel
            .is_some_and(|c| c.load(std::sync::atomic::Ordering::SeqCst))
    }

    fn emit(&mut self, p: Progress) {
        if let Some(f) = self.progress.as_mut() {
            f(p);
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecReport {
    pub journal_id: String,
    pub steps: usize,
    pub changes_applied: usize,
    pub warnings: Vec<Warning>,
    pub copied: bool,
}

struct Run<'a, 'h> {
    j: Journal,
    applied: Vec<Step>,
    hooks: &'a mut Hooks<'h>,
    warnings: Vec<Warning>,
}

impl Run<'_, '_> {
    fn record(&mut self, s: Step) -> Result<()> {
        self.j.append(&s)?;
        self.applied.push(s);
        if self.hooks.cancelled() {
            return Err(Error::Cancelled);
        }
        if self.hooks.fail_after_step == Some(self.applied.len()) {
            return Err(Error::Other(format!(
                "injected failure after step {}",
                self.applied.len()
            )));
        }
        Ok(())
    }
}

fn backup_paths(k: &ChangeKind) -> Vec<PathBuf> {
    match k {
        ChangeKind::RewriteFile { path, .. } => vec![path.clone()],
        ChangeKind::SqliteUpdate {
            db, refresh_copy, ..
        } => {
            let mut v = adapters::sqlite_sidecars(db);
            if let Some(r) = refresh_copy {
                v.push(r.clone());
            }
            v
        }
        _ => vec![],
    }
}

fn take_backups(j: &mut Journal, changes: &[Change]) -> Result<Vec<Vec<Saved>>> {
    changes
        .iter()
        .map(|c| backup_paths(&c.kind).iter().map(|p| j.save(p)).collect())
        .collect()
}

/// Check every database can be locked for writing (nobody holds it).
fn check_db_locks(changes: &[Change]) -> Result<()> {
    for c in changes {
        if let ChangeKind::SqliteUpdate { db, .. } = &c.kind {
            let conn = rusqlite::Connection::open_with_flags(
                db,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
            )?;
            conn.busy_timeout(std::time::Duration::from_secs(2))?;
            if conn.execute_batch("BEGIN IMMEDIATE; ROLLBACK;").is_err() {
                return Err(Error::Preflight(format!(
                    "{} is in use by another program. Quit it, then press Re-check.",
                    db.display()
                )));
            }
        }
    }
    Ok(())
}

/// Execute a previewed plan. The stores are re-scanned first; if anything
/// changed since the preview, nothing is done and `Error::Changed` returned.
pub fn execute(env: &Env, plan: &Plan, hooks: &mut Hooks) -> Result<ExecReport> {
    hooks.emit(Progress::Phase {
        name: "Checking".into(),
    });
    let fresh = scan::plan_with_mapping(env, &plan.mapping, &plan.options)?;
    if fresh.fingerprint() != plan.fingerprint() {
        return Err(Error::Changed(
            "The tools' history changed since the preview. Review the changes again.".into(),
        ));
    }
    scan::ensure_not_blocked(&fresh)?;
    check_db_locks(&fresh.changes)?;

    let j = Journal::create(env, &fresh)?;
    let mut run = Run {
        j,
        applied: Vec::new(),
        hooks,
        warnings: fresh.warnings.clone(),
    };
    let mut copied = false;
    let res = run_plan(env, &fresh, &mut run, &mut copied);
    match res {
        Ok(n) => {
            run.j.set_status(Status::Committed, None)?;
            let _ = journal::prune(env);
            Ok(ExecReport {
                journal_id: run.j.id.clone(),
                steps: run.applied.len(),
                changes_applied: n,
                warnings: run.warnings,
                copied,
            })
        }
        Err(e) => {
            run.hooks.emit(Progress::Phase {
                name: "Rolling back".into(),
            });
            let steps: Vec<Step> = run.applied.clone();
            match reverse_steps(&steps) {
                Ok(()) => {
                    run.j.set_status(Status::RolledBack, Some(e.to_string()))?;
                    Err(e)
                }
                Err(re) => {
                    run.j.set_status(
                        Status::Failed,
                        Some(format!("{e}; rollback also failed: {re}")),
                    )?;
                    Err(Error::Other(format!(
                        "{e}. Rollback did not complete ({re}); see journal {} for the backups.",
                        run.j.id
                    )))
                }
            }
        }
    }
}

fn run_plan(env: &Env, plan: &Plan, run: &mut Run, copied: &mut bool) -> Result<usize> {
    let map = &plan.mapping;
    run.hooks.emit(Progress::Phase {
        name: "Backing up".into(),
    });
    let mut changes: Vec<Change> = plan.changes.clone();
    let mut saved = take_backups(&mut run.j, &changes)?;

    if run.hooks.cancelled() {
        return Err(Error::Cancelled);
    }
    if plan.options.mode == Mode::Move {
        run.hooks.emit(Progress::Phase {
            name: "Moving folder".into(),
        });
        let from = PathBuf::from(&map.old);
        let to = PathBuf::from(&map.new);
        let strategy = {
            let hooks = &mut *run.hooks;
            let mut cb = |p: fsmove::CopyProgress| {
                hooks.emit(Progress::Copy {
                    files_done: p.files_done,
                    files_total: p.files_total,
                })
            };
            fsmove::move_dir(&from, &to, plan.options.force_copy, &mut cb)?
        };
        *copied = strategy == fsmove::Strategy::Copy;
        run.record(Step::FolderMoved {
            from,
            to,
            copied: *copied,
        })?;
    }

    // resolve late-bound changes now that the destination exists
    let mut resolved: Vec<Change> = Vec::new();
    let mut keep: Vec<(Change, Vec<Saved>)> = Vec::new();
    for (c, s) in changes.drain(..).zip(saved.drain(..)) {
        if let ChangeKind::LateBound { adapter, token } = &c.kind {
            let a = adapters::by_id(adapter)
                .ok_or_else(|| Error::Other(format!("unknown adapter {adapter}")))?;
            let ap = a.resolve_late(env, map, &plan.options, token)?;
            run.warnings.extend(ap.warnings);
            resolved.extend(ap.changes);
        } else {
            keep.push((c, s));
        }
    }
    let late_saved = take_backups(&mut run.j, &resolved)?;
    keep.extend(resolved.into_iter().zip(late_saved));
    keep.sort_by_key(|(c, _)| c.kind.phase());

    run.hooks.emit(Progress::Phase {
        name: "Updating history".into(),
    });
    let total = keep.len();
    for (i, (c, s)) in keep.into_iter().enumerate() {
        run.hooks.emit(Progress::Step {
            done: i,
            total,
            summary: c.summary.clone(),
        });
        apply_change(map, &c, s, run)?;
    }
    run.hooks.emit(Progress::Step {
        done: total,
        total,
        summary: "Done".into(),
    });
    Ok(total)
}

fn write_atomic_like(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension("relocate-tmp");
    fs::write(&tmp, bytes)?;
    // flush before copying permissions: a read-only original would make the
    // temp file unopenable for writing (and so unflushable) on Windows
    crate::journal::fsync_path(&tmp)?;
    if let Ok(m) = fs::metadata(path) {
        fs::set_permissions(&tmp, m.permissions())?;
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

fn apply_change(
    map: &crate::paths::PathMapping,
    c: &Change,
    saved: Vec<Saved>,
    run: &mut Run,
) -> Result<()> {
    match &c.kind {
        ChangeKind::RewriteFile {
            path,
            format,
            mode,
            keys,
            ..
        } => {
            if let Some((bytes, _)) = rewrite::rewrite_file_bytes(path, *format, *mode, keys, map)?
            {
                write_atomic_like(path, &bytes)?;
                let post_hash = journal::file_hash(path)?;
                run.record(Step::FileRewritten {
                    path: path.clone(),
                    saved: saved
                        .into_iter()
                        .next()
                        .ok_or_else(|| Error::Journal("missing backup".into()))?,
                    post_hash,
                })?;
            }
        }
        ChangeKind::SqliteUpdate {
            db,
            statements,
            refresh_copy,
            ..
        } => {
            rewrite::sqlite_apply(db, statements, map, true)?;
            if let Some(r) = refresh_copy {
                if r.exists() {
                    rewrite::sqlite_copy(db, r)?;
                }
            }
            let post_hash = journal::file_hash(db)?;
            run.record(Step::SqliteUpdated {
                db: db.clone(),
                saved,
                post_hash,
            })?;
        }
        ChangeKind::RenamePath { from, to } => {
            if to.exists() {
                return Err(Error::Other(format!(
                    "{} appeared during the move",
                    to.display()
                )));
            }
            if let Some(p) = to.parent() {
                if !p.exists() {
                    fs::create_dir_all(p)?;
                    run.record(Step::DirCreated {
                        path: p.to_path_buf(),
                    })?;
                }
            }
            fs::rename(from, to)?;
            run.record(Step::Renamed {
                from: from.clone(),
                to: to.clone(),
            })?;
        }
        ChangeKind::MergeDir { from, to, only } => {
            let names: Vec<std::ffi::OsString> = if only.is_empty() {
                let mut v: Vec<_> = fs::read_dir(from)?
                    .flatten()
                    .map(|e| e.file_name())
                    .collect();
                v.sort();
                v
            } else {
                only.iter().map(std::ffi::OsString::from).collect()
            };
            for n in names {
                let src = from.join(&n);
                if src.symlink_metadata().is_err() {
                    continue;
                }
                merge_entry(&src, &to.join(&n), run)?;
            }
            if only.is_empty() && fs::read_dir(from)?.next().is_none() {
                fs::remove_dir(from)?;
                run.record(Step::DirRemoved { path: from.clone() })?;
            }
        }
        ChangeKind::LateBound { .. } => {}
    }
    Ok(())
}

fn suffixed(p: &Path) -> PathBuf {
    let stem = p
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let ext = p
        .extension()
        .map(|s| format!(".{}", s.to_string_lossy()))
        .unwrap_or_default();
    for i in 1.. {
        let c = p.with_file_name(format!("{stem}.relocated-{i}{ext}"));
        if c.symlink_metadata().is_err() {
            return c;
        }
    }
    unreachable!()
}

fn merge_entry(src: &Path, dst: &Path, run: &mut Run) -> Result<()> {
    let meta = src.symlink_metadata()?;
    if dst.symlink_metadata().is_err() {
        fs::rename(src, dst)?;
        return run.record(Step::Renamed {
            from: src.to_path_buf(),
            to: dst.to_path_buf(),
        });
    }
    if meta.is_dir() && dst.is_dir() {
        let mut names: Vec<_> = fs::read_dir(src)?
            .flatten()
            .map(|e| e.file_name())
            .collect();
        names.sort();
        for n in names {
            merge_entry(&src.join(&n), &dst.join(&n), run)?;
        }
        if fs::read_dir(src)?.next().is_none() {
            fs::remove_dir(src)?;
            run.record(Step::DirRemoved {
                path: src.to_path_buf(),
            })?;
        }
        return Ok(());
    }
    // collision: keep both, suffix the incoming one
    let alt = suffixed(dst);
    run.warnings.push(Warning::general(format!(
        "{} already existed; the moved copy was saved as {}",
        dst.display(),
        alt.display()
    )));
    fs::rename(src, &alt)?;
    run.record(Step::FileMoved {
        from: src.to_path_buf(),
        to: alt,
    })
}

/// Undo steps in reverse order.
fn reverse_steps(steps: &[Step]) -> Result<()> {
    for s in steps.iter().rev() {
        match s {
            Step::FolderMoved { from, to, copied } => {
                fsmove::move_dir(to, from, *copied, &mut |_| {})?;
            }
            Step::FileRewritten { saved, .. } => journal::restore(saved)?,
            Step::SqliteUpdated { saved, .. } => {
                for sv in saved {
                    journal::restore(sv)?;
                }
            }
            Step::Renamed { from, to } | Step::FileMoved { from, to } => fs::rename(to, from)?,
            Step::DirCreated { path } => {
                let _ = fs::remove_dir(path);
            }
            Step::DirRemoved { path } => fs::create_dir_all(path)?,
        }
    }
    Ok(())
}

/// Where a path recorded at step `i` lives now, following later renames.
fn current_location(p: &Path, later: &[Step]) -> PathBuf {
    let mut cur = p.to_path_buf();
    for s in later {
        if let Step::Renamed { from, to } | Step::FileMoved { from, to } = s {
            if let Ok(rest) = cur.strip_prefix(from) {
                cur = if rest.as_os_str().is_empty() {
                    to.clone()
                } else {
                    to.join(rest)
                };
            }
        }
    }
    cur
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UndoReport {
    pub journal_id: String,
    pub steps_reversed: usize,
}

#[derive(Debug, Clone, Default)]
pub struct UndoOptions {
    /// Restore backups even if a file changed after the move (loses those changes).
    pub force: bool,
    pub ignore_running: bool,
}

/// Problems that prevent an undo (files changed since, destination gone, ...).
pub fn undo_conflicts(env: &Env, id: &str) -> Result<Vec<String>> {
    let dir = journal::dir_of(env, id)?;
    let meta = journal::read_meta(&dir)?;
    let mut out = Vec::new();
    if !matches!(meta.status, Status::Committed) {
        out.push(format!(
            "This move is {:?}; only completed moves can be undone.",
            meta.status
        ));
        return Ok(out);
    }
    let steps = journal::read_steps(&dir)?;
    for (i, s) in steps.iter().enumerate() {
        let later = &steps[i + 1..];
        match s {
            Step::FolderMoved { from, to, .. } => {
                if !to.exists() {
                    out.push(format!("{} no longer exists.", to.display()));
                }
                if from.exists() {
                    out.push(format!(
                        "{} exists again; move it away first.",
                        from.display()
                    ));
                }
            }
            Step::FileRewritten {
                path, post_hash, ..
            }
            | Step::SqliteUpdated {
                db: path,
                post_hash,
                ..
            } => {
                let cur = current_location(path, later);
                match journal::file_hash(&cur) {
                    Ok(h) if h == *post_hash => {}
                    _ => out.push(format!(
                        "{} changed after the move (the tool wrote to it); undoing restores the old version.",
                        cur.display()
                    )),
                }
            }
            Step::Renamed { to, .. } | Step::FileMoved { to, .. }
                if current_location(to, later).symlink_metadata().is_err() =>
            {
                out.push(format!("{} no longer exists.", to.display()));
            }
            _ => {}
        }
    }
    Ok(out)
}

pub fn undo(env: &Env, id: &str, opts: &UndoOptions) -> Result<UndoReport> {
    let dir = journal::dir_of(env, id)?;
    let meta = journal::read_meta(&dir)?;
    if meta.status != Status::Committed {
        return Err(Error::Journal(format!(
            "journal {id} is {:?}; only committed moves can be undone",
            meta.status
        )));
    }
    let blockers = scan::running_for(env, &meta.adapters);
    let hard: Vec<_> = blockers
        .iter()
        .filter(|b| !(b.overridable && opts.ignore_running))
        .map(|b| b.message.clone())
        .collect();
    if !hard.is_empty() {
        return Err(Error::Preflight(hard.join(" ")));
    }
    let conflicts = undo_conflicts(env, id)?;
    let structural: Vec<&String> = conflicts
        .iter()
        .filter(|c| !c.contains("changed after the move"))
        .collect();
    if !structural.is_empty() || (!conflicts.is_empty() && !opts.force) {
        return Err(Error::Conflict(conflicts));
    }
    let steps = journal::read_steps(&dir)?;
    reverse_steps(&steps)?;
    journal::set_status(&dir, Status::Undone, None)?;
    Ok(UndoReport {
        journal_id: id.into(),
        steps_reversed: steps.len(),
    })
}
