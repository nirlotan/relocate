# Relocate — design spec

Date: 2026-11-28. Working name: **Relocate** (crate prefix `relocate`).

## 1. Intent

Moving or renaming a code project folder orphans the chat history of agentic
coding tools, because each tool keys its sessions by the project's absolute
path. Relocate moves the folder **and** rewrites every tool's session index so
history, resume, trust settings and memories follow the project.

## 2. Goals / non-goals / anti-goals

Goals
- Desktop app for macOS (13+) and Windows 10/11, Rust core, Tauri 2 UI.
- Operations: rename in place, move into a subfolder, move to a different root
  (including a different volume/drive).
- Moving a parent folder relocates sessions of every nested project
  (prefix match: session path equal to or under the old path).
- Adapters: Claude Code CLI, Claude desktop app (Code tab), Codex, VS Code
  Copilot Chat (stable), GitHub Copilot CLI.
- Dry-run preview of every change before anything is written.
- Backup of all touched metadata, journaled execution, one-click undo.
- Repair mode: folder was already moved by hand; only fix the session stores.
- CLI binary on the same core (scripting + testing).

Non-goals (v1)
- Cursor, Windsurf, VS Code Insiders, JetBrains, remote/WSL/SSH/devcontainer
  workspaces (detect and report as "skipped: remote", never touch).
- Code signing, notarization, auto-update, installers beyond `tauri build`.
- Rewriting paths inside the project's own files (venvs, build caches). The
  preview only *warns* when it sees `.venv`, `node_modules/.bin`, `target/`,
  CMake caches etc. that embed absolute paths.
- Multi-root `.code-workspace` files (detect, report, skip).

Anti-goals — the app has failed if it ever
- leaves a tool's store half-rewritten with no way back,
- modifies anything without a prior backup,
- touches sessions of projects outside the moved path,
- silently drops a session because a format was not recognised.
  Unknown formats are **reported and left untouched**, never guessed at.

## 3. Approaches considered

| Approach | Trade-off | Decision |
|---|---|---|
| Tauri 2 + web UI styled per OS | One codebase, mature, small binary, native dialogs/menus, vibrancy/Mica; controls are look-alikes | **Chosen by user** |
| Slint (pure Rust) | No webview; thinner ecosystem, look-alike widgets | Rejected |
| SwiftUI + WinUI 3 over FFI | Truly native; double frontend, Windows half not buildable on dev Mac | Rejected |

User decisions: Tauri 2; transcript rewrite depth is a **per-move checkbox,
default = full replace**; extra targets = Claude desktop app + Copilot CLI.
Everything else in this document is the architect's call.

## 4. Architecture

Cargo workspace:

```
Cargo.toml                      (workspace)
crates/
  relocate-core/                (lib; no UI, no Tauri deps)
    src/
      lib.rs
      paths.rs        PathMapping, normalisation, prefix matching, URI forms
      plan.rs         Plan, Change, ChangeKind, Warning (serde)
      scan.rs         orchestrates adapters -> Plan
      execute.rs      journaled executor, rollback
      journal.rs      on-disk journal + backups, undo
      fsmove.rs       folder move (rename / cross-volume copy+verify+delete)
      procs.rs        running-tool detection (sysinfo)
      rewrite.rs      JSON / JSONL / text / SQLite path rewriting primitives
      env.rs          Env { home, config dirs, os } — injectable for tests
      adapters/
        mod.rs        trait Adapter
        claude_code.rs
        claude_desktop.rs
        codex.rs
        vscode.rs
        copilot_cli.rs
    tests/            fixture-driven integration tests per adapter
  relocate-cli/                 (bin `relocate`)
app/
  src-tauri/                    (Tauri 2 shell, thin: commands -> core)
  src/                          (frontend: Vite + React + TypeScript)
docs/specs/
.github/workflows/ci.yml        (macos-latest + windows-latest: fmt, clippy, test)
```

Key rule: **all logic lives in `relocate-core`**; Tauri commands and the CLI
are thin wrappers. `Env` is injected everywhere so tests run against temp
directories with a fake home and a chosen `Os` (tests exercise Windows path
logic on macOS).

### 4.1 Core types

```rust
pub struct PathMapping { pub old: AbsPath, pub new: AbsPath }  // canonical, no trailing sep

pub trait Adapter: Send + Sync {
    fn id(&self) -> &'static str;                 // "claude-code", ...
    fn display_name(&self) -> &'static str;
    fn detect(&self, env: &Env) -> Detection;     // installed? data dir? version hints
    fn process_names(&self, env: &Env) -> Vec<&'static str>;
    fn scan(&self, env: &Env, map: &PathMapping, opts: &Options) -> Result<AdapterPlan>;
}

pub struct AdapterPlan { pub sessions_found: usize, pub changes: Vec<Change>, pub warnings: Vec<Warning> }

pub enum ChangeKind {
    RenamePath   { from, to },                         // file or dir in a tool's store
    RewriteFile  { path, format: Json|Jsonl|Yaml|Toml|Text, mode: Structured|Full, hits: usize },
    SqliteUpdate { db, statements: Vec<SqlEdit>, hits: usize },
    MergeDir     { from, to },                         // destination store dir already exists
}
```

Adapters only *describe* changes; the single executor applies them. That gives
preview, backup, journal and undo for free and keeps adapters small and
testable (assert on the plan, then on the result).

`Options { deep_rewrite: bool, mode: Move | RepairOnly, include: Set<AdapterId> }`.

### 4.2 Path matching (`paths.rs`)

- A stored path `p` matches when `p == old` or `p` starts with `old + sep`.
  Never plain substring: `/code/app` must not match `/code/app2`.
- Windows: case-insensitive compare, accept both `\` and `/`, drive-letter
  case, `\\?\` prefix; JSON-escaped form `C:\\Users\\..`. macOS: compare
  case-insensitively only if the volume is case-insensitive (probe), and
  also match the `/private`-prefixed and symlink-resolved realpath of `old`.
- Forms to generate per mapping: native path, forward-slash path, JSON-escaped
  path, `file://` URI (percent-encoded; Windows `file:///c%3A/...` as VS Code
  writes it — lowercase drive, encoded colon), and tool-specific encodings.
- **Structured rewrite**: parse, replace only in known keys. **Full rewrite**:
  additionally replace every boundary-delimited occurrence of any form in any
  string value (boundary = end of string or a char that is not a path-name
  char; the next char after the match must be a separator, quote, whitespace
  or end). Rewriting is done on parsed JSON string values, re-serialised
  preserving key order (`serde_json` with `preserve_order`); JSONL is
  processed line by line, streaming, unparseable lines copied verbatim and
  counted as a warning.

### 4.3 Execution, backup, undo

Order (a failure at step N rolls back N-1..1):

1. Preflight: `new` does not exist (Move) / exists (Repair); `new` not inside
   `old`; free space for cross-volume; write access to every store; tools from
   `process_names` not running (block with a list; user can re-check). No
   override for VS Code/Claude desktop since they hold SQLite/JSON state in
   memory and overwrite on exit.
2. Scan with final paths → Plan (this is also the dry run shown in the UI).
3. Backup: copy every file/dir a Change will touch into
   `<app data>/relocate/journal/<timestamp-id>/backup/…`, plus `plan.json`.
   App data = `~/Library/Application Support/Relocate` /
   `%APPDATA%\Relocate`.
4. Move the folder (Move mode). Same volume: `rename`. Cross volume: recursive
   copy preserving mtimes/permissions/symlinks, verify file count + sizes,
   then delete source. Progress events to UI.
5. Apply changes, appending each completed step to `journal.jsonl` (fsync).
   File rewrites are write-temp-then-atomic-rename. SQLite edits run in one
   transaction per database.
6. Post-move fixups that need the real destination (VS Code workspace id needs
   the destination folder's birthtime — see 5.4) are computed here, so the
   Plan marks them `late_bound` and the preview shows them as "computed after
   move".
7. Mark journal `committed`.

Undo = move folder back, restore backups, reverse renames, in reverse journal
order; available from the History screen for any committed or failed journal
whose destination still exists. Keep the last 20 journals; older are pruned.

Implementation notes:
- The executor re-scans before running. If the result differs from the previewed plan
  (fingerprint mismatch), it refuses with "review again".
- Rename and merge steps are journaled per file rather than copied into the backup.
  They are reversible renames.
- Undo checks each rewritten file against its post-write hash. If a tool wrote to the
  file since, undo refuses unless forced. Only committed journals can be undone: failed
  runs were already rolled back automatically, and a rollback that itself failed is
  marked `failed` and kept for manual recovery.
- Running tools block. Claude Code, Codex and Copilot CLI can be overridden
  (`--ignore-running`); VS Code and the Claude app cannot. The executor also supports
  cancellation, which triggers a rollback.

## 5. Adapters

Each section lists what was **verified on the dev Mac** vs **to be verified by
the implementer** against the tool's current source/docs. Where the format
turns out to differ, follow reality, update this spec section, and keep the
"unknown ⇒ report, don't touch" rule.

### 5.1 Claude Code CLI — `~/.claude` (Windows: `%USERPROFILE%\.claude`); honour `CLAUDE_CONFIG_DIR`

Verified:
- `projects/<encoded>/` where `<encoded>` = absolute path with every
  non-alphanumeric character replaced by `-`
  (`/Users/n/code/papers/paper_phase_2` → `-Users-n-code-papers-paper-phase-2`).
  Contains `<sessionId>.jsonl`, `<sessionId>/{subagents,tool-results,…}`,
  `memory/`.
- JSONL lines carry `cwd`; other path-bearing keys seen: `relocatedCwd`,
  `realParentDir`, `filePath`, `workingDirectory`, `root`.
- `~/.claude.json` → `projects["<abs path>"]` object (trust, allowedTools, MCP).
- Session-keyed dirs (`file-history/<sessionId>`, `session-env/<sessionId>`)
  are keyed by session id, not path → no rename needed.

To verify: encoding on Windows (`C:\Users\x\proj` → expected `C--Users-x-proj`);
truncation + hash suffix for very long paths; `history.jsonl` `project` field
if present.

Changes:
- The encoding is lossy, so never decode directory names. Find project dirs by
  reading the `cwd` of sessions inside each dir (first parseable line with
  `cwd`), falling back to comparing `encode(candidate)` for dirs with no
  sessions. A dir may contain sessions with several cwds (user `cd`-ed);
  the dir's identity is the cwd that encodes to its name.
- `RenamePath` project dir → `encode(new path)`. If the target exists →
  `MergeDir` (session ids are UUIDs; on a file-name collision keep both, suffix
  the incoming one, and warn).
- Structured rewrite of the path-bearing keys in every `.jsonl` (including
  `subagents/`); Full rewrite when `deep_rewrite`.
- `~/.claude.json`: re-key `projects` entries (preserve key order and all
  unrelated content byte-for-byte where feasible; this file is large and
  frequently rewritten by Claude — hence the "not running" preflight).
- `history.jsonl`: rewrite `project` field if it exists.

Implementation findings (2026-11-28):
- Encoding confirmed from the CLI source (`sanitizePath`, community source dump of
  `utils/sessionStoragePortable.ts`): `[^a-zA-Z0-9]` → `-` per UTF-16 code unit, so
  `C:\Users\x\proj` → `C--Users-x-proj`. Names longer than 200 chars are cut to 200 +
  `-` + hash (`Bun.hash` in the shipped binary, djb2 under Node). Claude Code's lookup
  falls back to a prefix match on the 200-char prefix, so Relocate writes a djb2 suffix
  and warns; the exact suffix the CLI would pick is not reproduced.
- `CLAUDE_CONFIG_DIR` also moves `.claude.json` to `$CLAUDE_CONFIG_DIR/.claude.json`
  (code.claude.com/docs/en/claude-directory).
- No `history.jsonl` exists on the dev Mac; the `project` rewrite is implemented but
  only fixture-tested.
- More path keys observed in transcripts: `file_path`, `additionalWorkingDirectories`,
  `live_cwd`, `trackingPath`, and `trackedFileBackups` (an object *keyed* by path). There
  are also `type: "relocated"` lines carrying `relocatedCwd`.
- Only transcripts inside matched project dirs are rewritten. Other projects' transcripts
  that mention the moved path are left alone. References to `~/.claude/projects/<old
  dir name>/…` inside transcripts are not rewritten.

### 5.2 Claude desktop app — `~/Library/Application Support/Claude` / `%APPDATA%\Claude`

Verified:
- `claude-code-sessions/<accountId>/<orgId>/local_<uuid>.json` with `cwd`,
  `originCwd`, `gitAnchorsFolderRealpath`, and `cliSessionId` linking to the
  CLI transcript handled by 5.1.
- `git-worktrees.json` has path-keyed maps (`untrackedDirGc.cwds`, `roots`, …).

Changes: structured rewrite of those three keys; Full mode walks all string
values. `git-worktrees.json`: re-key/rewrite matching paths. Do **not** touch
Chromium stores (IndexedDB, Local Storage, etc.). To verify: Windows data dir
(MSIX installs may live under `%LOCALAPPDATA%\Packages\Claude_*\LocalCache\Roaming\Claude`).

Implementation findings (2026-11-28):
- Session files are compact JSON. Further path keys seen: `folderPlace.{cwd,realPath}`,
  `gitAnchors[].{gitRoot,commonDir}`, `shellFolders[]`, `rewindEdges[].cwd`; all are
  rewritten in Structured mode. A session is "ours" when `cwd`, `originCwd` or
  `folderPlace.cwd` is under the old path; only those files are touched.
- `git-worktrees.json` is tab-indented. Its path-keyed maps are
  `untrackedDirGc.{cwds,roots,sightings}`, `originUrls` (values carry `commonDir`) and
  `originPins` (values carry `folder`).
- Windows: `%APPDATA%\Claude`, plus every `%LOCALAPPDATA%\Packages\Claude_*\LocalCache\Roaming\Claude`
  (MSIX, per public bug reports). Not run on Windows. Process detection on Windows goes
  by exe path (`AnthropicClaude`, `WindowsApps\Claude`, `Packages\Claude_`), because
  the CLI is also `claude.exe`.

### 5.3 Codex — `~/.codex` (honour `CODEX_HOME`)

Not installed on the dev Mac — **entire section to be verified** against
github.com/openai/codex before coding. Expected:
- `sessions/YYYY/MM/DD/rollout-<ts>-<uuid>.jsonl`; first line is session meta
  with `cwd`; later turn-context items may repeat `cwd`.
- `archived_sessions/` same format.
- `config.toml` `[projects."<abs path>"]` trust entries → re-key with
  `toml_edit` (preserve formatting/comments).
- Possibly a SQLite state DB indexing threads by `cwd` → `SqliteUpdate`.
- `history.jsonl` is not path-keyed.

Build fixtures from the real format found in the source; cite the source file
paths in code comments.

Implementation findings (2026-11-28, openai/codex `main` @ 065e18b0):
- Rollout lines look like `{timestamp, type, payload}`. `session_meta.payload.cwd`,
  `turn_context.payload.cwd`, `sandbox_policy.writable_roots`, `runtime_workspace_roots`
  and `permission_profile…entries[].path.path` hold paths. `event_msg` `exec_command_begin.cwd`
  is a `file://` URI.
- Rollouts may be `.jsonl.zst` (feature-gated, off by default). These are reported and
  skipped.
- The state DB is `state_5.sqlite` (always on), located at `sqlite_home` /
  `CODEX_SQLITE_HOME` / `CODEX_HOME`. Columns rewritten: `threads.cwd`,
  `threads.sandbox_policy` (JSON) and `project_roots.path`. In Full mode,
  `title` / `first_user_message` / `preview` of the moved threads are also rewritten.
  Any other `state_*.sqlite` version is reported and skipped.
- `thread_history_1.sqlite` stores byte offsets into rollouts. Rollouts of threads that
  have projection rows are reported and left untouched; their DB index is still updated.
- `config.toml` trust keys are re-keyed with `toml_edit`. On Windows the new key is
  lowercased, as Codex does.
- `history.jsonl` and `session_index.jsonl` are not path-keyed and are not touched.
- **Unverified against a real install.** Fixtures are synthetic and built from the source.

### 5.4 VS Code Copilot Chat — `~/Library/Application Support/Code/User` / `%APPDATA%\Code\User`

Verified on macOS:
- `workspaceStorage/<id>/workspace.json` = `{"folder":"file:///abs/path"}`.
- `<id>` = `md5(fsPath + birthtime_ms)` (hex), confirmed for existing folders.
- Siblings: `chatSessions/*.json|*.jsonl`, `chatEditingSessions/`,
  `GitHub.copilot-chat/`, `state.vscdb` (SQLite `ItemTable(key,value)`, keys
  incl. `chat.ChatSessionStore.index`, `memento/interactive-session`).
- Global `globalStorage/state.vscdb` key `history.recentlyOpenedPathsList`,
  and `globalStorage/storage.json`.

To verify in VS Code source (`src/vs/platform/workspaces/node/workspaces.ts`,
`getSingleFolderWorkspaceIdentifier`): Linux uses inode, macOS birthtime,
**Windows uses lowercased path + birthtime** — confirm exact rounding and
string form per platform and unit-test against real ids.

Implementation findings (2026-11-28, microsoft/vscode `main` @ 2627b28b):
- The id is `md5_hex(fsPath + String(salt))`, with no lowercasing. The salt is
  `birthtime.getTime()` on macOS. Node rounds `birthtimeMs`, so Relocate uses
  `round(sec*1000 + nsec/1e6)`. Truncating instead gives off-by-one ids, which explains
  the earlier mismatches. Windows uses `Math.floor(birthtimeMs)`; Linux uses the inode.
  On Windows `fsPath` has a lowercase drive letter and backslashes.
- Checked with Node against the dev Mac's 112 existing local folders: 103 match. In 8 of
  the 9 misses the folder's birthtime is later than the storage dir's, meaning the folder
  was recreated after VS Code first opened it. The last miss is unexplained, possibly a
  copy that preserved the creation date. Matching therefore always goes through
  `workspace.json`.
- The upstream test vector is unit-tested. A test also compares against Node on the
  machine running the tests.
- `history.recentlyOpenedPathsList` now lives in the application-shared DB
  `~/.vscode-shared/sharedStorage/state.vscdb` (observed). Upstream migrates it out of
  `globalStorage/state.vscdb`, and both DBs are handled. `globalStorage/storage.json`
  (`backupWorkspaces.folders[].folderUri`, `profileAssociations.workspaces` keyed by URI)
  is re-keyed too.
- Storage dirs whose folder no longer exists are reported and skipped. A non-empty `-wal`
  only produces a warning at scan time. The lock check at execute time
  (`BEGIN IMMEDIATE`) is what refuses a DB in use.
- When the destination id already exists, only `chatSessions/` and `chatEditingSessions/`
  are merged, plus the `chat.ChatSessionStore.index` entries. The rest of the old
  storage dir stays where it is.

Changes:
- Match workspaces by parsing the `folder` URI (only `file://` scheme; others
  → "skipped: remote"; `workspace` key (multi-root) → skipped with warning).
- `late_bound`: after the folder move, stat the destination, compute the new
  id, `RenamePath` storage dir to it (existing target → `MergeDir`, merging
  `chatSessions` and the `chat.ChatSessionStore.index` JSON), rewrite
  `workspace.json`.
- For nested workspaces under a moved parent: same per workspace.
- `SqliteUpdate` on workspace `state.vscdb` and global `state.vscdb`: values
  are JSON strings — parse, rewrite URIs/paths (Structured: recents list and
  chat index; Full: any string), write back. Delete stale `state.vscdb.backup`
  copies only by replacing them with a copy of the updated DB.
- Chat session files: untouched in Structured mode (they are found via the
  storage dir); rewritten in Full mode (URIs appear as `file://` strings and
  as `{ "$mid":1, "path":…, "fsPath":…, "external":… }` objects — rewrite all
  three fields consistently).
- Cross-volume moves change birthtime; that is why the id is late-bound.
- Use `rusqlite` with the `bundled` feature; open with a busy timeout; refuse
  if a `-wal` file shows the DB is in use.

### 5.5 GitHub Copilot CLI — `~/.copilot` (honour `COPILOT_HOME`/XDG if the tool does)

Verified layout: `session-state/<uuid>/workspace.yaml` (233 files reference
project paths), `events.jsonl`, `vscode.metadata.json`,
`rewind-snapshots/index.json`; `session-store.db` (SQLite);
`permissions-config.json` (path-keyed trust).

To verify: exact keys in `workspace.yaml` (expect `cwd`, `git_root`), schema
of `session-store.db`, key layout of `permissions-config.json`.

Changes: structured rewrite of `workspace.yaml` path keys (line-preserving
edit, not a YAML re-dump), `permissions-config.json` re-key,
`SqliteUpdate` for path columns in `session-store.db`; Full mode adds
`events.jsonl` and the metadata/index JSON files.

Implementation findings (2026-11-28):
- `workspace.yaml` is flat `key: value`. Path keys are `cwd` and `git_root`; there are no
  others.
- `session-store.db` is at schema_version 10. Path columns are `sessions.cwd`,
  `session_files.file_path` (restricted to the moved sessions) and
  `forge_skill_proposals.git_root_path`. The FTS5 `search_index` and the turn and
  checkpoint text are not touched; `/chronicle reindex` rebuilds the search index.
- `permissions-config.json` is `{"locations": {"<abs path>": …}}` and gets re-keyed.
- Additional store: `sidebar-sessions-state/<sha256(cwd)>.json` (`{schemaVersion, cwd,
  sessionIds}`), verified by hashing. It gets a rewrite plus a rename. If the target
  exists, it is reported and skipped.
- `COPILOT_HOME` replaces `~/.copilot`. XDG locations are no longer used (GitHub docs).
- Full mode also covers `vscode.requests.metadata.json` and
  `vscode.session.metadata.cache.json`.

## 6. UI (Tauri 2, React + TypeScript, Vite)

Single window, ~760×600, min 640×520. Native feel:
- macOS: overlay title bar with traffic lights, sidebar vibrancy
  (`window-vibrancy`), SF system font stack, system accent colour.
- Windows 11: Mica backdrop, Segoe UI Variable, Fluent-style controls with
  4px radius; Windows 10 falls back to solid background.
- Follows OS light/dark and reduced-motion. No web-looking chrome: no custom
  scrollbars, default cursor on controls, native context menus disabled except
  in text fields, native open-folder dialogs (`tauri-plugin-dialog`), drag a
  folder onto the window to select it.
- Styling is plain CSS with variables switched by a `data-platform` attribute
  set at startup. No UI component framework.

Flow (wizard, one column, sidebar with steps + History):

```
1 Choose       [ Project folder: ~/code/tools/banking        (Browse…) ]
               Detected: Claude Code 3 sessions · Claude app 2 · Copilot 5 · Codex –
2 Destination  ( ) Rename      [ new-name            ]
               ( ) Move into   [ parent folder        (Browse…) ]   name: [ banking ]
               ( ) Already moved — repair history only  [ old path ]
               → ~/code/finance/banking
3 Review       Per tool: N sessions, list of changes (expandable, old → new),
               warnings (running apps, .venv present, remote workspace skipped).
               [x] Also update paths inside chat transcripts
               [x] per-tool include toggles
               [ Re-check ]                         [ Move project ]
4 Progress     step list with live status; cancel only before commit point
5 Done         summary, "Reveal in Finder/Explorer", "Undo this move"
History        past moves with status and Undo
```

"Move project" is disabled while blocking preflight errors exist. Errors are
plain sentences that say what to do ("Quit Visual Studio Code, then press
Re-check").

Tauri commands (all async, run on a blocking thread, progress via events):
`detect_tools()`, `scan(mapping, options) -> Plan`, `execute(plan_id)`,
`list_history()`, `undo(journal_id)`, `reveal(path)`. Capabilities locked down
to these plus dialog; no shell, no fs plugin, no remote content, CSP set.

## 7. CLI

```
relocate plan  <old> <new> [--repair] [--no-deep] [--only claude-code,vscode] [--json]
relocate move  <old> <new> [same flags] [--yes]
relocate history
relocate undo  <journal-id>
```

## 8. Testing

- Unit: path matching/forms (incl. Windows forms run on macOS via injected
  `Os`), Claude dir encoding, VS Code id hashing against real known ids,
  JSON/JSONL rewriting (boundary cases, `app` vs `app2`, escaped backslashes,
  key order preserved, unparseable line preserved).
- Integration per adapter: build a fixture home in a tempdir → plan → assert
  plan → execute → assert store state → undo → assert byte-identical to the
  original fixture.
- Executor: inject a failure after step k for every k → store identical to
  original.
- Cross-volume path exercised by forcing the copy strategy.
- End-to-end on the dev Mac using a **copy** of real stores in a temp home
  (never the real `~`): `relocate plan` against a fake home populated from
  redacted real samples.
- CI: `cargo fmt --check`, `clippy -D warnings`, `cargo test` on macOS and
  Windows runners; frontend typecheck + build.

Windows status: logic is unit-tested with Windows fixtures and the workflow
file is provided, but nothing has been run on a real Windows machine. State
this in the README.

## 9. Left to the builder

Crate versions, internal module details, exact visual polish, icon, error
type design (`thiserror` in core, string-mapped at the Tauri boundary),
README. Verification items listed per adapter above are mandatory before
writing that adapter.
