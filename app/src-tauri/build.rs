fn main() {
    // Only these app commands exist; each must be granted by a capability.
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "platform_info",
            "detect_tools",
            "scan",
            "execute",
            "cancel",
            "list_history",
            "undo_check",
            "undo",
            "reveal",
            "inspect_path",
            "suggest_dirs",
        ]),
    ))
    .expect("failed to run tauri-build");
}
