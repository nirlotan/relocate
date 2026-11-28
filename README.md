<div align="center">

<img src="app/src-tauri/icons/128x128@2x.png" width="128" height="128" alt="Relocate icon">

# Relocate

**Move or rename a code project and keep its AI chat history.**

Claude Code, Codex, and Copilot track sessions by the project's absolute path. Move
the folder and that history is lost. Relocate moves the folder and updates each tool's
session store to the new path.

[![Latest release](https://img.shields.io/github/v/release/nirlotan/relocate?label=latest&color=2ea44f)](https://github.com/nirlotan/relocate/releases/latest)
[![Build](https://img.shields.io/github/actions/workflow/status/nirlotan/relocate/release.yml?branch=main&label=build)](https://github.com/nirlotan/relocate/actions/workflows/release.yml)
![Platforms](https://img.shields.io/badge/platform-macOS%20%7C%20Windows-lightgrey)
![Built with Rust + Tauri](https://img.shields.io/badge/built%20with-Rust%20%2B%20Tauri%202-orange)

<br>

<a href="https://github.com/nirlotan/relocate/releases/latest/download/Relocate-macOS-universal.dmg"><img alt="Download for macOS" src="https://img.shields.io/badge/Download-macOS%20(.dmg)-000000?style=for-the-badge&logo=apple&logoColor=white"></a>
&nbsp;
<a href="https://github.com/nirlotan/relocate/releases/latest/download/Relocate-Windows-x64-setup.exe"><img alt="Download for Windows" src="https://img.shields.io/badge/Download-Windows%20(.exe)-0078D4?style=for-the-badge&logo=windows&logoColor=white"></a>

<sub>Other formats (`.msi`) and every past build are on the <a href="https://github.com/nirlotan/relocate/releases">releases page</a>.</sub>

</div>

---

## ✨ What it does

|  |  |
|---|---|
| 📁 **Rename, move, or re-root** | Rename a folder in place, move it into a subfolder, or move it to another root or drive. |
| 🧠 **Keeps chat history** | Updates session indexes, `cwd` fields, trust settings, and memories, so sessions still show up and can be resumed. |
| 🪆 **Handles nested projects** | Moving a parent folder updates the sessions of every project inside it. |
| 👀 **Shows a preview first** | Lists every change for each tool before anything is written. |
| 🛟 **Backs up and can undo** | Backs up every touched file and journals each step. A failed move rolls back, and a finished move can be undone. |
| 🩹 **Repairs manual moves** | If you already moved the folder yourself, Relocate fixes only the session stores. |
| ⌨️ **Type, paste, or drop** | Drop a folder on the window or type its path: `~` works, Tab completes folder names, and the field shows at once whether the folder exists. |
| 📌 **Remembers where you put things** | Your last "Move into" folder and recent projects come back the next time you open the app. |

## 🧩 Supported tools

| Tool | Where it keeps sessions | Status |
|---|---|---|
| <img src="https://cdn.simpleicons.org/claude" width="14"> **Claude Code CLI** | `~/.claude`, `~/.claude.json` | ✅ Verified on real data |
| <img src="https://cdn.simpleicons.org/claude" width="14"> **Claude desktop app** (Code tab) | `Application Support/Claude`, `%APPDATA%\Claude` | ✅ Verified on macOS |
| <img src="https://cdn.simpleicons.org/githubcopilot" width="14"> **VS Code Copilot Chat** | `Code/User/workspaceStorage`, `~/.vscode-shared` | ✅ Verified on macOS |
| <img src="https://cdn.simpleicons.org/githubcopilot" width="14"> **GitHub Copilot CLI** | `~/.copilot` | ✅ Verified on macOS |
| <img src="https://cdn.simpleicons.org/openai" width="14"> **Codex** | `~/.codex` | 🧪 Built from upstream source, not tested on a real install |

Relocate respects `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, and `COPILOT_HOME`.

> [!NOTE]
> Relocate skips anything it doesn't recognise: Cursor, Windsurf, VS Code Insiders,
> remote, WSL, SSH, and devcontainer workspaces, and multi-root `.code-workspace`
> files. The preview lists what it skipped. It never guesses at an unknown format.

## 🚀 Install

1. Download the installer for your OS from the buttons above.
2. **macOS:** open the `.dmg` and drag **Relocate** to Applications.
   **Windows:** run the `-setup.exe` (or the `.msi`).
3. Quit VS Code and the Claude desktop app before you move a project. Relocate checks
   for them and blocks the move while they run, because both overwrite their state
   when they exit.

> [!IMPORTANT]
> The builds are not code-signed yet.
> - **macOS:** if the app reports that it is damaged or can't be opened, run
>   `xattr -dr com.apple.quarantine /Applications/Relocate.app` once.
> - **Windows:** SmartScreen may warn you. Choose **More info → Run anyway**.

## 🔄 How a move works

```mermaid
flowchart LR
    A[Choose folder] --> B[Pick destination]
    B --> C[Preview<br/>per-tool changes]
    C --> D{Preflight<br/>tools closed?<br/>space? locks?}
    D -- blocked --> C
    D -- ok --> E[Back up<br/>+ journal]
    E --> F[Move folder]
    F --> G[Rewrite stores<br/>atomically]
    G --> H[✅ Done<br/>Undo available]
    F -. failure .-> R[Roll back<br/>byte-identical]
    G -. failure .-> R
```

- **Preview.** Each tool adapter lists the changes it would make: file rewrites,
  renames, and SQLite updates. Nothing is written at this stage.
- **Preflight.** The destination must be free and the tool databases unlocked. A move
  to another drive needs enough free space.
- **Back up and journal.** Every file that will change is copied to
  `~/Library/Application Support/Relocate/journal/<id>/` (`%APPDATA%\Relocate` on
  Windows). Each step is written to the journal before Relocate moves on.
- **Move and rewrite.** On the same volume, the folder is renamed. To another drive,
  it is copied, verified, and then the original is deleted. VS Code's workspace id
  depends on the destination folder, so Relocate computes it after the move.
- **Rewrite depth** is a checkbox for each move. *Full* (the default) also updates
  whole-path mentions inside transcripts. *Structured* updates only the known path
  fields.

## ⌨️ CLI

The app and the `relocate` CLI use the same core.

```bash
relocate plan  <old> <new> [--repair] [--no-deep] [--only claude-code,vscode] [--json]
relocate move  <old> <new> [same flags] [--yes] [--ignore-running]
relocate history [--json]
relocate undo  <journal-id> [--force]
relocate detect [--json]
```

- `plan` is read-only. It exits with `2` if the move would be blocked.
- `--repair` is for a folder you already moved: `<old>` is where it was, and `<new>`
  is where it is now.
- `--home <dir>` (or `RELOCATE_HOME`) runs Relocate against a different home
  directory, for example a copy of your stores.

## 🛠️ Build from source

Requirements: Rust (stable), Node 22, and the [Tauri 2 prerequisites](https://tauri.app/start/prerequisites/).

```bash
cargo test --workspace                        # core + CLI tests (synthetic fixtures)
cargo run -p relocate-cli -- plan ~/code/old ~/code/new

cd app && npm ci
npm run tauri dev                             # run the app
npm run tauri build                           # build installers
```

<details>
<summary><b>Project layout</b></summary>

```
crates/relocate-core   all logic: paths, plan, rewrite, journal, executor, adapters
crates/relocate-cli    `relocate` binary
app/src-tauri          Tauri 2 shell (thin commands over the core)
app/src                React + TypeScript UI, plain CSS per platform
docs/specs             design spec and per-tool format findings
```

The app is locked down:

- It can call only its own commands and the native open and ask dialogs.
- It has no shell plugin, no fs plugin, and no remote content, and it sets a strict CSP.
- "Reveal" accepts only paths from Relocate's own history.

To preview the UI with mocked data, run `npm run dev` and open
`http://localhost:1420/?mock`.

</details>

<details>
<summary><b>Releases</b></summary>

Every push to `main` runs the tests on macOS and Windows. If they pass, it builds:

- a universal macOS `.dmg`
- a Windows `-setup.exe` and `.msi`

The build is published as release `v0.1.<run number>` and marked as the latest. The
download buttons always point to the newest build.

</details>

<details>
<summary><b>Windows status</b></summary>

Relocate is designed for Windows 10 and 11.

- **Tested on Windows:** the path logic, by unit tests on macOS with Windows fixtures.
  They cover drive letters, `\\?\` prefixes, both separators, `file:///c%3A/…` URIs,
  `C--Users-…` Claude dir names, and the VS Code id rule.
- **Built on Windows:** CI builds and tests on `windows-latest` and publishes the
  installers.
- **Not yet checked on a real Windows machine:** a full move. Reports are welcome.

</details>

<details>
<summary><b>Known limitations</b></summary>

- **Claude store paths:** paths inside transcripts that point into Claude Code's own
  store (`~/.claude/projects/<old dir>/…`) are not rewritten.
- **Codex:** not yet tested on a real install. Compressed rollouts (`.jsonl.zst`) and
  paginated-history threads are reported and skipped.
- **Copilot CLI search:** the full-text index is not rewritten. Run
  `/chronicle reindex` after a move.
- **Very long paths:** for paths over 200 characters, Claude's dir suffix is
  different. Claude Code still finds the dir by prefix.
- **Unicode paths:** macOS NFC/NFD normalisation of accented paths is not handled.
- **Signing:** no code signing, notarization, or auto-update yet.

</details>

---

<div align="center"><sub>Product names and logos are trademarks of their owners and are shown only to name the tools Relocate works with (logos: <a href="https://github.com/gilbarbara/logos">gilbarbara/logos</a>, CC0).<br>Built with Rust 🦀 and Tauri. Design details are in <a href="docs/specs/2026-11-28-relocate-design.md">the spec</a>.</sub></div>
