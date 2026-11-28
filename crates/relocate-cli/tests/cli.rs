//! End-to-end CLI tests. Every invocation passes `--home <tempdir>`; the
//! real home is never used.
use std::fs;
use std::path::Path;
use std::process::Command;

fn relocate(home: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_relocate"))
        .arg("--home")
        .arg(home)
        .args(args)
        .env_remove("RELOCATE_HOME")
        .output()
        .unwrap()
}

fn enc(p: &str) -> String {
    p.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

#[test]
fn plan_json_move_history_undo() {
    let t = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(t.path()).unwrap();
    let root = match root.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(plain) => std::path::PathBuf::from(plain),
        None => root,
    };
    let home = root.join("home");
    let old = root.join("code").join("app");
    let new = root.join("code").join("web");
    fs::create_dir_all(old.join("src")).unwrap();
    let o = old.to_string_lossy().to_string();
    let pd = home.join(".claude").join("projects").join(enc(&o));
    fs::create_dir_all(&pd).unwrap();
    fs::write(
        pd.join("s.jsonl"),
        format!("{{\"cwd\":{}}}\n", serde_json::to_string(&o).unwrap()),
    )
    .unwrap();
    fs::write(
        home.join(".claude.json"),
        format!(
            "{{\"projects\":{{{}:{{}}}}}}",
            serde_json::to_string(&o).unwrap()
        ),
    )
    .unwrap();

    let out = relocate(
        &home,
        &[
            "plan",
            &o,
            new.to_str().unwrap(),
            "--json",
            "--ignore-running",
        ],
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let v: serde_json::Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("{e}: {stdout} {}", String::from_utf8_lossy(&out.stderr)));
    assert_eq!(v["mapping"]["old"], o.as_str());
    let cc = v["adapters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == "claude-code")
        .unwrap();
    assert_eq!(cc["sessionsFound"], 1);
    assert_eq!(v["changes"].as_array().unwrap().len(), 3);

    let human = relocate(
        &home,
        &["plan", &o, new.to_str().unwrap(), "--only", "claude-code"],
    );
    assert!(String::from_utf8_lossy(&human.stdout).contains("Claude Code"));
    let bad = relocate(
        &home,
        &["plan", &o, new.to_str().unwrap(), "--only", "cursor"],
    );
    assert!(!bad.status.success());

    // move only when no real blocking tool is running on this machine
    let blocked = v["blockers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|b| b["overridable"] == false);
    if blocked {
        eprintln!("a non-overridable tool is running on this machine; skipping move part");
        return;
    }
    let mv = relocate(
        &home,
        &[
            "move",
            &o,
            new.to_str().unwrap(),
            "--yes",
            "--ignore-running",
            "--only",
            "claude-code",
        ],
    );
    assert!(
        mv.status.success(),
        "{}",
        String::from_utf8_lossy(&mv.stderr)
    );
    assert!(new.join("src").is_dir() && !old.exists());
    assert!(home
        .join(".claude")
        .join("projects")
        .join(enc(new.to_str().unwrap()))
        .is_dir());
    let hist = relocate(&home, &["history", "--json"]);
    let h: serde_json::Value = serde_json::from_slice(&hist.stdout).unwrap();
    let id = h[0]["id"].as_str().unwrap().to_string();
    assert_eq!(h[0]["status"], "committed");
    let un = relocate(&home, &["undo", &id, "--ignore-running"]);
    assert!(
        un.status.success(),
        "{}",
        String::from_utf8_lossy(&un.stderr)
    );
    assert!(old.join("src").is_dir() && !new.exists());
}
