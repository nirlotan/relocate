//! On-disk journal: plan, backups, append-only step log (fsync'd), status.
//!
//! Layout: `<data_dir>/journal/<id>/{meta.json, plan.json, journal.jsonl, backup/…}`.

use crate::env::Env;
use crate::plan::{Mode, Plan};
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::Digest;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const KEEP_JOURNALS: usize = 20;

pub fn sha256_hex(b: &[u8]) -> String {
    let d = sha2::Sha256::digest(b);
    d.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn file_hash(p: &Path) -> Result<String> {
    let mut f = File::open(p)?;
    let mut h = sha2::Sha256::new();
    std::io::copy(&mut f, &mut h)?;
    Ok(h.finalize().iter().map(|x| format!("{x:02x}")).collect())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    InProgress,
    Committed,
    /// Failed and rolled back automatically.
    RolledBack,
    /// Failed and the rollback itself did not complete — needs attention.
    Failed,
    Undone,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Meta {
    pub id: String,
    pub created_at: String,
    pub status: Status,
    pub old: String,
    pub new: String,
    pub mode: Mode,
    pub change_count: usize,
    pub adapters: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
}

/// One backed-up original. `backup == None` means "did not exist before".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Saved {
    pub original: PathBuf,
    pub backup: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum Step {
    FolderMoved {
        from: PathBuf,
        to: PathBuf,
        copied: bool,
    },
    FileRewritten {
        path: PathBuf,
        saved: Saved,
        post_hash: String,
    },
    SqliteUpdated {
        db: PathBuf,
        saved: Vec<Saved>,
        post_hash: String,
    },
    Renamed {
        from: PathBuf,
        to: PathBuf,
    },
    DirCreated {
        path: PathBuf,
    },
    FileMoved {
        from: PathBuf,
        to: PathBuf,
    },
    DirRemoved {
        path: PathBuf,
    },
}

pub struct Journal {
    pub id: String,
    pub dir: PathBuf,
    log: File,
    backup_seq: usize,
}

pub fn new_id() -> String {
    let mut r = [0u8; 3];
    let _ = getrandom::getrandom(&mut r);
    format!(
        "{}-{:02x}{:02x}{:02x}",
        chrono::Local::now().format("%Y%m%d-%H%M%S"),
        r[0],
        r[1],
        r[2]
    )
}

pub fn now() -> String {
    chrono::Local::now().to_rfc3339()
}

/// Flush a file's contents to disk by path.
///
/// Windows `FlushFileBuffers` needs a handle with write access, so a handle from
/// `File::open` (read-only) fails there with "Access is denied". A read-only file
/// cannot be opened for writing; it is skipped rather than failing the move.
pub(crate) fn fsync_path(path: &Path) -> std::io::Result<()> {
    match OpenOptions::new().write(true).open(path) {
        Ok(f) => f.sync_all(),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Ok(()),
        Err(e) => Err(e),
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension("tmp-relocate");
    {
        let mut f = File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

impl Journal {
    pub fn create(env: &Env, plan: &Plan) -> Result<Journal> {
        let id = new_id();
        let dir = env.journal_root().join(&id);
        fs::create_dir_all(dir.join("backup"))?;
        write_atomic(&dir.join("plan.json"), &serde_json::to_vec_pretty(plan)?)?;
        let meta = Meta {
            id: id.clone(),
            created_at: now(),
            status: Status::InProgress,
            old: plan.mapping.old.clone(),
            new: plan.mapping.new.clone(),
            mode: plan.options.mode,
            change_count: plan.changes.len(),
            adapters: plan
                .adapters
                .iter()
                .filter(|a| a.change_count > 0)
                .map(|a| a.id.clone())
                .collect(),
            error: None,
            finished_at: None,
        };
        write_atomic(&dir.join("meta.json"), &serde_json::to_vec_pretty(&meta)?)?;
        let log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("journal.jsonl"))?;
        Ok(Journal {
            id,
            dir,
            log,
            backup_seq: 0,
        })
    }

    /// Copy `original` into the backup area (or record that it did not exist).
    pub fn save(&mut self, original: &Path) -> Result<Saved> {
        if !original.exists() {
            return Ok(Saved {
                original: original.to_path_buf(),
                backup: None,
            });
        }
        self.backup_seq += 1;
        let name = original
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "file".into());
        let b = self
            .dir
            .join("backup")
            .join(format!("{:05}-{}", self.backup_seq, name));
        fs::copy(original, &b)?;
        fsync_path(&b)?;
        Ok(Saved {
            original: original.to_path_buf(),
            backup: Some(b),
        })
    }

    pub fn append(&mut self, step: &Step) -> Result<()> {
        let mut line = serde_json::to_vec(step)?;
        line.push(b'\n');
        self.log.write_all(&line)?;
        self.log.sync_all()?;
        Ok(())
    }

    pub fn set_status(&self, status: Status, error: Option<String>) -> Result<()> {
        set_status(&self.dir, status, error)
    }
}

pub fn set_status(dir: &Path, status: Status, error: Option<String>) -> Result<()> {
    let mut m = read_meta(dir)?;
    m.status = status;
    if error.is_some() {
        m.error = error;
    }
    m.finished_at = Some(now());
    write_atomic(&dir.join("meta.json"), &serde_json::to_vec_pretty(&m)?)
}

pub fn read_meta(dir: &Path) -> Result<Meta> {
    Ok(serde_json::from_slice(&fs::read(dir.join("meta.json"))?)?)
}

pub fn read_steps(dir: &Path) -> Result<Vec<Step>> {
    let raw = fs::read_to_string(dir.join("journal.jsonl")).unwrap_or_default();
    let mut v = Vec::new();
    for l in raw.lines() {
        if l.trim().is_empty() {
            continue;
        }
        match serde_json::from_str(l) {
            Ok(s) => v.push(s),
            // a torn final line (crash mid-write) is ignored; earlier lines are fsync'd
            Err(_) => break,
        }
    }
    Ok(v)
}

pub fn read_plan(dir: &Path) -> Result<Plan> {
    Ok(serde_json::from_slice(&fs::read(dir.join("plan.json"))?)?)
}

/// All journals, newest first.
pub fn list(env: &Env) -> Result<Vec<Meta>> {
    let root = env.journal_root();
    let mut v = Vec::new();
    if let Ok(rd) = fs::read_dir(&root) {
        for e in rd.flatten() {
            if let Ok(m) = read_meta(&e.path()) {
                v.push(m);
            }
        }
    }
    v.sort_by(|a, b| b.id.cmp(&a.id));
    Ok(v)
}

pub fn dir_of(env: &Env, id: &str) -> Result<PathBuf> {
    if id.is_empty() || id.contains(['/', '\\']) || id.contains("..") {
        return Err(Error::Journal(format!("invalid journal id `{id}`")));
    }
    let d = env.journal_root().join(id);
    if !d.join("meta.json").exists() {
        return Err(Error::Journal(format!("no journal `{id}`")));
    }
    Ok(d)
}

/// Keep the newest [`KEEP_JOURNALS`] journals; never prune in-progress/failed ones.
pub fn prune(env: &Env) -> Result<()> {
    let all = list(env)?;
    for m in all.iter().skip(KEEP_JOURNALS) {
        if matches!(m.status, Status::InProgress | Status::Failed) {
            continue;
        }
        let _ = fs::remove_dir_all(env.journal_root().join(&m.id));
    }
    Ok(())
}

/// Restore a saved original (atomic replace) or delete it if it did not exist.
pub fn restore(saved: &Saved) -> Result<()> {
    match &saved.backup {
        Some(b) => {
            let tmp = saved.original.with_extension("relocate-restore");
            fs::copy(b, &tmp)?;
            fsync_path(&tmp)?;
            fs::rename(&tmp, &saved.original)?;
        }
        None => {
            if saved.original.exists() {
                fs::remove_file(&saved.original)?;
            }
        }
    }
    Ok(())
}
