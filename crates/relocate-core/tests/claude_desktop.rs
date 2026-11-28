mod common;
use common::*;

fn base(fx: &Fx) -> std::path::PathBuf {
    fx.env.app_support().join("Claude")
}

#[test]
fn desktop_sessions_and_worktrees() {
    let fx = Fx::new();
    claude_desktop_fixture(&fx);
    let o = fx.old_s();
    let n = fx.new_s();
    let b = base(&fx);
    for deep in [false, true] {
        roundtrip(&fx, &only("claude-desktop", deep), |plan| {
            let rep = plan
                .adapters
                .iter()
                .find(|a| a.id == "claude-desktop")
                .unwrap();
            assert_eq!(rep.sessions_found, 1);
            let s = read(&b.join(
                "claude-code-sessions/acct/org/local_aaaaaaaa-0000-4000-8000-000000000001.json",
            ));
            let v: serde_json::Value = serde_json::from_str(&s).unwrap();
            assert_eq!(v["cwd"], n.as_str());
            assert_eq!(v["originCwd"], n.as_str());
            assert_eq!(v["folderPlace"]["realPath"], n.as_str());
            assert_eq!(
                v["gitAnchors"][0]["commonDir"],
                format!("{n}/.git").as_str()
            );
            assert_eq!(v["shellFolders"][0], format!("{n}/src").as_str());
            if deep {
                assert_eq!(v["title"], format!("Fix {n} build").as_str());
            } else {
                assert_eq!(v["title"], format!("Fix {o} build").as_str());
            }
            assert!(!s.contains('\n'), "compact style kept");
            let other = read(&b.join(
                "claude-code-sessions/acct/org/local_bbbbbbbb-0000-4000-8000-000000000002.json",
            ));
            assert!(other.contains(&esc(&format!("{o}2"))));
            let gw = read(&b.join("git-worktrees.json"));
            assert!(
                gw.contains(&format!("\t\t\t{}: 1764000000000", esc(&n))),
                "{gw}"
            );
            assert!(gw.contains(&format!("\"commonDir\": {}", esc(&format!("{n}/.git")))));
            assert!(
                read(&b.join("Local Storage/leveldb/000003.log")).contains(&o),
                "Chromium store untouched"
            );
        });
    }
}

#[test]
fn desktop_running_blocks_without_override() {
    let mut fx = Fx::new();
    claude_desktop_fixture(&fx);
    fx.env.processes = Some(vec![relocate_core::procs::ProcInfo {
        pid: 42,
        name: if cfg!(windows) {
            "Claude.exe"
        } else {
            "Claude"
        }
        .into(),
        exe: if cfg!(windows) {
            r"C:\Users\x\AppData\Local\AnthropicClaude\Claude.exe".into()
        } else {
            "/Applications/Claude.app/Contents/MacOS/Claude".into()
        },
        cmd: String::new(),
    }]);
    let mut o = only("claude-desktop", false);
    o.ignore_running = true;
    let plan = fx.plan(&o);
    assert!(plan.is_blocked());
    assert!(plan.blockers[0].message.starts_with("Quit Claude app"));
    let err =
        relocate_core::execute(&fx.env, &plan, &mut relocate_core::Hooks::default()).unwrap_err();
    assert!(err.to_string().contains("Quit"));
    assert!(fx.old.exists());
}
