// Typed wrappers over the Tauri commands (see app/src-tauri/src/lib.rs).
import { invoke } from "@tauri-apps/api/core";

export type Os = "mac" | "windows" | "linux";

export interface PlatformInfo {
  os: Os;
  vibrancy: boolean;
  home: string;
  fakeHome: string | null;
}

export interface Detection {
  installed: boolean;
  dataDir: string | null;
  notes: string[];
}

export interface ToolInfo {
  id: string;
  displayName: string;
  detection: Detection;
}

export interface Warning {
  adapter?: string;
  message: string;
}

export interface Blocker {
  message: string;
  overridable: boolean;
}

export type ChangeKind =
  | { type: "rename-path"; from: string; to: string }
  | { type: "rewrite-file"; path: string; format: string; mode: string; hits: number }
  | { type: "sqlite-update"; db: string; hits: number }
  | { type: "merge-dir"; from: string; to: string }
  | { type: "late-bound"; adapter: string; token: string };

export interface Change {
  adapter: string;
  kind: ChangeKind;
  summary: string;
  lateBound: boolean;
}

export interface AdapterReport {
  id: string;
  displayName: string;
  detection: Detection;
  included: boolean;
  sessionsFound: number;
  changeCount: number;
  hits: number;
  warnings: Warning[];
  error?: string;
}

export interface Plan {
  id: string;
  createdAt: string;
  mapping: { old: string; new: string; os: Os; caseInsensitive: boolean; oldAliases: string[] };
  options: { deepRewrite: boolean; mode: "move" | "repair-only"; include: string[] | null; ignoreRunning: boolean };
  adapters: AdapterReport[];
  changes: Change[];
  warnings: Warning[];
  blockers: Blocker[];
}

export interface ExecReport {
  journalId: string;
  steps: number;
  changesApplied: number;
  warnings: Warning[];
  copied: boolean;
}

export type Progress =
  | { type: "phase"; name: string }
  | { type: "step"; done: number; total: number; summary: string }
  | { type: "copy"; filesDone: number; filesTotal: number };

export type JournalStatus = "in-progress" | "committed" | "rolled-back" | "failed" | "undone";

export interface Meta {
  id: string;
  createdAt: string;
  status: JournalStatus;
  old: string;
  new: string;
  mode: "move" | "repair-only";
  changeCount: number;
  adapters: string[];
  error?: string;
  finishedAt?: string;
}

export interface ScanRequest {
  old: string;
  new: string;
  deepRewrite: boolean;
  repair: boolean;
  include: string[] | null;
  ignoreRunning?: boolean;
}

export interface PathInfo {
  path: string;
  absolute: boolean;
  exists: boolean;
  isDir: boolean;
}

export const api = {
  platformInfo: () => invoke<PlatformInfo>("platform_info"),
  detectTools: () => invoke<ToolInfo[]>("detect_tools"),
  scan: (req: ScanRequest) => invoke<Plan>("scan", { req }),
  execute: (planId: string) => invoke<ExecReport>("execute", { planId }),
  cancel: () => invoke<void>("cancel"),
  listHistory: () => invoke<Meta[]>("list_history"),
  undoCheck: (journalId: string) => invoke<string[]>("undo_check", { journalId }),
  undo: (journalId: string, force: boolean) =>
    invoke<{ journalId: string; stepsReversed: number }>("undo", { journalId, force }),
  reveal: (path: string) => invoke<void>("reveal", { path }),
  inspectPath: (input: string) => invoke<PathInfo>("inspect_path", { input }),
  suggestDirs: (input: string) => invoke<string[]>("suggest_dirs", { input }),
};

export function errorText(e: unknown): string {
  if (typeof e === "string") return e;
  if (e instanceof Error) return e.message;
  return JSON.stringify(e);
}
