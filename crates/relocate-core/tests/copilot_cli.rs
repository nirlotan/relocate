mod common;
use common::*;

#[test]
fn copilot_session_state_db_and_permissions() {
    let fx = Fx::new();
    copilot_fixture(&fx);
    let o = fx.old_s();
    let n = fx.new_s();
    let h = fx.home.join(".copilot");
    let sid = "44444444-4444-4444-8444-444444444444";
    for deep in [false, true] {
        roundtrip(&fx, &only("copilot-cli", deep), |plan| {
            let rep = plan
                .adapters
                .iter()
                .find(|a| a.id == "copilot-cli")
                .unwrap();
            assert_eq!(rep.sessions_found, 1);
            let y = read(&h.join("session-state").join(sid).join("workspace.yaml"));
            assert_eq!(
                y,
                format!("id: {sid}\ncwd: {n}\ngit_root: {n}\nclient_name: cli\nname: Fix the build\nuser_named: false\nsummary_count: 0\n")
            );
            let ev = read(&h.join("session-state").join(sid).join("events.jsonl"));
            assert_eq!(ev.contains(&esc_inner(&n)), deep);
            let db = h.join("session-store.db");
            assert_eq!(
                query(&db, "select cwd from sessions order by id"),
                vec![n.clone(), format!("{o}2")]
            );
            assert_eq!(
                query(
                    &db,
                    "select file_path from session_files order by session_id"
                ),
                vec![format!("{n}/src/main.rs"), format!("{o}/src/main.rs")],
                "only sessions of the moved project are re-pointed"
            );
            let p = read(&h.join("permissions-config.json"));
            assert!(p.contains(&format!("    {}: {{", esc(&n))), "{p}");
            let side = h.join("sidebar-sessions-state");
            let f = side.join(relocate_core::adapters::copilot_cli::sidebar_name(&n));
            assert!(read(&f).contains(&esc(&n)));
            assert!(!side
                .join(relocate_core::adapters::copilot_cli::sidebar_name(&o))
                .exists());
            let other =
                read(&h.join("session-state/55555555-5555-4555-8555-555555555555/workspace.yaml"));
            assert!(other.contains(&format!("cwd: {o}2")));
        });
    }
}

#[test]
fn copilot_home_env() {
    let mut fx = Fx::new();
    let alt = fx.root.join("cop");
    write(
        &alt.join("session-state/a/workspace.yaml"),
        &format!("cwd: {}\n", fx.old_s()),
    );
    fx.env.vars.insert("COPILOT_HOME".into(), Fx::s(&alt));
    let plan = fx.plan(&only("copilot-cli", false));
    assert_eq!(changes_of(&plan, "copilot-cli").len(), 1);
}
