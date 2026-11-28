//! Orchestrates adapters into a [`Plan`] and runs the preflight checks.

use crate::adapters::{self, Adapter};
use crate::env::{Env, Os};
use crate::paths::{normalize, PathMapping};
use crate::plan::{AdapterReport, Blocker, ChangeKind, Mode, Options, Plan, Warning};
use crate::{fsmove, journal, procs, Error, Result};
use std::path::{Component, Path, PathBuf};

/// Lexically absolutise and clean a path (no symlink resolution).
pub fn absolutize(p: &Path) -> PathBuf {
    let base = if p.is_absolute() {
        PathBuf::new()
    } else {
        std::env::current_dir().unwrap_or_default()
    };
    let mut out = PathBuf::new();
    for c in base.join(p).components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn s(p: &Path) -> String {
    p.to_string_lossy().to_string()
}

/// Realpath of `p`, or of its deepest existing ancestor joined with the rest.
fn realish(p: &Path) -> Option<PathBuf> {
    if let Ok(r) = std::fs::canonicalize(p) {
        return Some(r);
    }
    let parent = p.parent()?;
    let name = p.file_name()?;
    Some(realish(parent)?.join(name))
}

/// Probe whether the volume holding existing path `p` compares names case-insensitively.
pub fn probe_case_insensitive(p: &Path) -> bool {
    let mut cur = Some(p);
    while let Some(c) = cur {
        if let Some(name) = c.file_name().and_then(|n| n.to_str()) {
            if name.chars().any(|ch| ch.is_ascii_alphabetic()) {
                let swapped: String = name
                    .chars()
                    .map(|ch| {
                        if ch.is_ascii_uppercase() {
                            ch.to_ascii_lowercase()
                        } else {
                            ch.to_ascii_uppercase()
                        }
                    })
                    .collect();
                let alt = c.with_file_name(swapped);
                return same_file(c, &alt);
            }
        }
        cur = c.parent();
    }
    false
}

#[cfg(unix)]
fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(x), Ok(y)) => x.ino() == y.ino() && x.dev() == y.dev(),
        _ => false,
    }
}

#[cfg(not(unix))]
fn same_file(a: &Path, b: &Path) -> bool {
    a.exists() && b.exists()
}

/// Build the path mapping for a request, with aliases for symlinked /
/// `/private`-prefixed spellings of the old path.
pub fn resolve_mapping(env: &Env, old: &Path, new: &Path, mode: Mode) -> Result<PathMapping> {
    let old_abs = absolutize(old);
    let new_abs = absolutize(new);
    let existing = match mode {
        Mode::Move => old_abs.clone(),
        Mode::RepairOnly => new_abs.clone(),
    };
    let ci = env.os == Os::Windows || (env.os == Os::Mac && probe_case_insensitive(&existing));
    let mut m = PathMapping::new(env.os, &s(&old_abs), &s(&new_abs), ci);
    if let Some(r) = realish(&old_abs) {
        m = m.with_alias(&s(&r));
    }
    if env.os == Os::Mac {
        for a in [m.old.clone()].iter().chain(m.old_aliases.clone().iter()) {
            if let Some(rest) = a.strip_prefix("/private") {
                if rest.starts_with('/') {
                    m = m.with_alias(rest);
                }
            } else if ["/var/", "/tmp/", "/etc/"].iter().any(|p| a.starts_with(p)) {
                m = m.with_alias(&format!("/private{a}"));
            }
        }
    }
    Ok(m)
}

/// Path-level preflight (no store access).
pub fn path_blockers(env: &Env, map: &PathMapping, mode: Mode) -> (Vec<Blocker>, Vec<Warning>) {
    let mut b = Vec::new();
    let mut w = Vec::new();
    let old = PathBuf::from(&map.old);
    let new = PathBuf::from(&map.new);
    let blk = |m: String| Blocker {
        message: m,
        overridable: false,
    };
    if map.old == map.new {
        b.push(blk("The old and new paths are the same.".into()));
    }
    let inside = PathMapping::new(map.os, &map.old, &map.new, map.case_insensitive);
    if map.old != map.new && inside.matches(&map.new) {
        b.push(blk(
            "The destination is inside the folder being moved. Choose a destination outside it."
                .into(),
        ));
    }
    let home = normalize(env.os, &s(&env.home));
    let is_root = old.parent().is_none()
        || PathMapping::new(map.os, &map.old, "/", map.case_insensitive)
            .map_path(&home)
            .is_some();
    if is_root {
        b.push(blk(format!(
            "{} is a drive root or contains your home folder; Relocate only moves project folders.",
            map.old
        )));
    }
    match mode {
        Mode::Move => {
            if !old.is_dir() {
                b.push(blk(format!(
                    "{} does not exist or is not a folder.",
                    map.old
                )));
            }
            if new.exists() || new.symlink_metadata().is_ok() {
                b.push(blk(format!(
                    "{} already exists. Pick another name, or use \"Already moved — repair history only\".",
                    map.new
                )));
            }
            match new.parent() {
                Some(p) if p.is_dir() => {
                    if old.is_dir() && fsmove::different_volume(&old, p) {
                        let need = fsmove::tree_size(&old);
                        if let Some(free) = free_space(p) {
                            if free < need + need / 20 {
                                b.push(blk(format!(
                                    "Not enough free space on the destination drive ({} MB needed, {} MB free).",
                                    need / 1_000_000,
                                    free / 1_000_000
                                )));
                            }
                        }
                        w.push(Warning::general(
                            "Destination is on another drive: the folder will be copied, verified, then deleted.",
                        ));
                    }
                }
                _ => b.push(blk(format!(
                    "The destination's parent folder {} does not exist.",
                    new.parent()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default()
                ))),
            }
        }
        Mode::RepairOnly => {
            if !new.is_dir() {
                b.push(blk(format!(
                    "{} does not exist. In repair mode the folder must already be at its new location.",
                    map.new
                )));
            }
            if old.exists() {
                w.push(Warning::general(format!(
                    "{} still exists; history will point to {} anyway.",
                    map.old, map.new
                )));
            }
        }
    }
    (b, w)
}

fn free_space(p: &Path) -> Option<u64> {
    let disks = sysinfo::Disks::new_with_refreshed_list();
    let real = std::fs::canonicalize(p).ok()?;
    disks
        .list()
        .iter()
        .filter(|d| real.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .map(|d| d.available_space())
}

/// Warn about things inside the project that embed absolute paths.
pub fn project_warnings(dir: &Path) -> Vec<Warning> {
    let mut w = Vec::new();
    let checks: &[(&str, &str)] = &[
        (".venv", "Python virtualenv"),
        ("venv", "Python virtualenv"),
        ("node_modules/.bin", "node_modules/.bin shims"),
        ("target", "Rust/Maven build output"),
        ("CMakeCache.txt", "CMake cache"),
        ("build/CMakeCache.txt", "CMake cache"),
        (".direnv", "direnv cache"),
    ];
    let mut roots = vec![dir.to_path_buf()];
    if let Ok(rd) = std::fs::read_dir(dir) {
        roots.extend(
            rd.flatten()
                .filter(|e| e.path().is_dir())
                .map(|e| e.path())
                .take(200),
        );
    }
    for r in roots {
        for (rel, what) in checks {
            if r.join(rel).exists() {
                w.push(Warning::general(format!(
                    "{} found at {}: it may embed absolute paths and need recreating after the move.",
                    what,
                    r.join(rel).display()
                )));
            }
        }
    }
    w
}

fn touched_paths(k: &ChangeKind) -> Vec<PathBuf> {
    match k {
        ChangeKind::RenamePath { from, .. } => vec![from.clone()],
        ChangeKind::RewriteFile { path, .. } => vec![path.clone()],
        ChangeKind::SqliteUpdate { db, .. } => vec![db.clone()],
        ChangeKind::MergeDir { from, to, .. } => vec![from.clone(), to.clone()],
        ChangeKind::LateBound { .. } => vec![],
    }
}

/// Build a plan for `old → new` (the dry run).
pub fn plan(env: &Env, old: &Path, new: &Path, opts: &Options) -> Result<Plan> {
    let map = resolve_mapping(env, old, new, opts.mode)?;
    plan_with_mapping(env, &map, opts)
}

pub fn plan_with_mapping(env: &Env, map: &PathMapping, opts: &Options) -> Result<Plan> {
    let (mut blockers, mut warnings) = path_blockers(env, map, opts.mode);
    let mut reports = Vec::new();
    let mut changes = Vec::new();
    let all = adapters::all();
    let procs_list = if env.processes.is_some() || !all.is_empty() {
        procs::processes(env)
    } else {
        Vec::new()
    };
    for a in &all {
        let included = opts.includes(a.id());
        let detection = a.detect(env);
        let mut rep = AdapterReport {
            id: a.id().into(),
            display_name: a.display_name().into(),
            detection: detection.clone(),
            included,
            sessions_found: 0,
            change_count: 0,
            hits: 0,
            warnings: vec![],
            error: None,
        };
        if included && detection.installed {
            match a.scan(env, map, opts) {
                Ok(ap) => {
                    rep.sessions_found = ap.sessions_found;
                    rep.change_count = ap.changes.len();
                    rep.hits = ap.changes.iter().map(|c| c.kind.hits()).sum();
                    rep.warnings = ap.warnings.clone();
                    if !ap.changes.is_empty() {
                        running_blockers(env, a.as_ref(), &procs_list, &mut blockers);
                    }
                    changes.extend(ap.changes);
                }
                Err(e) => {
                    rep.error = Some(e.to_string());
                    rep.warnings.push(Warning::new(
                        a.id(),
                        format!(
                            "Scan failed ({e}); {} will not be changed.",
                            a.display_name()
                        ),
                    ));
                }
            }
        }
        reports.push(rep);
    }
    for c in &changes {
        for p in touched_paths(&c.kind) {
            if let Ok(m) = std::fs::metadata(&p) {
                if m.permissions().readonly() {
                    blockers.push(Blocker {
                        message: format!(
                            "{} is read-only; Relocate cannot update it.",
                            p.display()
                        ),
                        overridable: false,
                    });
                }
            }
        }
    }
    let project_dir = match opts.mode {
        Mode::Move => PathBuf::from(&map.old),
        Mode::RepairOnly => PathBuf::from(&map.new),
    };
    if project_dir.is_dir() {
        warnings.extend(project_warnings(&project_dir));
    }
    Ok(Plan {
        id: journal::new_id(),
        created_at: journal::now(),
        mapping: map.clone(),
        options: opts.clone(),
        adapters: reports,
        changes,
        warnings,
        blockers,
    })
}

fn running_blockers(env: &Env, a: &dyn Adapter, all: &[procs::ProcInfo], out: &mut Vec<Blocker>) {
    let pats = a.process_names(env);
    let running = procs::find_running(env, &pats, all);
    if !running.is_empty() {
        let names: Vec<String> = running
            .iter()
            .map(|p| format!("{} (pid {})", p.name, p.pid))
            .collect();
        out.push(Blocker {
            message: format!(
                "Quit {}, then press Re-check. Running: {}.",
                a.display_name(),
                names.join(", ")
            ),
            overridable: a.running_overridable(),
        });
    }
}

/// Preflight for undo: which adapters' tools are running.
pub fn running_for(env: &Env, ids: &[String]) -> Vec<Blocker> {
    let all = procs::processes(env);
    let mut out = Vec::new();
    for a in adapters::all() {
        if ids.iter().any(|i| i == a.id()) {
            running_blockers(env, a.as_ref(), &all, &mut out);
        }
    }
    out
}

pub fn detect_all(env: &Env) -> Vec<(String, String, crate::plan::Detection)> {
    adapters::all()
        .iter()
        .map(|a| {
            (
                a.id().to_string(),
                a.display_name().to_string(),
                a.detect(env),
            )
        })
        .collect()
}

pub fn ensure_not_blocked(plan: &Plan) -> Result<()> {
    if plan.is_blocked() {
        let msgs: Vec<String> = plan.blockers.iter().map(|b| b.message.clone()).collect();
        return Err(Error::Preflight(msgs.join(" ")));
    }
    Ok(())
}
