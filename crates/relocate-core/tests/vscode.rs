mod common;
use common::*;
use relocate_core::adapters::vscode::{fs_path_form, id_salt, workspace_id};
use relocate_core::plan::ChangeKind;

/// The id VS Code computes: md5 of the `fsPath` (lowercase drive letter on Windows).
fn new_id(fx: &Fx) -> String {
    let meta = std::fs::metadata(&fx.new).unwrap();
    workspace_id(
        &fs_path_form(fx.env.os, &fx.new_s()),
        id_salt(fx.env.os, &meta),
    )
}

fn check_moved(fx: &Fx, deep: bool) {
    let o = fx.old_s();
    let n = fx.new_s();
    let ws = vscode_user(fx).join("workspaceStorage").join(new_id(fx));
    assert!(
        ws.is_dir(),
        "storage re-keyed to the id VS Code computes for the destination"
    );
    let uri_n = relocate_core::paths::to_file_uri(fx.env.os, &n);
    assert!(read(&ws.join("workspace.json")).contains(&esc(&uri_n)));
    let idx = query(
        &ws.join("state.vscdb"),
        "select value from ItemTable where key='chat.ChatSessionStore.index'",
    );
    assert!(idx[0].contains(&uri_n), "{idx:?}");
    let ed = query(
        &ws.join("state.vscdb"),
        "select value from ItemTable where key='memento/workbench.parts.editor'",
    );
    assert_eq!(
        ed[0].contains(&uri_n),
        deep,
        "other workspace keys only in deep mode"
    );
    let chat = read(&ws.join("chatSessions/c1.json"));
    if deep {
        let v: serde_json::Value = serde_json::from_str(&chat).unwrap();
        let val = &v["requests"][0]["variableData"]["variables"][0]["value"];
        assert_eq!(val["path"], format!("{n}/src/main.rs").as_str());
        assert_eq!(val["fsPath"], format!("{n}/src/main.rs").as_str());
        assert_eq!(val["external"], format!("{uri_n}/src/main.rs").as_str());
    } else {
        assert!(chat.contains(&esc_inner(&o)) && !chat.contains(&esc_inner(&n)));
    }
    let rec = query(
        &fx.env.vscode_shared_storage(),
        "select value from ItemTable",
    );
    assert!(rec[0].contains(&esc(&uri_n)));
    assert!(rec[0].contains(&format!("{uri_n}/README.md")));
    let sj = read(&vscode_user(fx).join("globalStorage/storage.json"));
    assert!(
        sj.contains(&format!(
            "            {}: \"__default__profile__\"",
            esc(&uri_n)
        )),
        "{sj}"
    );
}

#[test]
fn vscode_late_bound_rekey_roundtrip() {
    for deep in [false, true] {
        let fx = Fx::new();
        vscode_fixture(&fx);
        let plan = roundtrip(&fx, &only("vscode", deep), |_| check_moved(&fx, deep));
        let rep = plan.adapters.iter().find(|a| a.id == "vscode").unwrap();
        assert_eq!(rep.sessions_found, 1);
        assert!(plan.changes.iter().any(|c| c.late_bound));
        assert!(rep
            .warnings
            .iter()
            .any(|w| w.message.contains("remote workspace")));
    }
}

#[test]
fn vscode_cross_volume_copy_gets_new_birthtime_id() {
    let fx = Fx::new();
    let old_ws = vscode_fixture(&fx);
    let mut o = only("vscode", true);
    o.force_copy = true;
    let before = fx.snapshot();
    let plan = fx.plan(&o);
    let rep = relocate_core::execute(&fx.env, &plan, &mut relocate_core::Hooks::default()).unwrap();
    assert!(rep.copied);
    assert!(!old_ws.exists());
    check_moved(&fx, true);
    relocate_core::undo(&fx.env, &rep.journal_id, &Default::default()).unwrap();
    assert_same(&before, &fx.snapshot());
}

#[test]
fn vscode_existing_destination_storage_is_merged() {
    let fx = Fx::new();
    vscode_fixture(&fx);
    // VS Code already opened the destination once: emulate by repair mode on a pre-moved folder
    std::fs::rename(&fx.old, &fx.new).unwrap();
    let nid = new_id(&fx);
    let target = vscode_user(&fx).join("workspaceStorage").join(&nid);
    write(
        &target.join("workspace.json"),
        &format!(
            "{{\"folder\":{}}}",
            esc(&relocate_core::paths::to_file_uri(fx.env.os, &fx.new_s()))
        ),
    );
    write(&target.join("chatSessions/z.json"), "{\"sessionId\":\"z\"}");
    sqlite(
        &target.join("state.vscdb"),
        "CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB);
         INSERT INTO ItemTable VALUES ('chat.ChatSessionStore.index', '{\"version\":1,\"entries\":{\"z\":{\"sessionId\":\"z\"}}}');",
    );
    let before = fx.snapshot();
    let mut o = only("vscode", false);
    o.mode = relocate_core::Mode::RepairOnly;
    let plan = relocate_core::plan(&fx.env, &fx.old, &fx.new, &o).unwrap();
    assert!(!plan.is_blocked(), "{:?}", plan.blockers);
    assert!(plan
        .changes
        .iter()
        .any(|c| matches!(c.kind, ChangeKind::MergeDir { .. })));
    let rep = relocate_core::execute(&fx.env, &plan, &mut relocate_core::Hooks::default()).unwrap();
    assert!(target.join("chatSessions/c1.json").exists());
    assert!(target.join("chatSessions/z.json").exists());
    let idx = query(
        &target.join("state.vscdb"),
        "select value from ItemTable where key='chat.ChatSessionStore.index'",
    );
    assert!(
        idx[0].contains("\"c1\"") && idx[0].contains("\"z\""),
        "{idx:?}"
    );
    relocate_core::undo(&fx.env, &rep.journal_id, &Default::default()).unwrap();
    assert_same(&before, &fx.snapshot());
}

#[test]
fn multi_root_workspace_is_reported_and_skipped() {
    let fx = Fx::new();
    let ws = vscode_user(&fx).join("workspaceStorage/abc");
    let cfg =
        relocate_core::paths::to_file_uri(fx.env.os, &format!("{}/x.code-workspace", fx.old_s()));
    write(
        &ws.join("workspace.json"),
        &format!("{{\"workspace\":{}}}", esc(&cfg)),
    );
    let plan = fx.plan(&only("vscode", false));
    let rep = plan.adapters.iter().find(|a| a.id == "vscode").unwrap();
    assert!(rep
        .warnings
        .iter()
        .any(|w| w.message.contains("multi-root")));
    assert!(plan.changes.is_empty());
}
