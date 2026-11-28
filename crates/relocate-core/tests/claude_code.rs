mod common;
use common::*;
use relocate_core::paths::claude_encode;
use relocate_core::plan::ChangeKind;

#[test]
fn structured_move_roundtrip() {
    let fx = Fx::new();
    claude_code_fixture(&fx);
    let o = fx.old_s();
    let n = fx.new_s();
    let projects = fx.home.join(".claude/projects");
    roundtrip(&fx, &only("claude-code", false), |plan| {
        let rep = plan
            .adapters
            .iter()
            .find(|a| a.id == "claude-code")
            .unwrap();
        assert_eq!(rep.sessions_found, 2, "main + nested project sessions");
        let renames = changes_of(plan, "claude-code")
            .iter()
            .filter(|c| matches!(c.kind, ChangeKind::RenamePath { .. }))
            .count();
        assert_eq!(renames, 2);
        assert!(rep
            .warnings
            .iter()
            .any(|w| w.message.contains("unparseable")));
        let d = projects.join(claude_encode(&n));
        assert!(d.is_dir());
        assert!(!projects.join(claude_encode(&o)).exists());
        assert!(projects.join(claude_encode(&format!("{n}/src"))).is_dir());
        let t = read(&d.join("11111111-1111-4111-8111-111111111111.jsonl"));
        assert!(t.contains(&format!("\"cwd\":{}", esc(&n))));
        assert!(t.contains(&format!("\"cwd\":{}", esc(&format!("{n}/src")))));
        assert!(t.contains(&format!(
            "{}:{{\"realParentDir\":{}",
            esc(&format!("{n}/README.md")),
            esc(&n)
        )));
        // structured mode leaves free text alone
        assert!(t.contains(&esc(&format!("look at {o}/src/main.rs"))));
        // sibling path not touched, unparseable line kept
        assert!(t.contains(&format!("\"cwd\":{}", esc(&format!("{o}2")))));
        assert!(t.contains("this line is not json\n"));
        let sub = read(&d.join("11111111-1111-4111-8111-111111111111/subagents/agent-1.jsonl"));
        assert!(sub.contains(&esc(&n)));
        assert!(read(&d.join("memory/MEMORY.md")).contains(&o));
        // sibling project dir untouched
        assert!(projects.join(claude_encode(&format!("{o}2"))).is_dir());
        let cj: serde_json::Value =
            serde_json::from_str(&read(&fx.home.join(".claude.json"))).unwrap();
        let keys: Vec<&String> = cj["projects"].as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            vec![&n, &format!("{o}2"), &format!("{n}/src")],
            "order kept"
        );
        assert!(
            read(&fx.home.join(".claude.json")).contains("\"x\": 1.0"),
            "number text kept"
        );
    });
}

#[test]
fn deep_rewrites_free_text_and_memory() {
    let fx = Fx::new();
    claude_code_fixture(&fx);
    let n = fx.new_s();
    roundtrip(&fx, &only("claude-code", true), |_| {
        let d = fx.home.join(".claude/projects").join(claude_encode(&n));
        let t = read(&d.join("11111111-1111-4111-8111-111111111111.jsonl"));
        assert!(t.contains(&esc(&format!("look at {n}/src/main.rs"))));
        assert!(read(&d.join("memory/MEMORY.md")).contains(&n));
    });
}

#[test]
fn existing_target_dir_is_merged_keeping_both() {
    let fx = Fx::new();
    claude_code_fixture(&fx);
    let n = fx.new_s();
    let target = fx.home.join(".claude/projects").join(claude_encode(&n));
    write(&target.join("memory/MEMORY.md"), "already here\n");
    write(
        &target.join("99999999-9999-4999-8999-999999999999.jsonl"),
        &format!("{{\"cwd\":{}}}\n", esc(&n)),
    );
    roundtrip(&fx, &only("claude-code", false), |plan| {
        assert!(changes_of(plan, "claude-code")
            .iter()
            .any(|c| matches!(c.kind, ChangeKind::MergeDir { .. })));
        assert!(target
            .join("11111111-1111-4111-8111-111111111111.jsonl")
            .exists());
        assert!(target
            .join("99999999-9999-4999-8999-999999999999.jsonl")
            .exists());
        assert_eq!(read(&target.join("memory/MEMORY.md")), "already here\n");
        assert!(target.join("memory/MEMORY.relocated-1.md").exists());
    });
}

#[test]
fn rename_with_same_encoding_needs_no_dir_rename() {
    let mut fx = Fx::new();
    // bank_ing → bank-ing: '_' and '-' both encode to '-'
    fx.new = fx.old.with_file_name("bank-ing");
    let tmp_old = fx.old.with_file_name("bank_ing");
    std::fs::rename(&fx.old, &tmp_old).unwrap();
    fx.old = tmp_old;
    claude_code_fixture(&fx);
    let plan = fx.plan(&only("claude-code", false));
    let cc = changes_of(&plan, "claude-code");
    // the project dir (and the nested one) encode identically: no dir renames
    assert!(cc
        .iter()
        .all(|c| !matches!(c.kind, ChangeKind::RenamePath { .. })));
    assert!(cc
        .iter()
        .any(|c| matches!(c.kind, ChangeKind::RewriteFile { .. })));
}

#[test]
fn dir_without_sessions_under_old_is_reported_not_guessed() {
    let fx = Fx::new();
    claude_code_fixture(&fx);
    let orphan = fx
        .home
        .join(".claude/projects")
        .join(format!("{}-docs", claude_encode(&fx.old_s())));
    write(&orphan.join("memory/MEMORY.md"), "x\n");
    let plan = fx.plan(&only("claude-code", false));
    let rep = plan
        .adapters
        .iter()
        .find(|a| a.id == "claude-code")
        .unwrap();
    assert!(rep
        .warnings
        .iter()
        .any(|w| w.message.contains("cannot be determined")));
    assert!(changes_of(&plan, "claude-code")
        .iter()
        .all(|c| match &c.kind {
            ChangeKind::RenamePath { from, .. } => from != &orphan,
            _ => true,
        }));
}

#[test]
fn claude_config_dir_is_honoured() {
    let mut fx = Fx::new();
    let cfg = fx.root.join("altcfg");
    fx.env.vars.insert("CLAUDE_CONFIG_DIR".into(), Fx::s(&cfg));
    let o = fx.old_s();
    write(
        &cfg.join("projects").join(claude_encode(&o)).join("s.jsonl"),
        &format!("{{\"cwd\":{}}}\n", esc(&o)),
    );
    write(
        &cfg.join(".claude.json"),
        &format!("{{\"projects\":{{{}:{{}}}}}}", esc(&o)),
    );
    let plan = fx.plan(&only("claude-code", false));
    assert_eq!(changes_of(&plan, "claude-code").len(), 3);
}
