//! VS Code (stable) Copilot Chat — `<app support>/Code/User`.
//!
//! Workspace storage id (src/vs/platform/workspaces/node/workspaces.ts,
//! `getSingleFolderWorkspaceIdentifier`, microsoft/vscode main @ 2627b28b):
//! `md5_hex(fsPath + String(salt))` where salt is `birthtime.getTime()` on
//! macOS (Node rounds `birthtimeMs` to an integer ms — verified on the dev Mac:
//! 103 of 112 existing folders match; the 9 misses are folders recreated after
//! VS Code first opened them), `Math.floor(birthtimeMs)` on Windows and the
//! inode on Linux; no lowercasing of the path. Existing workspaces are always
//! matched through `workspace.json`'s `folder` URI, never by recomputing ids.
//!
//! Recently-opened list: key `history.recentlyOpenedPathsList` in the
//! application-shared DB `~/.vscode-shared/sharedStorage/state.vscdb`
//! (observed on the dev Mac; moved there by VS Code in 2026) and, for older
//! builds, `globalStorage/state.vscdb`.

use super::{files_with_ext, mode_of, walk_files, Adapter, Builder};
use crate::env::{Env, Os};
use crate::paths::{from_file_uri, PathMapping};
use crate::plan::{
    AdapterPlan, ChangeKind, Detection, FileFormat, KeySpec, Options, RewriteMode, SqlEdit,
    ValueTransform,
};
use crate::{Error, Result};
use md5::Digest;
use std::path::{Path, PathBuf};

pub struct VsCode;

pub const RECENTS_KEY: &str = "history.recentlyOpenedPathsList";
pub const CHAT_INDEX_KEY: &str = "chat.ChatSessionStore.index";
pub const WORKSPACE_STRUCTURED_KEYS: &[&str] = &[CHAT_INDEX_KEY, "memento/interactive-session"];
pub const URI_KEYS: &[&str] = &[
    "folderUri",
    "fileUri",
    "configPath",
    "workingDirectory",
    "folder",
];
const CHAT_DIRS: &[&str] = &["chatSessions", "chatEditingSessions"];

/// The workspace storage id VS Code computes for a single folder.
pub fn workspace_id(fs_path: &str, salt: Option<u128>) -> String {
    let mut h = md5::Md5::new();
    h.update(fs_path.as_bytes());
    if let Some(s) = salt.filter(|s| *s != 0) {
        h.update(s.to_string().as_bytes());
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Node's ms timestamp from (secs, nanos): `secs*1e3 + nanos/1e6` as f64.
fn node_ms(secs: u64, nanos: u32) -> f64 {
    secs as f64 * 1000.0 + nanos as f64 / 1e6
}

/// Salt per OS for an existing folder (see module docs).
pub fn id_salt(os: Os, meta: &std::fs::Metadata) -> Option<u128> {
    match os {
        Os::Linux => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                Some(meta.ino() as u128)
            }
            #[cfg(not(unix))]
            {
                None
            }
        }
        Os::Mac | Os::Windows => {
            let t = meta.created().ok()?;
            let d = t.duration_since(std::time::UNIX_EPOCH).ok()?;
            let ms = node_ms(d.as_secs(), d.subsec_nanos());
            Some(if os == Os::Mac {
                (ms + 0.5).floor() as u128 // Date#getTime of a Math.round'ed ms value
            } else {
                ms.floor() as u128
            })
        }
    }
}

/// VS Code `fsPath` form of a native path (Windows: lowercase drive letter).
pub fn fs_path_form(os: Os, p: &str) -> String {
    if os == Os::Windows && p.len() >= 2 && p.as_bytes()[1] == b':' {
        format!("{}{}", p[..1].to_lowercase(), &p[1..])
    } else {
        p.to_string()
    }
}

fn storage_root(env: &Env) -> PathBuf {
    env.vscode_user_dir().join("workspaceStorage")
}

enum Ws {
    Folder(String /* uri */),
    Workspace(String),
    Other,
}

fn read_ws(dir: &Path) -> Option<Ws> {
    let raw = std::fs::read_to_string(dir.join("workspace.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
    if let Some(f) = v.get("folder").and_then(|x| x.as_str()) {
        return Some(Ws::Folder(f.to_string()));
    }
    if let Some(w) = v.get("workspace").and_then(|x| x.as_str()) {
        return Some(Ws::Workspace(w.to_string()));
    }
    Some(Ws::Other)
}

fn remote_path(os: Os, uri: &str) -> Option<String> {
    // vscode-remote://ssh-remote%2Bhost/path → /path
    // (Windows: vscode-remote://ssh-remote%2Bhost/c%3A/Users/x → c:\Users\x)
    let rest = uri.split_once("://")?.1;
    let path = crate::paths::percent_decode(&rest[rest.find('/')?..])?;
    if os == Os::Windows {
        if let Some(p) = path.strip_prefix('/') {
            if p.len() >= 2 && p.as_bytes()[1] == b':' {
                return Some(crate::paths::normalize(os, p));
            }
        }
    }
    Some(path)
}

fn chat_count(dir: &Path) -> usize {
    files_with_ext(&dir.join("chatSessions"), "json").len()
        + files_with_ext(&dir.join("chatSessions"), "jsonl").len()
}

fn workspace_edits(mode: RewriteMode) -> Vec<SqlEdit> {
    match mode {
        RewriteMode::Structured => vec![SqlEdit {
            table: "ItemTable".into(),
            column: "value".into(),
            transform: ValueTransform::Json {
                mode: RewriteMode::Structured,
                keys: KeySpec::values(URI_KEYS),
            },
            filter_column: Some("key".into()),
            filter_values: WORKSPACE_STRUCTURED_KEYS
                .iter()
                .map(|s| s.to_string())
                .collect(),
        }],
        RewriteMode::Full => vec![SqlEdit {
            table: "ItemTable".into(),
            column: "value".into(),
            transform: ValueTransform::Json {
                mode: RewriteMode::Full,
                keys: KeySpec::values(URI_KEYS),
            },
            filter_column: None,
            filter_values: vec![],
        }],
    }
}

impl VsCode {
    /// Concrete changes for one matched storage dir once the destination exists.
    fn concrete(
        &self,
        env: &Env,
        map: &PathMapping,
        opts: &Options,
        dir: &Path,
    ) -> Result<AdapterPlan> {
        let mut b = Builder::new(self.id(), map);
        let mode = mode_of(opts);
        let Some(Ws::Folder(uri)) = read_ws(dir) else {
            return Err(Error::Format(format!(
                "{}: workspace.json changed",
                dir.display()
            )));
        };
        let old_native = from_file_uri(env.os, &uri).ok_or_else(|| Error::Format(uri.clone()))?;
        let new_native = map
            .map_path(&old_native)
            .ok_or_else(|| Error::Other(format!("{old_native} is not under the moved folder")))?;
        let meta = match std::fs::metadata(&new_native) {
            Ok(m) => m,
            Err(_) => {
                b.warn(format!(
                    "{new_native} does not exist; VS Code storage {} left untouched",
                    dir.display()
                ));
                return Ok(b.finish());
            }
        };
        let new_id = workspace_id(&fs_path_form(env.os, &new_native), id_salt(env.os, &meta));
        let old_id = dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();

        b.rewrite(
            &dir.join("workspace.json"),
            FileFormat::Json,
            RewriteMode::Structured,
            KeySpec::values(&["folder"]),
        );
        let db = dir.join("state.vscdb");
        if db.is_file() {
            let bak = dir.join("state.vscdb.backup");
            b.sqlite(&db, workspace_edits(mode), bak.is_file().then_some(bak));
        }
        if mode == RewriteMode::Full {
            for sub in CHAT_DIRS {
                for f in walk_files(&dir.join(sub), &["json", "jsonl"]) {
                    let fmt = if f.extension().is_some_and(|e| e == "jsonl") {
                        FileFormat::Jsonl
                    } else {
                        FileFormat::Json
                    };
                    b.rewrite(&f, fmt, RewriteMode::Full, KeySpec::values(URI_KEYS));
                }
            }
        }
        if new_id != old_id {
            let target = dir.with_file_name(&new_id);
            if target.exists() {
                let tdb = target.join("state.vscdb");
                if db.is_file() && tdb.is_file() {
                    b.push(
                        ChangeKind::SqliteUpdate {
                            db: tdb.clone(),
                            statements: vec![SqlEdit {
                                table: "ItemTable".into(),
                                column: "value".into(),
                                transform: ValueTransform::MergeChatIndexFrom {
                                    source_db: db.clone(),
                                },
                                filter_column: Some("key".into()),
                                filter_values: vec![CHAT_INDEX_KEY.into()],
                            }],
                            hits: chat_count(dir),
                            refresh_copy: None,
                        },
                        format!("Merge chat index into existing workspace storage {new_id}"),
                        false,
                    );
                }
                b.push(
                    ChangeKind::MergeDir {
                        from: dir.to_path_buf(),
                        to: target,
                        only: CHAT_DIRS.iter().map(|s| s.to_string()).collect(),
                    },
                    format!("Merge chat sessions of workspace {old_id} into existing {new_id}"),
                    false,
                );
                b.warn(format!(
                    "VS Code already has storage for {new_native}; chat sessions are merged into it, \
                     other workspace state stays in {old_id}"
                ));
            } else {
                b.push(
                    ChangeKind::RenamePath {
                        from: dir.to_path_buf(),
                        to: target,
                    },
                    format!("Re-key VS Code workspace storage {old_id} → {new_id}"),
                    false,
                );
            }
        }
        let hot = env.vscode_user_dir().join("Backups").join(&old_id);
        if hot.exists() {
            b.warn(format!(
                "{} holds unsaved editor backups for the old workspace; open the folder in VS Code from its old location and save first",
                hot.display()
            ));
        }
        Ok(b.finish())
    }
}

impl Adapter for VsCode {
    fn id(&self) -> &'static str {
        "vscode"
    }
    fn display_name(&self) -> &'static str {
        "Visual Studio Code"
    }
    fn detect(&self, env: &Env) -> Detection {
        let u = env.vscode_user_dir();
        Detection {
            installed: storage_root(env).is_dir(),
            data_dir: Some(u),
            notes: vec![],
        }
    }
    fn process_names(&self, env: &Env) -> Vec<&'static str> {
        match env.os {
            Os::Windows => vec!["Code"],
            Os::Mac => vec!["exe:Visual Studio Code.app/Contents/MacOS/"],
            Os::Linux => vec!["code"],
        }
    }
    fn running_overridable(&self) -> bool {
        false
    }

    fn scan(&self, env: &Env, map: &PathMapping, opts: &Options) -> Result<AdapterPlan> {
        let mut b = Builder::new(self.id(), map);
        let mut dirs: Vec<PathBuf> = std::fs::read_dir(storage_root(env))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();
        for dir in dirs {
            match read_ws(&dir) {
                Some(Ws::Folder(uri)) if uri.starts_with("file://") => {
                    let Some(native) = from_file_uri(env.os, &uri) else {
                        b.warn(format!(
                            "{}: folder URI not recognised; left untouched",
                            dir.display()
                        ));
                        continue;
                    };
                    if !map.matches(&native) {
                        continue;
                    }
                    let exists_now = match opts.mode {
                        crate::plan::Mode::Move => Path::new(&native).is_dir(),
                        crate::plan::Mode::RepairOnly => map
                            .map_path(&native)
                            .is_some_and(|p| Path::new(&p).is_dir()),
                    };
                    if !exists_now {
                        b.warn(format!(
                            "VS Code storage {} is for {native}, which no longer exists; left untouched",
                            dir.display()
                        ));
                        continue;
                    }
                    b.plan.sessions_found += chat_count(&dir);
                    if opts.mode == crate::plan::Mode::RepairOnly {
                        let ap = self.concrete(env, map, opts, &dir)?;
                        b.plan.changes.extend(ap.changes);
                        b.plan.warnings.extend(ap.warnings);
                    } else {
                        let id = dir.file_name().unwrap().to_string_lossy().to_string();
                        b.push(
                            ChangeKind::LateBound {
                                adapter: self.id().into(),
                                token: dir.to_string_lossy().to_string(),
                            },
                            format!(
                                "Re-key VS Code workspace storage {id} for {native} (new id computed after move)"
                            ),
                            true,
                        );
                    }
                }
                Some(Ws::Folder(uri)) => {
                    if remote_path(env.os, &uri).is_some_and(|p| map.matches(&p)) {
                        b.warn(format!("Skipped: remote workspace {uri} (never touched)"));
                    }
                }
                Some(Ws::Workspace(uri))
                    if from_file_uri(env.os, &uri).is_some_and(|p| map.matches(&p)) =>
                {
                    b.warn(format!(
                        "Skipped: multi-root workspace {uri} is not supported"
                    ));
                }
                _ => {}
            }
        }

        // recently-opened list (shared + legacy global)
        let recents = SqlEdit {
            table: "ItemTable".into(),
            column: "value".into(),
            transform: ValueTransform::Json {
                mode: RewriteMode::Structured,
                keys: KeySpec::values(URI_KEYS),
            },
            filter_column: Some("key".into()),
            filter_values: vec![RECENTS_KEY.into()],
        };
        for db in [
            env.vscode_shared_storage(),
            env.vscode_user_dir()
                .join("globalStorage")
                .join("state.vscdb"),
        ] {
            if db.is_file() {
                let bak = PathBuf::from(format!("{}.backup", db.display()));
                b.sqlite(&db, vec![recents.clone()], bak.is_file().then_some(bak));
            }
        }
        let sj = env
            .vscode_user_dir()
            .join("globalStorage")
            .join("storage.json");
        if sj.is_file() {
            b.rewrite(
                &sj,
                FileFormat::Json,
                RewriteMode::Structured,
                KeySpec::values(&["folderUri", "folder"]).with_maps(&["workspaces"]),
            );
        }
        Ok(b.finish())
    }

    fn resolve_late(
        &self,
        env: &Env,
        map: &PathMapping,
        opts: &Options,
        token: &str,
    ) -> Result<AdapterPlan> {
        self.concrete(env, map, opts, Path::new(token))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upstream_test_vector() {
        // src/vs/platform/workspaces/test/node/workspaces.test.ts
        assert_eq!(
            workspace_id("/hello/test", Some(1611312115129)),
            "1d726b3d516dc2a6d343abf4797eaaef"
        );
    }

    #[test]
    fn node_rounding() {
        // birthtimeMs 1739086320054.1282 → getTime() 1739086320054 (observed)
        let ms = node_ms(1739086320, 54_128_170);
        assert_eq!((ms + 0.5).floor() as u128, 1739086320054);
        let ms = node_ms(1739086320, 54_628_170);
        assert_eq!((ms + 0.5).floor() as u128, 1739086320055);
        assert_eq!(ms.floor() as u128, 1739086320054);
    }

    #[test]
    fn remote_paths() {
        assert_eq!(
            remote_path(Os::Mac, "vscode-remote://ssh-remote%2Bbox/a/b%20c").as_deref(),
            Some("/a/b c")
        );
        assert_eq!(
            remote_path(Os::Windows, "vscode-remote://ssh-remote%2Bbox/c%3A/Users/x").as_deref(),
            Some(r"c:\Users\x")
        );
        assert_eq!(
            remote_path(Os::Windows, "vscode-remote://ssh-remote%2Bbox/home/x").as_deref(),
            Some("/home/x")
        );
    }

    #[test]
    fn windows_fs_path_form() {
        assert_eq!(fs_path_form(Os::Windows, r"C:\Users\x"), r"c:\Users\x");
        assert_eq!(fs_path_form(Os::Mac, "/Users/x"), "/Users/x");
    }

    #[test]
    fn matches_node_for_a_real_folder() {
        // Compare with Node (what VS Code runs) when it is available.
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("proj");
        std::fs::create_dir(&p).unwrap();
        let ps = p.to_string_lossy().to_string();
        let script = format!(
            "const fs=require('fs'),c=require('crypto');const p={:?};const s=fs.statSync(p);\
             const t=process.platform==='win32'?Math.floor(s.birthtimeMs):(process.platform==='linux'?s.ino:s.birthtime.getTime());\
             console.log(c.createHash('md5').update(p).update(t?String(t):'').digest('hex'))",
            ps
        );
        let Ok(out) = std::process::Command::new("node")
            .arg("-e")
            .arg(&script)
            .output()
        else {
            eprintln!("node not available; skipped");
            return;
        };
        if !out.status.success() {
            return;
        }
        let expected = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let meta = std::fs::metadata(&p).unwrap();
        assert_eq!(workspace_id(&ps, id_salt(Os::current(), &meta)), expected);
    }
}
