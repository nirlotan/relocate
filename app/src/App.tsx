import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open as openDialog, ask } from "@tauri-apps/plugin-dialog";
import {
  api,
  errorText,
  type AdapterReport,
  type Change,
  type ExecReport,
  type Meta,
  type Os,
  type Plan,
  type PlatformInfo,
  type Progress,
  type ToolInfo,
} from "./api";

type Step = "choose" | "destination" | "review" | "progress" | "done" | "history";
type DestMode = "rename" | "move" | "repair";

const STEPS: { id: Step; label: string }[] = [
  { id: "choose", label: "Choose" },
  { id: "destination", label: "Destination" },
  { id: "review", label: "Review" },
  { id: "progress", label: "Progress" },
  { id: "done", label: "Done" },
];

// ---------------------------------------------------------------- paths

function sepOf(os: Os) {
  return os === "windows" ? "\\" : "/";
}
function trimSep(p: string) {
  return p.length > 1 ? p.replace(/[\\/]+$/, "") : p;
}
function basename(p: string) {
  const t = trimSep(p);
  const i = Math.max(t.lastIndexOf("/"), t.lastIndexOf("\\"));
  return i >= 0 ? t.slice(i + 1) : t;
}
function dirname(p: string) {
  const t = trimSep(p);
  const i = Math.max(t.lastIndexOf("/"), t.lastIndexOf("\\"));
  return i > 0 ? t.slice(0, i) : t.slice(0, i + 1);
}
function join(os: Os, a: string, b: string) {
  return trimSep(a) + sepOf(os) + b;
}
function badName(name: string, os: Os) {
  if (!name.trim()) return "Enter a name.";
  if (/[\\/]/.test(name)) return "A name cannot contain slashes.";
  if (os === "windows" && /[<>:"|?*]/.test(name)) return "Windows names cannot contain < > : \" | ? *";
  if (name === "." || name === "..") return "Choose a real name.";
  return null;
}

// ---------------------------------------------------------------- app

export default function App() {
  const [info, setInfo] = useState<PlatformInfo | null>(null);
  const [tools, setTools] = useState<ToolInfo[]>([]);
  const [step, setStep] = useState<Step>("choose");
  const [reached, setReached] = useState<Step>("choose");

  const [project, setProject] = useState("");
  const [preview, setPreview] = useState<Plan | null>(null);
  const [destMode, setDestMode] = useState<DestMode>("rename");
  const [newName, setNewName] = useState("");
  const [parent, setParent] = useState("");
  const [moveName, setMoveName] = useState("");
  const [repairOld, setRepairOld] = useState("");

  const [deep, setDeep] = useState(true);
  const [ignoreRunning, setIgnoreRunning] = useState(false);
  const [include, setInclude] = useState<Record<string, boolean>>({});
  const [plan, setPlan] = useState<Plan | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const [progress, setProgress] = useState<{ phases: string[]; step?: Progress; copy?: Progress }>({ phases: [] });
  const [report, setReport] = useState<ExecReport | null>(null);
  const [history, setHistory] = useState<Meta[]>([]);

  const os: Os = info?.os ?? "mac";

  useEffect(() => {
    api.platformInfo().then((i) => {
      setInfo(i);
      document.documentElement.dataset.platform = i.os;
      document.documentElement.dataset.vibrancy = String(i.vibrancy);
    });
    api.detectTools().then((t) => {
      setTools(t);
      setInclude(Object.fromEntries(t.map((x) => [x.id, x.detection.installed])));
    });
  }, []);

  const go = useCallback((s: Step) => {
    setError(null);
    setStep(s);
    const order = STEPS.map((x) => x.id);
    setReached((r) => (order.indexOf(s) > order.indexOf(r) ? s : r));
  }, []);

  const chooseProject = useCallback(
    (p: string) => {
      const path = trimSep(p);
      setProject(path);
      setNewName(basename(path));
      setMoveName(basename(path));
      setParent(dirname(path));
      setRepairOld("");
      setPlan(null);
      setPreview(null);
      setReached("choose");
      // read-only scan to count sessions per tool
      api
        .scan({ old: path, new: path + "-relocate-preview", deepRewrite: false, repair: false, include: null })
        .then(setPreview)
        .catch(() => setPreview(null));
    },
    [],
  );

  // drag a folder onto the window
  useEffect(() => {
    let un: (() => void) | undefined;
    getCurrentWebview()
      .onDragDropEvent((e) => {
        if (e.payload.type === "drop" && e.payload.paths.length > 0 && (step === "choose" || step === "destination")) {
          chooseProject(e.payload.paths[0]);
          go("choose");
        }
      })
      .then((f) => (un = f));
    return () => un?.();
  }, [step, chooseProject, go]);

  useEffect(() => {
    let un: (() => void) | undefined;
    listen<Progress>("relocate://progress", (e) => {
      const p = e.payload;
      setProgress((s) => {
        if (p.type === "phase") return { ...s, phases: [...s.phases, p.name] };
        if (p.type === "step") return { ...s, step: p };
        return { ...s, copy: p };
      });
    }).then((f) => (un = f));
    return () => un?.();
  }, []);

  const browse = async (current: string, setter: (p: string) => void) => {
    const r = await openDialog({ directory: true, multiple: false, defaultPath: current || info?.home });
    if (typeof r === "string") setter(r);
  };

  const target = useMemo(() => {
    if (!project) return "";
    if (destMode === "rename") return newName && !badName(newName, os) ? join(os, dirname(project), newName) : "";
    if (destMode === "move") return parent && moveName && !badName(moveName, os) ? join(os, parent, moveName) : "";
    return project; // repair: chosen folder is the current location
  }, [project, destMode, newName, parent, moveName, os]);

  const mapping = useMemo(() => {
    if (destMode === "repair") return { old: trimSep(repairOld), new: project };
    return { old: project, new: target };
  }, [destMode, repairOld, project, target]);

  const destProblem = useMemo(() => {
    if (destMode === "rename") return badName(newName, os) ?? (newName === basename(project) ? "Enter a different name." : null);
    if (destMode === "move") {
      if (!parent) return "Choose a parent folder.";
      return badName(moveName, os) ?? (target === project ? "That is where the project already is." : null);
    }
    if (!repairOld.trim()) return "Enter the folder's old path.";
    if (trimSep(repairOld) === project) return "The old path must differ from the current location.";
    return null;
  }, [destMode, newName, moveName, parent, repairOld, project, target, os]);

  const runScan = async () => {
    setBusy(true);
    setError(null);
    try {
      const inc = tools.filter((t) => include[t.id]).map((t) => t.id);
      const p = await api.scan({
        old: mapping.old,
        new: mapping.new,
        deepRewrite: deep,
        repair: destMode === "repair",
        include: inc,
        ignoreRunning,
      });
      setPlan(p);
      go("review");
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  const runMove = async () => {
    if (!plan) return;
    setProgress({ phases: [] });
    setReport(null);
    go("progress");
    try {
      const r = await api.execute(plan.id);
      setReport(r);
      go("done");
    } catch (e) {
      setError(errorText(e));
      setPlan(null);
    }
  };

  const loadHistory = async () => {
    try {
      setHistory(await api.listHistory());
    } catch (e) {
      setError(errorText(e));
    }
  };

  const undo = async (id: string) => {
    setError(null);
    try {
      const conflicts = await api.undoCheck(id);
      let force = false;
      if (conflicts.length > 0) {
        const hard = conflicts.filter((c) => !c.includes("changed after the move"));
        if (hard.length > 0) {
          setError(hard.join(" "));
          return;
        }
        force = await ask(conflicts.join("\n") + "\n\nUndo anyway? Changes made since the move will be lost.", {
          title: "Undo move",
          kind: "warning",
          okLabel: "Undo Anyway",
          cancelLabel: "Cancel",
        });
        if (!force) return;
      } else {
        const ok = await ask("Move the folder back and restore the tools' history?", {
          title: "Undo move",
          okLabel: "Undo",
          cancelLabel: "Cancel",
        });
        if (!ok) return;
      }
      await api.undo(id, force);
      await loadHistory();
      if (report?.journalId === id) setReport(null);
    } catch (e) {
      setError(errorText(e));
    }
  };

  const tilde = (p: string) =>
    info && p.startsWith(info.home) && info.home.length > 1 ? "~" + p.slice(info.home.length) : p;

  return (
    <div className="shell">
      <aside className="sidebar">
        <div className="titlebar-space" data-tauri-drag-region />
        <nav>
          {STEPS.map((s, i) => {
            const order = STEPS.map((x) => x.id);
            const enabled =
              order.indexOf(s.id) <= order.indexOf(reached) && step !== "progress" && s.id !== "progress";
            return (
              <button
                key={s.id}
                className={"nav-item" + (step === s.id ? " active" : "")}
                disabled={!enabled}
                onClick={() => go(s.id)}
              >
                <span className="nav-num">{i + 1}</span>
                {s.label}
              </button>
            );
          })}
          <div className="nav-sep" />
          <button
            className={"nav-item" + (step === "history" ? " active" : "")}
            disabled={step === "progress"}
            onClick={() => {
              loadHistory();
              setStep("history");
            }}
          >
            <span className="nav-num">↺</span>
            History
          </button>
        </nav>
        {info?.fakeHome && <div className="badge">Test home: {info.fakeHome}</div>}
      </aside>

      <main className="content">
        <div className="titlebar-space" data-tauri-drag-region />
        {error && (
          <div className="banner error" role="alert">
            {error}
          </div>
        )}

        {step === "choose" && (
          <section>
            <h1>Choose a project</h1>
            <p className="muted">Pick the folder to move or rename, or drop it onto this window.</p>
            <label className="field-label">Project folder</label>
            <div className="row">
              <input className="path" readOnly value={project ? tilde(project) : ""} placeholder="No folder chosen" />
              <button onClick={() => browse(project, chooseProject)}>Browse…</button>
            </div>
            <ToolsLine tools={tools} preview={preview} />
            <div className="actions">
              <span />
              <button className="primary" disabled={!project} onClick={() => go("destination")}>
                Continue
              </button>
            </div>
          </section>
        )}

        {step === "destination" && (
          <section>
            <h1>Where should it go?</h1>
            <div className="radio-group" role="radiogroup">
              <label className="radio">
                <input type="radio" checked={destMode === "rename"} onChange={() => setDestMode("rename")} />
                <span>Rename</span>
                <input
                  className="inline"
                  value={newName}
                  disabled={destMode !== "rename"}
                  onChange={(e) => setNewName(e.target.value)}
                  spellCheck={false}
                />
              </label>
              <label className="radio">
                <input type="radio" checked={destMode === "move"} onChange={() => setDestMode("move")} />
                <span>Move into</span>
                <input className="inline path" readOnly value={tilde(parent)} disabled={destMode !== "move"} />
                <button disabled={destMode !== "move"} onClick={() => browse(parent, setParent)}>
                  Browse…
                </button>
              </label>
              {destMode === "move" && (
                <label className="radio sub">
                  <span>Name</span>
                  <input className="inline" value={moveName} onChange={(e) => setMoveName(e.target.value)} spellCheck={false} />
                </label>
              )}
              <label className="radio">
                <input type="radio" checked={destMode === "repair"} onChange={() => setDestMode("repair")} />
                <span>Already moved — repair history only</span>
              </label>
              {destMode === "repair" && (
                <label className="radio sub">
                  <span>Old path</span>
                  <input
                    className="inline path"
                    value={repairOld}
                    placeholder={os === "windows" ? "C:\\Users\\you\\old\\location" : "/Users/you/old/location"}
                    onChange={(e) => setRepairOld(e.target.value)}
                    spellCheck={false}
                  />
                </label>
              )}
            </div>
            <div className="arrow-line">
              {destProblem ? (
                <span className="muted">{destProblem}</span>
              ) : (
                <>
                  <span className="muted">{tilde(mapping.old)}</span> → <strong>{tilde(mapping.new)}</strong>
                </>
              )}
            </div>
            <div className="actions">
              <button onClick={() => go("choose")}>Back</button>
              <button className="primary" disabled={!!destProblem || busy} onClick={runScan}>
                {busy ? "Checking…" : "Review Changes"}
              </button>
            </div>
          </section>
        )}

        {step === "review" && plan && (
          <Review
            plan={plan}
            tools={tools}
            deep={deep}
            setDeep={setDeep}
            include={include}
            setInclude={setInclude}
            ignoreRunning={ignoreRunning}
            setIgnoreRunning={setIgnoreRunning}
            busy={busy}
            tilde={tilde}
            onRecheck={runScan}
            onMove={runMove}
            onBack={() => go("destination")}
          />
        )}

        {step === "progress" && (
          <section>
            <h1>{error ? "The move did not complete" : "Moving…"}</h1>
            <ul className="phases">
              {["Checking", "Backing up", ...(plan?.options.mode === "move" ? ["Moving folder"] : []), "Updating history"].map(
                (ph) => {
                  const idx = progress.phases.indexOf(ph);
                  const last = progress.phases[progress.phases.length - 1];
                  const state = idx < 0 ? "pending" : last === ph && !error ? "running" : "done";
                  return (
                    <li key={ph} className={state}>
                      <span className="dot" />
                      {ph}
                      {ph === "Moving folder" && progress.copy?.type === "copy" && state === "running" && (
                        <span className="muted">
                          {" "}
                          — copied {progress.copy.filesDone} of {progress.copy.filesTotal} files
                        </span>
                      )}
                    </li>
                  );
                },
              )}
              {progress.phases.includes("Rolling back") && (
                <li className="done">
                  <span className="dot" />
                  Rolled back — everything was put back
                </li>
              )}
            </ul>
            {progress.step?.type === "step" && (
              <>
                <progress max={progress.step.total || 1} value={progress.step.done} />
                <p className="muted small mono">{progress.step.summary}</p>
              </>
            )}
            <div className="actions">
              {error ? (
                <button className="primary" onClick={() => go("destination")}>
                  Back to Destination
                </button>
              ) : (
                <>
                  <span />
                  <button onClick={() => api.cancel()}>Cancel</button>
                </>
              )}
            </div>
          </section>
        )}

        {step === "done" && report && plan && (
          <section>
            <h1>Done</h1>
            <p>
              <strong>{basename(plan.mapping.new)}</strong> is now at <span className="mono">{tilde(plan.mapping.new)}</span>
              {report.copied ? " (copied to the other drive, then removed from the old one)." : "."}
            </p>
            <ul className="summary">
              {plan.adapters
                .filter((a) => a.changeCount > 0)
                .map((a) => (
                  <li key={a.id}>
                    {a.displayName}: {a.sessionsFound} session{a.sessionsFound === 1 ? "" : "s"} updated
                  </li>
                ))}
            </ul>
            {report.warnings.length > 0 && <Warnings items={report.warnings.map((w) => w.message)} />}
            <div className="actions">
              <button onClick={() => undo(report.journalId)}>Undo This Move</button>
              <div className="row">
                <button onClick={() => api.reveal(plan.mapping.new).catch((e) => setError(errorText(e)))}>
                  {os === "windows" ? "Show in Explorer" : "Reveal in Finder"}
                </button>
                <button
                  className="primary"
                  onClick={() => {
                    setProject("");
                    setPlan(null);
                    setPreview(null);
                    setReached("choose");
                    go("choose");
                  }}
                >
                  Move Another
                </button>
              </div>
            </div>
          </section>
        )}

        {step === "history" && (
          <section>
            <h1>History</h1>
            {history.length === 0 ? (
              <p className="muted">No moves yet.</p>
            ) : (
              <ul className="history">
                {history.map((m) => (
                  <li key={m.id}>
                    <div>
                      <div className="mono">
                        {tilde(m.old)} → {tilde(m.new)}
                      </div>
                      <div className="muted small">
                        {new Date(m.createdAt).toLocaleString()} · {statusLabel(m.status)}
                        {m.mode === "repair-only" ? " · history only" : ""}
                        {m.error ? ` · ${m.error}` : ""}
                      </div>
                    </div>
                    {m.status === "committed" && <button onClick={() => undo(m.id)}>Undo</button>}
                  </li>
                ))}
              </ul>
            )}
          </section>
        )}
      </main>
    </div>
  );
}

function statusLabel(s: Meta["status"]) {
  switch (s) {
    case "committed":
      return "Completed";
    case "rolled-back":
      return "Failed, rolled back";
    case "failed":
      return "Failed — needs attention";
    case "undone":
      return "Undone";
    case "in-progress":
      return "Interrupted";
  }
}

function ToolsLine({ tools, preview }: { tools: ToolInfo[]; preview: Plan | null }) {
  if (tools.length === 0) return null;
  const rep = (id: string) => preview?.adapters.find((a) => a.id === id);
  return (
    <p className="tools-line">
      <span className="muted">Detected: </span>
      {tools.map((t, i) => {
        const r = rep(t.id);
        const label = !t.detection.installed
          ? "–"
          : r
            ? `${r.sessionsFound} session${r.sessionsFound === 1 ? "" : "s"}`
            : "✓";
        return (
          <span key={t.id} className={t.detection.installed ? "" : "muted"}>
            {i > 0 && " · "}
            {t.displayName} {label}
          </span>
        );
      })}
    </p>
  );
}

function Warnings({ items }: { items: string[] }) {
  if (items.length === 0) return null;
  return (
    <ul className="warnings">
      {items.map((w, i) => (
        <li key={i}>{w}</li>
      ))}
    </ul>
  );
}

function changeLine(c: Change, tilde: (p: string) => string) {
  const k = c.kind;
  switch (k.type) {
    case "rename-path":
      return `${tilde(k.from)} → ${tilde(k.to)}`;
    case "merge-dir":
      return `merge ${tilde(k.from)} → ${tilde(k.to)}`;
    case "rewrite-file":
      return `${tilde(k.path)} (${k.hits} path${k.hits === 1 ? "" : "s"})`;
    case "sqlite-update":
      return `${tilde(k.db)} (${k.hits} value${k.hits === 1 ? "" : "s"})`;
    case "late-bound":
      return `${c.summary} — computed after move`;
  }
}

function Review(props: {
  plan: Plan;
  tools: ToolInfo[];
  deep: boolean;
  setDeep: (b: boolean) => void;
  include: Record<string, boolean>;
  setInclude: (f: (r: Record<string, boolean>) => Record<string, boolean>) => void;
  ignoreRunning: boolean;
  setIgnoreRunning: (b: boolean) => void;
  busy: boolean;
  tilde: (p: string) => string;
  onRecheck: () => void;
  onMove: () => void;
  onBack: () => void;
}) {
  const { plan, deep, setDeep, include, setInclude, busy, tilde, ignoreRunning, setIgnoreRunning } = props;
  const hard = plan.blockers.filter((b) => !b.overridable);
  const soft = plan.blockers.filter((b) => b.overridable);
  const blocked = hard.length > 0 || (soft.length > 0 && !ignoreRunning);
  const firstRun = useRef(true);
  // options change → re-scan so the preview matches what will run
  useEffect(() => {
    if (firstRun.current) {
      firstRun.current = false;
      return;
    }
    props.onRecheck();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [deep, ignoreRunning, JSON.stringify(include)]);

  return (
    <section>
      <h1>Review</h1>
      <p className="arrow-line">
        <span className="muted">{tilde(plan.mapping.old)}</span> → <strong>{tilde(plan.mapping.new)}</strong>
        {plan.options.mode === "repair-only" && <span className="muted"> (history only)</span>}
      </p>
      {plan.blockers.length > 0 && (
        <div className={"banner " + (blocked ? "error" : "warn")} role="alert">
          {plan.blockers.map((b, i) => (
            <div key={i}>{b.message}</div>
          ))}
          {soft.length > 0 && hard.length === 0 && (
            <label className="check override">
              <input type="checkbox" checked={ignoreRunning} onChange={(e) => setIgnoreRunning(e.target.checked)} />
              Continue anyway — the command-line tools listed above may overwrite their history when they exit
            </label>
          )}
        </div>
      )}
      <div className="tools">
        {plan.adapters.map((a) => (
          <ToolCard
            key={a.id}
            a={a}
            changes={plan.changes.filter((c) => c.adapter === a.id)}
            checked={!!include[a.id]}
            onToggle={(v) => setInclude((r) => ({ ...r, [a.id]: v }))}
            tilde={tilde}
          />
        ))}
      </div>
      <Warnings items={plan.warnings.map((w) => w.message)} />
      <label className="check">
        <input type="checkbox" checked={deep} onChange={(e) => setDeep(e.target.checked)} />
        Also update paths inside chat transcripts
      </label>
      <div className="actions">
        <div className="row">
          <button onClick={props.onBack}>Back</button>
          <button onClick={props.onRecheck} disabled={busy}>
            {busy ? "Checking…" : "Re-check"}
          </button>
        </div>
        <button className="primary" disabled={blocked || busy} onClick={props.onMove}>
          {plan.options.mode === "repair-only" ? "Repair History" : "Move Project"}
        </button>
      </div>
    </section>
  );
}

function ToolCard(props: {
  a: AdapterReport;
  changes: Change[];
  checked: boolean;
  onToggle: (v: boolean) => void;
  tilde: (p: string) => string;
}) {
  const { a, changes, tilde } = props;
  const [open, setOpen] = useState(false);
  const installed = a.detection.installed;
  const status = !installed
    ? "Not installed"
    : !a.included
      ? "Excluded"
      : a.error
        ? "Could not be read"
        : changes.length === 0
          ? "Nothing to change"
          : `${a.sessionsFound} session${a.sessionsFound === 1 ? "" : "s"} · ${changes.length} change${changes.length === 1 ? "" : "s"}`;
  return (
    <div className={"tool" + (installed ? "" : " disabled")}>
      <div className="tool-head">
        <label className="check">
          <input type="checkbox" disabled={!installed} checked={props.checked} onChange={(e) => props.onToggle(e.target.checked)} />
          <strong>{a.displayName}</strong>
        </label>
        <span className="muted small">{status}</span>
        {changes.length > 0 && (
          <button className="link" onClick={() => setOpen(!open)} aria-expanded={open}>
            {open ? "Hide" : "Show"} changes
          </button>
        )}
      </div>
      {open && (
        <ul className="changes mono small">
          {changes.map((c, i) => (
            <li key={i}>{changeLine(c, tilde)}</li>
          ))}
        </ul>
      )}
      <Warnings items={a.warnings.map((w) => w.message)} />
    </div>
  );
}
