// Dev-only IPC mock so the UI can be viewed in a plain browser
// (`npm run dev`, then open /?mock). Synthetic data only; never bundled
// into the app (imported behind import.meta.env.DEV).
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";

const home = "/Users/demo";
const adapters = [
  ["claude-code", "Claude Code", 3, 4],
  ["claude-desktop", "Claude app", 2, 3],
  ["codex", "Codex", 0, 0],
  ["vscode", "Visual Studio Code", 5, 3],
  ["copilot-cli", "GitHub Copilot CLI", 1, 2],
] as const;

function plan(old: string, nw: string, blocked: boolean) {
  return {
    id: "p1",
    createdAt: new Date().toISOString(),
    mapping: { old, new: nw, os: "mac", caseInsensitive: true, oldAliases: [] },
    options: { deepRewrite: true, mode: "move", include: null },
    adapters: adapters.map(([id, name, s, c]) => ({
      id,
      displayName: name,
      detection: { installed: id !== "codex", dataDir: null, notes: [] },
      included: true,
      sessionsFound: s,
      changeCount: c,
      hits: c * 7,
      warnings: id === "vscode" ? [{ message: "Skipped: remote workspace vscode-remote://ssh-remote%2Bbox/srv/banking (never touched)" }] : [],
    })),
    changes: adapters.flatMap(([id, , , c]) =>
      Array.from({ length: c }, (_, i) => ({
        adapter: id,
        summary: `Update path references (${i})`,
        lateBound: id === "vscode" && i === 0,
        kind:
          i === 0 && id === "claude-code"
            ? { type: "rename-path", from: `${home}/.claude/projects/-Users-demo-code-tools-banking`, to: `${home}/.claude/projects/-Users-demo-code-finance-banking` }
            : { type: "rewrite-file", path: `${home}/.claude/projects/x/${i}.jsonl`, format: "jsonl", mode: "full", hits: 12 },
      })),
    ),
    warnings: [{ message: `Python virtualenv found at ${old}/.venv: it may embed absolute paths and need recreating after the move.` }],
    blockers: blocked ? [{ message: "Quit Visual Studio Code, then press Re-check. Running: Code (pid 9419).", overridable: false }] : [],
  };
}

// a small fake folder tree for the path field
const tree = [
  `${home}/code`,
  `${home}/code/tools`,
  `${home}/code/tools/banking`,
  `${home}/code/tools/relocate`,
  `${home}/code/finance`,
  `${home}/code/papers`,
  `${home}/code/papers/dissertation`,
  `${home}/Documents`,
  `${home}/Desktop`,
];
const expand = (s: string) => s.trim().replace(/^~(?=$|\/)/, home);

export function installMock() {
  mockWindows("main");
  let scans = 0;
  mockIPC((cmd, args) => {
    const a = args as Record<string, any>;
    switch (cmd) {
      case "platform_info":
        return { os: "mac", vibrancy: false, home, fakeHome: null };
      case "detect_tools":
        return adapters.map(([id, name]) => ({ id, displayName: name, detection: { installed: id !== "codex", dataDir: null, notes: [] } }));
      case "scan":
        scans++;
        return plan(a.req.old, a.req.new, scans % 2 === 0);
      case "list_history":
        return [{ id: "20261128-101500-abc123", createdAt: new Date().toISOString(), status: "committed", old: `${home}/code/tools/banking`, new: `${home}/code/finance/banking`, mode: "move", changeCount: 12, adapters: [] }];
      case "inspect_path": {
        const p = expand(a.input).replace(/\/+$/, "") || "/";
        const isDir = p === home || tree.includes(p);
        return { path: p, absolute: p.startsWith("/"), exists: isDir, isDir };
      }
      case "suggest_dirs": {
        const raw = expand(a.input);
        const dir = raw.endsWith("/") ? raw.slice(0, -1) : raw.slice(0, raw.lastIndexOf("/"));
        const pre = raw.endsWith("/") ? "" : raw.slice(raw.lastIndexOf("/") + 1).toLowerCase();
        return tree.filter((t) => t.slice(0, t.lastIndexOf("/")) === dir && t.slice(t.lastIndexOf("/") + 1).toLowerCase().startsWith(pre));
      }
      case "plugin:dialog|open":
        return `${home}/code/tools/banking`;
      default:
        return null;
    }
  });
}
