//! Folder move: same-volume `rename`, or cross-volume copy + verify + delete.

use crate::{Error, Result};
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Strategy {
    Rename,
    Copy,
}

#[derive(Debug, Clone)]
pub struct CopyProgress {
    pub files_done: u64,
    pub files_total: u64,
}

fn is_cross_device(e: &std::io::Error) -> bool {
    if e.kind() == std::io::ErrorKind::CrossesDevices {
        return true;
    }
    match e.raw_os_error() {
        Some(18) if cfg!(unix) => true,    // EXDEV
        Some(17) if cfg!(windows) => true, // ERROR_NOT_SAME_DEVICE
        _ => false,
    }
}

/// Move directory `from` to `to` (which must not exist).
pub fn move_dir(
    from: &Path,
    to: &Path,
    force_copy: bool,
    progress: &mut dyn FnMut(CopyProgress),
) -> Result<Strategy> {
    if to.exists() || to.symlink_metadata().is_ok() {
        return Err(Error::Preflight(format!("{} already exists", to.display())));
    }
    if !force_copy {
        match fs::rename(from, to) {
            Ok(()) => return Ok(Strategy::Rename),
            Err(e) if is_cross_device(&e) => {}
            Err(e) => return Err(e.into()),
        }
    }
    if let Err(e) = copy_tree(from, to, progress).and_then(|_| verify(from, to)) {
        let _ = fs::remove_dir_all(to);
        return Err(e);
    }
    fs::remove_dir_all(from)?;
    Ok(Strategy::Copy)
}

#[derive(Debug, PartialEq)]
enum Entry {
    Dir,
    File(u64),
    Link(PathBuf),
}

fn inventory(root: &Path) -> Result<Vec<(PathBuf, Entry)>> {
    let mut v = Vec::new();
    for e in WalkDir::new(root).follow_links(false).sort_by_file_name() {
        let e = e.map_err(|e| Error::Io(e.into()))?;
        let rel = e.path().strip_prefix(root).unwrap().to_path_buf();
        let ft = e.file_type();
        let ent = if ft.is_symlink() {
            Entry::Link(fs::read_link(e.path())?)
        } else if ft.is_dir() {
            Entry::Dir
        } else {
            Entry::File(e.metadata().map_err(|e| Error::Io(e.into()))?.len())
        };
        v.push((rel, ent));
    }
    Ok(v)
}

/// Recursive copy preserving permissions, mtimes and symlinks.
pub fn copy_tree(from: &Path, to: &Path, progress: &mut dyn FnMut(CopyProgress)) -> Result<()> {
    let inv = inventory(from)?;
    let total = inv
        .iter()
        .filter(|(_, e)| matches!(e, Entry::File(_)))
        .count() as u64;
    let mut done = 0;
    let mut dirs = Vec::new();
    for (rel, ent) in &inv {
        let src = from.join(rel);
        let dst = to.join(rel);
        match ent {
            Entry::Dir => {
                fs::create_dir_all(&dst)?;
                dirs.push((src, dst));
            }
            Entry::Link(target) => make_symlink(target, &src, &dst)?,
            Entry::File(_) => {
                // fs::copy keeps permissions (and on macOS xattrs via clonefile/copyfile)
                fs::copy(&src, &dst)?;
                let m = fs::metadata(&src)?;
                let readonly = m.permissions().readonly();
                if readonly {
                    let mut p = m.permissions();
                    #[allow(clippy::permissions_set_readonly_false)]
                    p.set_readonly(false);
                    fs::set_permissions(&dst, p)?;
                }
                fs::File::options()
                    .write(true)
                    .open(&dst)?
                    .set_modified(m.modified()?)?;
                if readonly {
                    fs::set_permissions(&dst, m.permissions())?;
                }
                done += 1;
                progress(CopyProgress {
                    files_done: done,
                    files_total: total,
                });
            }
        }
    }
    // directory permissions and mtimes last (children change them)
    for (src, dst) in dirs.iter().rev() {
        let m = fs::metadata(src)?;
        fs::set_permissions(dst, m.permissions())?;
        // best effort: directories cannot be opened for writing on every OS
        if let (Ok(f), Ok(t)) = (fs::File::open(dst), m.modified()) {
            let _ = f.set_modified(t);
        }
    }
    Ok(())
}

#[cfg(unix)]
fn make_symlink(target: &Path, _src: &Path, dst: &Path) -> Result<()> {
    std::os::unix::fs::symlink(target, dst)?;
    Ok(())
}

#[cfg(windows)]
fn make_symlink(target: &Path, src: &Path, dst: &Path) -> Result<()> {
    let is_dir = fs::metadata(src).map(|m| m.is_dir()).unwrap_or(false);
    if is_dir {
        std::os::windows::fs::symlink_dir(target, dst)?;
    } else {
        std::os::windows::fs::symlink_file(target, dst)?;
    }
    Ok(())
}

/// Verify `to` has the same entries (count, kinds, sizes, link targets) as `from`.
pub fn verify(from: &Path, to: &Path) -> Result<()> {
    let a = inventory(from)?;
    let b = inventory(to)?;
    if a != b {
        return Err(Error::Other(format!(
            "copy verification failed: {} entries in source, {} in destination or sizes differ",
            a.len(),
            b.len()
        )));
    }
    Ok(())
}

/// Total size in bytes of regular files under `p`.
pub fn tree_size(p: &Path) -> u64 {
    WalkDir::new(p)
        .follow_links(false)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
        .filter_map(|e| e.metadata().ok())
        .map(|m| m.len())
        .sum()
}

/// Whether `a` and `b` (existing paths) live on different volumes.
pub fn different_volume(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (fs::metadata(a), fs::metadata(b)) {
            (Ok(x), Ok(y)) => x.dev() != y.dev(),
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        let root = |p: &Path| {
            p.components()
                .next()
                .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
        };
        root(a) != root(b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_strategy_preserves_tree() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a");
        fs::create_dir_all(a.join("sub/deep")).unwrap();
        fs::write(a.join("f.txt"), b"hello").unwrap();
        fs::write(a.join("sub/deep/g.bin"), vec![1u8; 1000]).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("f.txt", a.join("link")).unwrap();
        let old_mtime = fs::metadata(a.join("f.txt")).unwrap().modified().unwrap();
        let before = inventory(&a).unwrap();
        let b = d.path().join("b");
        let mut n = 0;
        let s = move_dir(&a, &b, true, &mut |_| n += 1).unwrap();
        assert_eq!(s, Strategy::Copy);
        assert!(!a.exists());
        assert_eq!(inventory(&b).unwrap(), before);
        assert_eq!(n, 2);
        assert_eq!(
            fs::metadata(b.join("f.txt")).unwrap().modified().unwrap(),
            old_mtime
        );
        // and back with rename
        assert_eq!(
            move_dir(&b, &a, false, &mut |_| {}).unwrap(),
            Strategy::Rename
        );
        assert_eq!(inventory(&a).unwrap(), before);
    }

    #[test]
    fn refuses_existing_destination() {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir(d.path().join("a")).unwrap();
        fs::create_dir(d.path().join("b")).unwrap();
        assert!(move_dir(&d.path().join("a"), &d.path().join("b"), false, &mut |_| {}).is_err());
    }
}
