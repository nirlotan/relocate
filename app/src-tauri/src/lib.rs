//! Tauri shell: thin commands over relocate-core. All logic lives in the core.

use relocate_core::execute::{undo_conflicts, Progress};
use relocate_core::journal::{self, Meta};
use relocate_core::plan::{Detection, Mode, Options, Plan};
use relocate_core::{Env, ExecReport, Hooks, Os, UndoOptions, UndoReport};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{Emitter, Manager, State};

#[derive(Default)]
struct AppState {
    /// Plans shown to the user, by id; `execute` only runs one of these.
    plans: Mutex<HashMap<String, Plan>>,
    vibrancy: Mutex<bool>,
    cancel: Arc<AtomicBool>,
}

/// `RELOCATE_HOME` points the app at a fake home (testing against copies of
/// the stores); otherwise the real user environment is used.
fn env() -> Env {
    match std::env::var("RELOCATE_HOME") {
        Ok(h) if !h.is_empty() => {
            let mut e = Env::fake(h, Os::current());
            e.processes = None;
            e
        }
        _ => Env::real(),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PlatformInfo {
    os: Os,
    vibrancy: bool,
    home: String,
    fake_home: Option<String>,
}

#[tauri::command]
fn platform_info(state: State<'_, AppState>) -> PlatformInfo {
    PlatformInfo {
        os: Os::current(),
        vibrancy: *state.vibrancy.lock().unwrap(),
        home: env().home.to_string_lossy().to_string(),
        fake_home: std::env::var("RELOCATE_HOME")
            .ok()
            .filter(|s| !s.is_empty()),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ToolInfo {
    id: String,
    display_name: String,
    detection: Detection,
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn detect_tools() -> Result<Vec<ToolInfo>, String> {
    blocking(|| {
        Ok(relocate_core::scan::detect_all(&env())
            .into_iter()
            .map(|(id, display_name, detection)| ToolInfo {
                id,
                display_name,
                detection,
            })
            .collect())
    })
    .await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScanRequest {
    old: String,
    new: String,
    deep_rewrite: bool,
    repair: bool,
    include: Option<Vec<String>>,
    #[serde(default)]
    ignore_running: bool,
}

#[tauri::command]
async fn scan(req: ScanRequest, state: State<'_, AppState>) -> Result<Plan, String> {
    let plan = blocking(move || {
        let opts = Options {
            deep_rewrite: req.deep_rewrite,
            mode: if req.repair {
                Mode::RepairOnly
            } else {
                Mode::Move
            },
            include: req.include.map(|v| v.into_iter().collect::<BTreeSet<_>>()),
            ignore_running: req.ignore_running,
            force_copy: false,
        };
        relocate_core::plan(
            &env(),
            &PathBuf::from(req.old),
            &PathBuf::from(req.new),
            &opts,
        )
        .map_err(|e| e.to_string())
    })
    .await?;
    let mut plans = state.plans.lock().unwrap();
    plans.clear(); // only the latest preview can be executed
    plans.insert(plan.id.clone(), plan.clone());
    Ok(plan)
}

#[tauri::command]
async fn execute(
    plan_id: String,
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<ExecReport, String> {
    let plan = state
        .plans
        .lock()
        .unwrap()
        .remove(&plan_id)
        .ok_or_else(|| "This preview has expired. Press Re-check.".to_string())?;
    let cancel = state.cancel.clone();
    cancel.store(false, Ordering::SeqCst);
    blocking(move || {
        let mut cb = |p: Progress| {
            let _ = app.emit("relocate://progress", &p);
        };
        let mut hooks = Hooks {
            fail_after_step: None,
            progress: Some(&mut cb),
            cancel: Some(&cancel),
        };
        relocate_core::execute(&env(), &plan, &mut hooks).map_err(|e| e.to_string())
    })
    .await
}

/// Request cancellation of a running move; it is rolled back.
#[tauri::command]
fn cancel(state: State<'_, AppState>) {
    state.cancel.store(true, Ordering::SeqCst);
}

#[tauri::command]
async fn list_history() -> Result<Vec<Meta>, String> {
    blocking(|| journal::list(&env()).map_err(|e| e.to_string())).await
}

#[tauri::command]
async fn undo_check(journal_id: String) -> Result<Vec<String>, String> {
    blocking(move || undo_conflicts(&env(), &journal_id).map_err(|e| e.to_string())).await
}

#[tauri::command]
async fn undo(journal_id: String, force: bool) -> Result<UndoReport, String> {
    blocking(move || {
        relocate_core::undo(
            &env(),
            &journal_id,
            &UndoOptions {
                force,
                ignore_running: false,
            },
        )
        .map_err(|e| e.to_string())
    })
    .await
}

/// Reveal a folder in Finder / Explorer. Only paths that appear in Relocate's
/// own history can be revealed.
#[tauri::command]
async fn reveal(path: String) -> Result<(), String> {
    blocking(move || {
        let e = env();
        let known = journal::list(&e)
            .map_err(|e| e.to_string())?
            .into_iter()
            .any(|m| m.old == path || m.new == path);
        if !known {
            return Err("Unknown path".into());
        }
        let p = PathBuf::from(&path);
        if !p.exists() {
            return Err(format!("{path} no longer exists"));
        }
        #[cfg(target_os = "macos")]
        let r = std::process::Command::new("/usr/bin/open")
            .arg("-R")
            .arg(&p)
            .status();
        #[cfg(windows)]
        let r = std::process::Command::new("explorer.exe")
            .arg(format!("/select,{}", p.display()))
            .status();
        #[cfg(all(unix, not(target_os = "macos")))]
        let r = std::process::Command::new("xdg-open").arg(&p).status();
        r.map(|_| ()).map_err(|e| e.to_string())
    })
    .await
}

/// Home for expanding a typed `~`: the same home the rest of the app shows
/// (`RELOCATE_HOME` when set), so `~` means one thing everywhere.
fn user_home() -> Option<PathBuf> {
    Some(env().home).filter(|h| !h.as_os_str().is_empty())
}

/// Expand a leading `~` and trim surrounding whitespace and quotes (paths
/// pasted from a terminal or Explorer's "Copy as path" carry them).
fn expand(input: &str) -> PathBuf {
    expand_with(input, user_home().as_deref())
}

fn expand_with(input: &str, home: Option<&std::path::Path>) -> PathBuf {
    let t = input.trim().trim_matches(|c| c == '"' || c == '\'');
    if t == "~" {
        return home
            .map(|h| h.to_path_buf())
            .unwrap_or_else(|| PathBuf::from(t));
    }
    if let Some(rest) = t.strip_prefix("~/").or_else(|| t.strip_prefix("~\\")) {
        if let Some(h) = home {
            return h.join(rest);
        }
    }
    PathBuf::from(t)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PathInfo {
    /// Absolute path after `~` expansion, without a trailing separator.
    path: String,
    absolute: bool,
    exists: bool,
    is_dir: bool,
}

/// What a typed path points at, so the UI can validate as the user types.
/// Read-only: it only stats the path.
#[tauri::command]
fn inspect_path(input: String) -> PathInfo {
    let p = expand(&input);
    let mut s = p.to_string_lossy().to_string();
    while s.len() > 1 && (s.ends_with('/') || s.ends_with('\\')) && !s.ends_with(":\\") {
        s.pop();
    }
    let meta = std::fs::metadata(&p).ok();
    PathInfo {
        absolute: p.is_absolute(),
        exists: meta.is_some(),
        is_dir: meta.map(|m| m.is_dir()).unwrap_or(false),
        path: s,
    }
}

/// Folder-name completions for a partly typed path: the subfolders of its
/// parent whose names start with the last segment (case-insensitive). Hidden
/// folders only when the segment starts with a dot. Read-only, at most 12.
#[tauri::command]
async fn suggest_dirs(input: String) -> Result<Vec<String>, String> {
    blocking(move || Ok(suggest(&input, user_home().as_deref()))).await
}

fn suggest(input: &str, home: Option<&std::path::Path>) -> Vec<String> {
    let raw = input.trim();
    if raw.is_empty() {
        return vec![];
    }
    let p = expand_with(raw, home);
    let ends_with_sep = raw.ends_with('/') || raw.ends_with('\\');
    let (dir, prefix) = if ends_with_sep {
        (p.clone(), String::new())
    } else {
        match (p.parent(), p.file_name()) {
            (Some(d), Some(f)) => (d.to_path_buf(), f.to_string_lossy().to_lowercase()),
            _ => return vec![],
        }
    };
    if !dir.is_absolute() {
        return vec![];
    }
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return vec![];
    };
    let mut out: Vec<String> = rd
        .flatten()
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let lower = name.to_lowercase();
            let hidden = name.starts_with('.');
            (lower.starts_with(&prefix) && (!hidden || prefix.starts_with('.')))
                .then(|| dir.join(&name).to_string_lossy().to_string())
        })
        .collect();
    out.sort_by_key(|a| a.to_lowercase());
    out.truncate(12);
    out
}

/// macOS: sidebar vibrancy. Windows 11: Mica (Windows 10 returns an error and
/// the frontend falls back to a solid background).
fn apply_backdrop(window: &tauri::WebviewWindow) -> bool {
    #[cfg(target_os = "macos")]
    {
        use window_vibrancy::{apply_vibrancy, NSVisualEffectMaterial, NSVisualEffectState};
        apply_vibrancy(
            window,
            NSVisualEffectMaterial::Sidebar,
            Some(NSVisualEffectState::FollowsWindowActiveState),
            None,
        )
        .is_ok()
    }
    #[cfg(target_os = "windows")]
    {
        window_vibrancy::apply_mica(window, None).is_ok()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = window;
        false
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState::default())
        .setup(|app| {
            let window = app.get_webview_window("main").expect("main window");
            let vib = apply_backdrop(&window);
            *app.state::<AppState>().vibrancy.lock().unwrap() = vib;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            platform_info,
            detect_tools,
            scan,
            execute,
            cancel,
            list_history,
            undo_check,
            undo,
            reveal,
            inspect_path,
            suggest_dirs
        ])
        .run(tauri::generate_context!())
        .expect("error while running Relocate");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_tilde_and_strips_quotes() {
        let h = std::path::Path::new("/home/u");
        assert_eq!(expand_with("~", Some(h)), PathBuf::from("/home/u"));
        assert_eq!(
            expand_with("~/code", Some(h)),
            PathBuf::from("/home/u/code")
        );
        assert_eq!(
            expand_with("  '/a b/c'  ", Some(h)),
            PathBuf::from("/a b/c")
        );
        assert_eq!(expand_with("\"/x\"", Some(h)), PathBuf::from("/x"));
        assert_eq!(expand_with("~other", Some(h)), PathBuf::from("~other"));
    }

    #[test]
    fn suggests_matching_subfolders_only() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        for d in ["Banking", "backend", "code", ".hidden", ".config"] {
            std::fs::create_dir(r.join(d)).unwrap();
        }
        std::fs::write(r.join("bank.txt"), "").unwrap();
        let names = |v: Vec<String>| -> Vec<String> {
            v.iter()
                .map(|p| {
                    PathBuf::from(p)
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .to_string()
                })
                .collect()
        };
        let base = r.to_string_lossy().to_string();
        let sep = std::path::MAIN_SEPARATOR;
        // case-insensitive prefix, folders only, sorted
        assert_eq!(
            names(suggest(&format!("{base}{sep}ba"), None)),
            ["backend", "Banking"]
        );
        // trailing separator lists children, hidden ones left out
        assert_eq!(
            names(suggest(&format!("{base}{sep}"), None)),
            ["backend", "Banking", "code"]
        );
        // a dot prefix shows hidden folders
        assert_eq!(names(suggest(&format!("{base}{sep}.c"), None)), [".config"]);
        // relative input and missing parents give nothing
        assert!(suggest("code/ba", None).is_empty());
        assert!(suggest(&format!("{base}{sep}nope{sep}x"), None).is_empty());
        // ~ expands against the given home
        assert_eq!(names(suggest("~/co", Some(r))), ["code"]);
    }
}
