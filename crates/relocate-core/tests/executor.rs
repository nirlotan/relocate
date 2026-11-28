mod common;
use common::*;
use relocate_core::journal::{self, Status};
use relocate_core::{Error, Hooks, Mode, Options};

fn full_fixture() -> Fx {
    let fx = Fx::new();
    all_fixtures(&fx);
    fx
}

#[test]
fn all_adapters_roundtrip() {
    for deep in [false, true] {
        let fx = full_fixture();
        let plan = roundtrip(&fx, &opts(deep), |_| {});
        for id in [
            "claude-code",
            "claude-desktop",
            "codex",
            "vscode",
            "copilot-cli",
        ] {
            let r = plan.adapters.iter().find(|a| a.id == id).unwrap();
            assert!(r.detection.installed, "{id}");
            assert!(r.change_count > 0, "{id} has changes");
        }
    }
}

#[test]
fn failure_after_every_step_rolls_back_to_identical() {
    // learn the number of steps from a clean run
    let n = {
        let fx = full_fixture();
        let plan = fx.plan(&opts(true));
        let rep = relocate_core::execute(&fx.env, &plan, &mut Hooks::default()).unwrap();
        rep.steps
    };
    assert!(n > 10, "expected many steps, got {n}");
    for k in 1..=n {
        for copy in [false, true] {
            if copy && k % 5 != 1 {
                continue; // the copy strategy is slower; sample it
            }
            let fx = full_fixture();
            let before = fx.snapshot();
            let mut o = opts(true);
            o.force_copy = copy;
            let plan = fx.plan(&o);
            let mut hooks = Hooks {
                fail_after_step: Some(k),
                ..Default::default()
            };
            let err = relocate_core::execute(&fx.env, &plan, &mut hooks).unwrap_err();
            assert!(err.to_string().contains("injected failure"), "{err}");
            assert_same(&before, &fx.snapshot());
            let metas = journal::list(&fx.env).unwrap();
            assert_eq!(metas[0].status, Status::RolledBack, "k={k}");
        }
    }
}

#[test]
fn repair_mode_after_manual_move() {
    let fx = full_fixture();
    std::fs::rename(&fx.old, &fx.new).unwrap();
    let before = fx.snapshot();
    let o = Options {
        mode: Mode::RepairOnly,
        ..opts(false)
    };
    let plan = fx.plan(&o);
    assert!(!plan.is_blocked(), "{:?}", plan.blockers);
    assert!(
        plan.changes.iter().all(|c| !c.late_bound),
        "repair computes ids up front"
    );
    let rep = relocate_core::execute(&fx.env, &plan, &mut Hooks::default()).unwrap();
    assert!(fx.new.is_dir() && !fx.old.exists());
    let cj = read(&fx.home.join(".claude.json"));
    assert!(cj.contains(&esc(&fx.new_s())));
    relocate_core::undo(&fx.env, &rep.journal_id, &Default::default()).unwrap();
    assert_same(&before, &fx.snapshot());
}

#[test]
fn preflight_blockers() {
    let fx = full_fixture();
    // destination exists
    std::fs::create_dir_all(&fx.new).unwrap();
    let p = fx.plan(&opts(false));
    assert!(p
        .blockers
        .iter()
        .any(|b| b.message.contains("already exists")));
    std::fs::remove_dir(&fx.new).unwrap();
    // destination inside source
    let inside = fx.old.join("sub");
    let p = relocate_core::plan(&fx.env, &fx.old, &inside, &opts(false)).unwrap();
    assert!(p
        .blockers
        .iter()
        .any(|b| b.message.contains("inside the folder")));
    // home itself
    let p = relocate_core::plan(&fx.env, &fx.home, &fx.root.join("h2"), &opts(false)).unwrap();
    assert!(p.is_blocked());
    // missing parent
    let p = relocate_core::plan(&fx.env, &fx.old, &fx.root.join("nope/x"), &opts(false)).unwrap();
    assert!(p
        .blockers
        .iter()
        .any(|b| b.message.contains("parent folder")));
}

#[test]
fn running_cli_is_overridable_vscode_is_not() {
    let mut fx = full_fixture();
    fx.env.processes = Some(vec![relocate_core::procs::ProcInfo {
        pid: 7,
        name: "claude".into(),
        exe: "/usr/local/bin/claude".into(),
        cmd: "claude".into(),
    }]);
    let mut o = opts(false);
    assert!(fx.plan(&o).is_blocked());
    o.ignore_running = true;
    assert!(!fx.plan(&o).is_blocked());
    fx.env
        .processes
        .as_mut()
        .unwrap()
        .push(relocate_core::procs::ProcInfo {
            pid: 8,
            name: "Code".into(),
            exe: "/Applications/Visual Studio Code.app/Contents/MacOS/Code".into(),
            cmd: String::new(),
        });
    if cfg!(target_os = "macos") {
        assert!(fx.plan(&o).is_blocked());
    }
}

#[test]
fn stores_changed_since_preview_is_refused() {
    let fx = full_fixture();
    let plan = fx.plan(&opts(false));
    // a tool writes a new session meanwhile
    let o = fx.old_s();
    write(
        &fx.home
            .join(".claude/projects")
            .join(relocate_core::paths::claude_encode(&o))
            .join("new.jsonl"),
        &format!("{{\"cwd\":{}}}\n", esc(&o)),
    );
    let before = fx.snapshot();
    let err = relocate_core::execute(&fx.env, &plan, &mut Hooks::default()).unwrap_err();
    assert!(matches!(err, Error::Changed(_)));
    assert_same(&before, &fx.snapshot());
}

#[test]
fn undo_refuses_when_files_changed_after_move_unless_forced() {
    let fx = full_fixture();
    let before = fx.snapshot();
    let plan = fx.plan(&opts(false));
    let rep = relocate_core::execute(&fx.env, &plan, &mut Hooks::default()).unwrap();
    let cj = fx.home.join(".claude.json");
    let mut s = read(&cj);
    s.push(' ');
    std::fs::write(&cj, &s).unwrap();
    let err = relocate_core::undo(&fx.env, &rep.journal_id, &Default::default()).unwrap_err();
    assert!(matches!(err, Error::Conflict(_)), "{err}");
    relocate_core::undo(
        &fx.env,
        &rep.journal_id,
        &relocate_core::UndoOptions {
            force: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_same(&before, &fx.snapshot());
    // second undo is refused
    assert!(relocate_core::undo(&fx.env, &rep.journal_id, &Default::default()).is_err());
}

#[test]
fn moving_a_parent_relocates_nested_projects() {
    let mut fx = full_fixture();
    let parent_old = fx.old.parent().unwrap().to_path_buf(); // code/tools
    let parent_new = fx.root.join("code").join("archive-tools");
    fx.old = parent_old;
    fx.new = parent_new.clone();
    let before = fx.snapshot();
    let plan = fx.plan(&opts(false));
    assert!(!plan.is_blocked(), "{:?}", plan.blockers);
    let rep = relocate_core::execute(&fx.env, &plan, &mut Hooks::default()).unwrap();
    let nested_new = Fx::s(&parent_new.join("banking"));
    assert!(read(&fx.home.join(".claude.json")).contains(&esc(&nested_new)));
    assert!(fx
        .home
        .join(".claude/projects")
        .join(relocate_core::paths::claude_encode(&nested_new))
        .is_dir());
    relocate_core::undo(&fx.env, &rep.journal_id, &Default::default()).unwrap();
    assert_same(&before, &fx.snapshot());
}

#[cfg(unix)]
#[test]
fn symlinked_spelling_of_old_path_matches() {
    // stores recorded the realpath; the user names the folder through a symlink
    let fx = full_fixture();
    let link = fx.root.join("codelink");
    std::os::unix::fs::symlink(fx.root.join("code"), &link).unwrap();
    let via = link.join("tools").join("banking");
    let p = relocate_core::plan(&fx.env, &via, &fx.new, &opts(false)).unwrap();
    assert!(
        p.mapping.old_aliases.iter().any(|a| a == &fx.old_s()),
        "{:?}",
        p.mapping
    );
    assert!(p.changes.iter().any(|c| c.adapter == "claude-code"));
}

#[test]
fn history_is_pruned_to_twenty() {
    let fx = Fx::new();
    for i in 0..22 {
        let d = fx
            .env
            .journal_root()
            .join(format!("20260101-0000{:02}-aaaaaa", i));
        std::fs::create_dir_all(&d).unwrap();
        let m = serde_json::json!({"id": d.file_name().unwrap().to_string_lossy(), "createdAt": "x", "status": "undone",
            "old": "/a", "new": "/b", "mode": "move", "changeCount": 0, "adapters": []});
        std::fs::write(d.join("meta.json"), m.to_string()).unwrap();
    }
    journal::prune(&fx.env).unwrap();
    assert_eq!(journal::list(&fx.env).unwrap().len(), 20);
}

#[test]
fn cancel_rolls_back() {
    let fx = full_fixture();
    let before = fx.snapshot();
    let plan = fx.plan(&opts(true));
    let flag = std::sync::atomic::AtomicBool::new(false);
    let mut seen = 0;
    let mut cb = |p: relocate_core::Progress| {
        if let relocate_core::Progress::Step { .. } = p {
            seen += 1;
            if seen == 3 {
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
    };
    let mut hooks = Hooks {
        fail_after_step: None,
        progress: Some(&mut cb),
        cancel: Some(&flag),
    };
    let err = relocate_core::execute(&fx.env, &plan, &mut hooks).unwrap_err();
    assert!(matches!(err, Error::Cancelled), "{err}");
    assert_same(&before, &fx.snapshot());
}
