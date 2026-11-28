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
            reveal
        ])
        .run(tauri::generate_context!())
        .expect("error while running Relocate");
}
