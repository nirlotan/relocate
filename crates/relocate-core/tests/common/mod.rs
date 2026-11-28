//! Shared fixture helpers. Every fixture lives in a temp dir with a fake
//! home; nothing here touches the real user's stores. All content is synthetic.
#![allow(dead_code)]

use relocate_core::{Env, Options, Os, Plan};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub struct Fx {
    pub _tmp: tempfile::TempDir,
    pub root: PathBuf,
    pub home: PathBuf,
    pub env: Env,
    /// The project folder that gets moved.
    pub old: PathBuf,
    pub new: PathBuf,
}

impl Fx {
    pub fn new() -> Fx {
        let tmp = tempfile::tempdir().unwrap();
        // canonical root so stored paths and the mapping agree (aliases are tested separately)
        let root = fs::canonicalize(tmp.path()).unwrap();
        // Windows canonicalize returns a verbatim `\\?\C:\..` path; tools store plain ones
        let root = match root.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
            Some(plain) => PathBuf::from(plain),
            None => root,
        };
        let home = root.join("home");
        fs::create_dir_all(&home).unwrap();
        let old = root.join("code").join("tools").join("banking");
        fs::create_dir_all(old.join("src")).unwrap();
        fs::write(old.join("src").join("main.rs"), "fn main() {}\n").unwrap();
        fs::write(old.join("README.md"), "# banking\n").unwrap();
        let new = root.join("code").join("finance").join("banking");
        fs::create_dir_all(new.parent().unwrap()).unwrap();
        let env = Env::fake(&home, Os::current());
        Fx {
            _tmp: tmp,
            root,
            home,
            env,
            old,
            new,
        }
    }

    pub fn s(p: &Path) -> String {
        p.to_string_lossy().to_string()
    }
    pub fn old_s(&self) -> String {
        Self::s(&self.old)
    }
    pub fn new_s(&self) -> String {
        Self::s(&self.new)
    }

    pub fn plan(&self, opts: &Options) -> Plan {
        relocate_core::plan(&self.env, &self.old, &self.new, opts).unwrap()
    }

    pub fn snapshot(&self) -> BTreeMap<String, Snap> {
        snapshot(&self.root, &self.env.data_dir)
    }
}

pub fn write(p: &Path, content: &str) {
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, content).unwrap();
}

#[derive(Debug, PartialEq, Eq, Clone)]
pub enum Snap {
    Dir,
    File(Vec<u8>),
    Link(PathBuf),
}

pub fn snapshot(root: &Path, exclude: &Path) -> BTreeMap<String, Snap> {
    let mut m = BTreeMap::new();
    for e in walkdir::WalkDir::new(root).follow_links(false) {
        let e = e.unwrap();
        if e.path().starts_with(exclude) {
            continue;
        }
        let rel = e
            .path()
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .to_string();
        let ft = e.file_type();
        let v = if ft.is_symlink() {
            Snap::Link(fs::read_link(e.path()).unwrap())
        } else if ft.is_dir() {
            Snap::Dir
        } else {
            Snap::File(fs::read(e.path()).unwrap())
        };
        m.insert(rel, v);
    }
    m
}

/// Assert two snapshots are byte-identical, with a readable diff.
pub fn assert_same(a: &BTreeMap<String, Snap>, b: &BTreeMap<String, Snap>) {
    let mut diffs = Vec::new();
    for (k, v) in a {
        match b.get(k) {
            None => diffs.push(format!("missing after: {k}")),
            Some(w) if w != v => diffs.push(format!("differs: {k}")),
            _ => {}
        }
    }
    for k in b.keys() {
        if !a.contains_key(k) {
            diffs.push(format!("extra after: {k}"));
        }
    }
    assert!(diffs.is_empty(), "trees differ:\n{}", diffs.join("\n"));
}

pub fn read(p: &Path) -> String {
    fs::read_to_string(p).unwrap()
}

pub fn opts(deep: bool) -> Options {
    Options {
        deep_rewrite: deep,
        ..Default::default()
    }
}

pub fn only(id: &str, deep: bool) -> Options {
    Options {
        deep_rewrite: deep,
        include: Some([id.to_string()].into_iter().collect()),
        ..Default::default()
    }
}

pub fn sqlite(p: &Path, sql: &str) {
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    let c = rusqlite::Connection::open(p).unwrap();
    c.execute_batch(sql).unwrap();
}

pub fn query(p: &Path, sql: &str) -> Vec<String> {
    let c = rusqlite::Connection::open_with_flags(p, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .unwrap();
    let mut st = c.prepare(sql).unwrap();
    st.query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(|x| x.unwrap())
        .collect()
}

pub fn esc(s: &str) -> String {
    serde_json::to_string(s).unwrap()
}

/// `esc` without the surrounding quotes: how `s` appears inside a JSON string.
pub fn esc_inner(s: &str) -> String {
    let e = esc(s);
    e[1..e.len() - 1].to_string()
}

/// RFC 8089 `file://` URI as Rust's `url::Url::from_file_path` writes it
/// (`file:///C:/Users/x` on Windows, `file:///Users/x` elsewhere), unencoded.
pub fn plain_file_uri(p: &str) -> String {
    if cfg!(windows) {
        format!("file:///{}", p.replace('\\', "/"))
    } else {
        format!("file://{p}")
    }
}

// ------------------------------------------------------------ fixtures

pub fn claude_code_fixture(fx: &Fx) {
    let o = fx.old_s();
    let projects = fx.home.join(".claude").join("projects");
    let enc = relocate_core::paths::claude_encode(&o);
    let d = projects.join(&enc);
    let sid = "11111111-1111-4111-8111-111111111111";
    let lines = [
        format!(
            r#"{{"type":"user","cwd":{},"sessionId":"{sid}","message":{{"role":"user","content":{}}}}}"#,
            esc(&o),
            esc(&format!("look at {o}/src/main.rs"))
        ),
        format!(
            r#"{{"type":"assistant","cwd":{},"message":{{"content":[{{"type":"tool_use","input":{{"file_path":{}}}}}]}}}}"#,
            esc(&format!("{o}/src")),
            esc(&format!("{o}/src/main.rs"))
        ),
        format!(
            r#"{{"type":"file-history-snapshot","snapshot":{{"trackedFileBackups":{{{}:{{"realParentDir":{}}}}}}}}}"#,
            esc(&format!("{o}/README.md")),
            esc(&o)
        ),
        format!(
            r#"{{"type":"user","cwd":{},"note":"sibling project untouched"}}"#,
            esc(&format!("{o}2"))
        ),
        "this line is not json".to_string(),
    ];
    write(&d.join(format!("{sid}.jsonl")), &(lines.join("\n") + "\n"));
    write(
        &d.join(sid).join("subagents").join("agent-1.jsonl"),
        &format!("{{\"cwd\":{},\"isSidechain\":true}}\n", esc(&o)),
    );
    write(
        &d.join("memory").join("MEMORY.md"),
        &format!("Project lives in {o}.\n"),
    );
    // nested project dir
    let nested = format!("{o}/src");
    let nd = projects.join(relocate_core::paths::claude_encode(&nested));
    write(
        &nd.join("22222222-2222-4222-8222-222222222222.jsonl"),
        &format!("{{\"type\":\"user\",\"cwd\":{}}}\n", esc(&nested)),
    );
    // sibling with a prefix-similar path: must not be touched
    let sib = format!("{o}2");
    let sd = projects.join(relocate_core::paths::claude_encode(&sib));
    write(
        &sd.join("33333333-3333-4333-8333-333333333333.jsonl"),
        &format!("{{\"type\":\"user\",\"cwd\":{}}}\n", esc(&sib)),
    );
    let cj = format!(
        "{{\n  \"numStartups\": 3,\n  \"projects\": {{\n    {}: {{\n      \"hasTrustDialogAccepted\": true\n    }},\n    {}: {{\n      \"allowedTools\": []\n    }},\n    {}: {{\n      \"x\": 1.0\n    }}\n  }},\n  \"mcpServers\": {{}}\n}}",
        esc(&o),
        esc(&sib),
        esc(&nested)
    );
    write(&fx.home.join(".claude.json"), &cj);
}

pub fn claude_desktop_fixture(fx: &Fx) {
    let o = fx.old_s();
    let base = if cfg!(target_os = "macos") {
        fx.home.join("Library/Application Support/Claude")
    } else if cfg!(windows) {
        fx.home.join("AppData").join("Roaming").join("Claude")
    } else {
        fx.home.join(".config/Claude")
    };
    let sess = base.join("claude-code-sessions").join("acct").join("org");
    write(
        &sess.join("local_aaaaaaaa-0000-4000-8000-000000000001.json"),
        &format!(
            r#"{{"sessionId":"local_aaaaaaaa-0000-4000-8000-000000000001","cwd":{},"originCwd":{},"folderPlace":{{"cwd":{},"realPath":{}}},"gitAnchors":[{{"gitRoot":{},"commonDir":{}}}],"cliSessionId":"11111111-1111-4111-8111-111111111111","title":{},"shellFolders":[{}]}}"#,
            esc(&o),
            esc(&o),
            esc(&o),
            esc(&o),
            esc(&o),
            esc(&format!("{o}/.git")),
            esc(&format!("Fix {o} build")),
            esc(&format!("{o}/src"))
        ),
    );
    write(
        &sess.join("local_bbbbbbbb-0000-4000-8000-000000000002.json"),
        &format!(
            r#"{{"sessionId":"local_b","cwd":{},"originCwd":{}}}"#,
            esc(&format!("{o}2")),
            esc(&format!("{o}2"))
        ),
    );
    write(
        &base.join("git-worktrees.json"),
        &format!(
            "{{\n\t\"schemaVersion\": 2,\n\t\"untrackedDirGc\": {{\n\t\t\"sightings\": {{}},\n\t\t\"roots\": {{}},\n\t\t\"cwds\": {{\n\t\t\t{}: 1764000000000\n\t\t}}\n\t}},\n\t\"originUrls\": {{\n\t\t{}: {{\n\t\t\t\"commonDir\": {},\n\t\t\t\"url\": \"https://example.invalid/r.git\"\n\t\t}}\n\t}},\n\t\"originPins\": {{}}\n}}",
            esc(&o),
            esc(&o),
            esc(&format!("{o}/.git"))
        ),
    );
    // Chromium store: must never be touched
    write(
        &base
            .join("Local Storage")
            .join("leveldb")
            .join("000003.log"),
        &format!("blob {o} blob"),
    );
}

pub fn codex_fixture(fx: &Fx) {
    let o = fx.old_s();
    let h = fx.home.join(".codex");
    let id = "0199aaaa-0000-7000-8000-000000000001";
    let lines = [
        format!(
            r#"{{"timestamp":"2026-11-20T10:00:00.123Z","type":"session_meta","payload":{{"id":"{id}","timestamp":"2026-11-20T10:00:00.120Z","cwd":{},"originator":"codex_cli_rs","cli_version":"0.0.0","git":{{"commit_hash":"abc","branch":"main","repository_url":"https://example.invalid/r"}}}}}}"#,
            esc(&o)
        ),
        format!(
            r#"{{"timestamp":"2026-11-20T10:00:01.000Z","type":"response_item","payload":{{"type":"message","role":"user","content":[{{"type":"input_text","text":{}}}]}}}}"#,
            esc(&format!(
                "<environment_context>\n  <cwd>{o}</cwd>\n</environment_context>"
            ))
        ),
        format!(
            r#"{{"timestamp":"2026-11-20T10:00:02.000Z","type":"turn_context","payload":{{"cwd":{},"approval_policy":"on-request","sandbox_policy":{{"type":"workspace-write","writable_roots":[{}]}}}}}}"#,
            esc(&o),
            esc(&o)
        ),
        format!(
            r#"{{"timestamp":"2026-11-20T10:00:03.000Z","type":"event_msg","payload":{{"type":"exec_command_begin","cwd":{}}}}}"#,
            esc(&format!("{}/src", plain_file_uri(&o)))
        ),
    ];
    let f = h
        .join("sessions/2026/11/20")
        .join(format!("rollout-2026-11-20T10-00-00-{id}.jsonl"));
    write(&f, &(lines.join("\n") + "\n"));
    write(
        &h.join("sessions/2026/11/21/rollout-2026-11-21T10-00-00-0199bbbb-0000-7000-8000-000000000002.jsonl"),
        &format!(
            "{{\"timestamp\":\"t\",\"type\":\"session_meta\",\"payload\":{{\"id\":\"0199bbbb-0000-7000-8000-000000000002\",\"cwd\":{}}}}}\n",
            esc(&format!("{o}2"))
        ),
    );
    write(
        &h.join("config.toml"),
        &format!(
            "# Codex config\nmodel = \"gpt-x\"\n\n[projects.{}]\ntrust_level = \"trusted\"\n\n[projects.{}]\ntrust_level = \"untrusted\"\n",
            esc(&o),
            esc(&format!("{o}2"))
        ),
    );
    sqlite(
        &h.join("state_5.sqlite"),
        &format!(
            "CREATE TABLE threads (id TEXT PRIMARY KEY, rollout_path TEXT NOT NULL, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, source TEXT NOT NULL, model_provider TEXT NOT NULL, cwd TEXT NOT NULL, title TEXT NOT NULL, sandbox_policy TEXT NOT NULL, approval_mode TEXT NOT NULL, tokens_used INTEGER NOT NULL DEFAULT 0, has_user_event INTEGER NOT NULL DEFAULT 0, archived INTEGER NOT NULL DEFAULT 0, archived_at INTEGER, git_sha TEXT, git_branch TEXT, git_origin_url TEXT, first_user_message TEXT);
             CREATE TABLE project_roots (project_id TEXT NOT NULL, position INTEGER NOT NULL, path TEXT NOT NULL, PRIMARY KEY(project_id, position));
             INSERT INTO threads (id, rollout_path, created_at, updated_at, source, model_provider, cwd, title, sandbox_policy, approval_mode, first_user_message) VALUES ('{id}', '{rp}', 1, 2, 'cli', 'openai', '{o}', 'fix {o}/src', '{{\"type\":\"workspace-write\",\"writable_roots\":[{eo}]}}', 'on-request', 'in {o} please');
             INSERT INTO threads (id, rollout_path, created_at, updated_at, source, model_provider, cwd, title, sandbox_policy, approval_mode) VALUES ('other', 'x', 1, 2, 'cli', 'openai', '{o}2', 't', '{{}}', 'on-request');
             INSERT INTO project_roots VALUES ('p1', 0, '{o}');",
            rp = Fx::s(&f),
            eo = esc(&o)
        ),
    );
}

pub fn vscode_user(fx: &Fx) -> PathBuf {
    fx.env.vscode_user_dir()
}

pub fn vscode_fixture(fx: &Fx) -> PathBuf {
    use relocate_core::adapters::vscode::{fs_path_form, id_salt, workspace_id};
    let o = fx.old_s();
    let user = vscode_user(fx);
    let meta = fs::metadata(&fx.old).unwrap();
    let id = workspace_id(&fs_path_form(fx.env.os, &o), id_salt(fx.env.os, &meta));
    let ws = user.join("workspaceStorage").join(&id);
    let uri = relocate_core::paths::to_file_uri(fx.env.os, &o);
    write(
        &ws.join("workspace.json"),
        &format!("{{\n  \"folder\": {}\n}}", esc(&uri)),
    );
    let chat = format!(
        r#"{{"version":3,"sessionId":"c1","requests":[{{"message":{{"text":{}}},"variableData":{{"variables":[{{"value":{{"$mid":1,"path":{},"fsPath":{},"external":{},"scheme":"file"}}}}]}}}}]}}"#,
        esc(&format!("edit {o}/src/main.rs")),
        esc(&format!("{o}/src/main.rs")),
        esc(&format!("{o}/src/main.rs")),
        esc(&format!("{uri}/src/main.rs"))
    );
    write(&ws.join("chatSessions").join("c1.json"), &chat);
    let index = format!(
        r#"{{"version":1,"entries":{{"c1":{{"sessionId":"c1","title":"t","lastMessageDate":1,"workingDirectory":{}}}}}}}"#,
        esc(&uri)
    );
    sqlite(
        &ws.join("state.vscdb"),
        &format!(
            "CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB);
             INSERT INTO ItemTable VALUES ('chat.ChatSessionStore.index', '{index}');
             INSERT INTO ItemTable VALUES ('memento/workbench.parts.editor', '{{\"r\":\"{uri}/README.md\"}}');"
        ),
    );
    // another workspace (sibling) and a remote one
    let sib = format!("{o}2");
    let sws = user
        .join("workspaceStorage")
        .join("0123456789abcdef0123456789abcdef");
    write(
        &sws.join("workspace.json"),
        &format!(
            "{{\n  \"folder\": {}\n}}",
            esc(&relocate_core::paths::to_file_uri(fx.env.os, &sib))
        ),
    );
    write(
        &user
            .join("workspaceStorage")
            .join("fedcba9876543210fedcba9876543210")
            .join("workspace.json"),
        &format!(
            "{{\n  \"folder\": {}\n}}",
            esc(&uri.replacen("file://", "vscode-remote://ssh-remote%2Bbox", 1))
        ),
    );
    let recents = format!(
        r#"{{"entries":[{{"folderUri":{}}},{{"fileUri":{}}},{{"folderUri":{}}}]}}"#,
        esc(&uri),
        esc(&format!("{uri}/README.md")),
        esc(&relocate_core::paths::to_file_uri(fx.env.os, &sib))
    );
    sqlite(
        &fx.env.vscode_shared_storage(),
        &format!(
            "CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB);
             INSERT INTO ItemTable VALUES ('history.recentlyOpenedPathsList', '{recents}');"
        ),
    );
    write(
        &user.join("globalStorage").join("storage.json"),
        &format!(
            "{{\n    \"backupWorkspaces\": {{\n        \"folders\": [\n            {{\n                \"folderUri\": {}\n            }}\n        ]\n    }},\n    \"profileAssociations\": {{\n        \"workspaces\": {{\n            {}: \"__default__profile__\"\n        }}\n    }}\n}}",
            esc(&uri),
            esc(&uri)
        ),
    );
    ws
}

pub fn copilot_fixture(fx: &Fx) {
    let o = fx.old_s();
    let h = fx.home.join(".copilot");
    let sid = "44444444-4444-4444-8444-444444444444";
    let d = h.join("session-state").join(sid);
    write(
        &d.join("workspace.yaml"),
        &format!("id: {sid}\ncwd: {o}\ngit_root: {o}\nclient_name: cli\nname: Fix the build\nuser_named: false\nsummary_count: 0\n"),
    );
    write(
        &d.join("events.jsonl"),
        &format!(
            "{{\"type\":\"session.start\",\"data\":{{\"context\":{{\"cwd\":{}}}}}}}\n{{\"type\":\"tool.execution_start\",\"data\":{{\"arguments\":{{\"path\":{}}}}}}}\n",
            esc(&o),
            esc(&format!("{o}/src/main.rs"))
        ),
    );
    write(
        &d.join("vscode.metadata.json"),
        &format!("{{\"workspaceFolder\":{{\"folderPath\":{}}}}}", esc(&o)),
    );
    let other = h
        .join("session-state")
        .join("55555555-5555-4555-8555-555555555555");
    write(
        &other.join("workspace.yaml"),
        &format!("id: x\ncwd: {o}2\n"),
    );
    sqlite(
        &h.join("session-store.db"),
        &format!(
            "CREATE TABLE sessions (id TEXT PRIMARY KEY, cwd TEXT, repository TEXT, host_type TEXT, branch TEXT, summary TEXT, created_at TEXT, updated_at TEXT);
             CREATE TABLE session_files (id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT NOT NULL, file_path TEXT NOT NULL, tool_name TEXT, turn_index INTEGER, first_seen_at TEXT, UNIQUE(session_id, file_path));
             INSERT INTO sessions (id, cwd) VALUES ('{sid}', '{o}');
             INSERT INTO sessions (id, cwd) VALUES ('other', '{o}2');
             INSERT INTO session_files (session_id, file_path) VALUES ('{sid}', '{o}/src/main.rs');
             INSERT INTO session_files (session_id, file_path) VALUES ('other', '{o}/src/main.rs');"
        ),
    );
    write(
        &h.join("permissions-config.json"),
        &format!(
            "{{\n  \"locations\": {{\n    {}: {{\n      \"tool_approvals\": []\n    }}\n  }}\n}}",
            esc(&o)
        ),
    );
    let side = h.join("sidebar-sessions-state");
    write(
        &side.join(relocate_core::adapters::copilot_cli::sidebar_name(&o)),
        &format!(
            "{{\"schemaVersion\":1,\"cwd\":{},\"sessionIds\":[\"{sid}\"]}}",
            esc(&o)
        ),
    );
}

pub fn all_fixtures(fx: &Fx) {
    claude_code_fixture(fx);
    claude_desktop_fixture(fx);
    codex_fixture(fx);
    vscode_fixture(fx);
    copilot_fixture(fx);
}

/// plan → execute → `check` → undo → byte-identical to the original.
pub fn roundtrip(fx: &Fx, opts: &Options, check: impl FnOnce(&Plan)) -> Plan {
    let before = fx.snapshot();
    let plan = fx.plan(opts);
    assert!(!plan.is_blocked(), "blocked: {:?}", plan.blockers);
    let rep = relocate_core::execute(&fx.env, &plan, &mut relocate_core::Hooks::default()).unwrap();
    assert!(fx.new.join("src/main.rs").exists());
    assert!(!fx.old.exists());
    check(&plan);
    let conflicts = relocate_core::execute::undo_conflicts(&fx.env, &rep.journal_id).unwrap();
    assert!(conflicts.is_empty(), "{conflicts:?}");
    relocate_core::undo(
        &fx.env,
        &rep.journal_id,
        &relocate_core::UndoOptions::default(),
    )
    .unwrap();
    assert_same(&before, &fx.snapshot());
    plan
}

pub fn changes_of<'a>(plan: &'a Plan, adapter: &str) -> Vec<&'a relocate_core::plan::Change> {
    plan.changes
        .iter()
        .filter(|c| c.adapter == adapter)
        .collect()
}
