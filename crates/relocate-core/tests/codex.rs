mod common;
use common::*;

#[test]
fn codex_rollouts_config_and_state_db() {
    let fx = Fx::new();
    codex_fixture(&fx);
    let o = fx.old_s();
    let n = fx.new_s();
    let h = fx.home.join(".codex");
    for deep in [false, true] {
        roundtrip(&fx, &only("codex", deep), |plan| {
            let rep = plan.adapters.iter().find(|a| a.id == "codex").unwrap();
            assert_eq!(rep.sessions_found, 1);
            let r = read(&h.join("sessions/2026/11/20/rollout-2026-11-20T10-00-00-0199aaaa-0000-7000-8000-000000000001.jsonl"));
            assert!(r.contains(&format!("\"cwd\":{}", esc(&n))));
            assert!(r.contains(&format!("\"writable_roots\":[{}]", esc(&n))));
            assert!(
                r.contains(&format!(
                    "\"cwd\":{}",
                    esc(&format!("{}/src", plain_file_uri(&n)))
                )),
                "{r}"
            );
            assert_eq!(r.contains(&format!("<cwd>{}</cwd>", esc_inner(&n))), deep);
            let other = read(&h.join("sessions/2026/11/21/rollout-2026-11-21T10-00-00-0199bbbb-0000-7000-8000-000000000002.jsonl"));
            assert!(other.contains(&esc(&format!("{o}2"))));
            let cfg = read(&h.join("config.toml"));
            assert!(cfg.starts_with("# Codex config\n"));
            let doc: toml_edit::DocumentMut = cfg.parse().unwrap();
            let keys: Vec<String> = doc["projects"]
                .as_table()
                .unwrap()
                .iter()
                .map(|(k, _)| k.to_string())
                .collect();
            // Codex lowercases trust keys on Windows (codex-rs/config/src/loader/mod.rs)
            let expect_new = if cfg!(windows) {
                n.to_lowercase()
            } else {
                n.clone()
            };
            assert_eq!(keys, vec![expect_new, format!("{o}2")], "{cfg}");
            let db = h.join("state_5.sqlite");
            assert_eq!(
                query(&db, "select cwd from threads order by id"),
                vec![n.clone(), format!("{o}2")]
            );
            assert_eq!(
                query(
                    &db,
                    "select sandbox_policy from threads where id like '0199%'"
                ),
                vec![format!(
                    "{{\"type\":\"workspace-write\",\"writable_roots\":[{}]}}",
                    esc(&n)
                )]
            );
            assert_eq!(
                query(&db, "select path from project_roots"),
                vec![n.clone()]
            );
            let fum = query(
                &db,
                "select first_user_message from threads where id like '0199%'",
            );
            assert_eq!(fum[0].contains(&n), deep);
        });
    }
}

#[test]
fn codex_home_env_and_unsupported_files_reported() {
    let mut fx = Fx::new();
    let alt = fx.root.join("codexhome");
    let o = fx.old_s();
    write(
        &alt.join("sessions/2026/01/01/rollout-2026-01-01T00-00-00-x.jsonl.zst"),
        "zstd-bytes",
    );
    write(
        &alt.join("sessions/2026/01/02/rollout-2026-01-02T00-00-00-y.jsonl"),
        "{\"no\":\"meta\"}\n",
    );
    write(
        &alt.join("sessions/2026/01/03/rollout-2026-01-03T00-00-00-z.jsonl"),
        &format!(
            "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"z\",\"cwd\":{}}}}}\n",
            esc(&o)
        ),
    );
    sqlite(
        &alt.join("thread_history_1.sqlite"),
        "CREATE TABLE thread_history_projection_state (thread_id TEXT, next_rollout_byte_offset INTEGER, next_rollout_ordinal INTEGER);
         INSERT INTO thread_history_projection_state VALUES ('z', 10, 1);",
    );
    write(&alt.join("state_6.sqlite"), "");
    fx.env.vars.insert("CODEX_HOME".into(), Fx::s(&alt));
    let plan = fx.plan(&only("codex", false));
    let rep = plan.adapters.iter().find(|a| a.id == "codex").unwrap();
    let w: Vec<&str> = rep.warnings.iter().map(|w| w.message.as_str()).collect();
    assert!(w.iter().any(|m| m.contains("compressed rollout")), "{w:?}");
    assert!(w.iter().any(|m| m.contains("no session_meta")), "{w:?}");
    assert!(w.iter().any(|m| m.contains("paginated history")), "{w:?}");
    assert!(
        w.iter()
            .any(|m| m.contains("unknown Codex state DB version")),
        "{w:?}"
    );
    assert_eq!(rep.sessions_found, 1);
    assert!(changes_of(&plan, "codex").is_empty());
}
